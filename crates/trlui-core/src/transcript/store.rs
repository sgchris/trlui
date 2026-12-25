//! Append-only transcript writer and crash-tolerant reader.

use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use super::{DividerKind, TimedRecord, TranscriptRecord};
use crate::error::CoreError;

/// `tool_result.content` limit in bytes (Spec §10.2).
pub const MAX_TOOL_RESULT_BYTES: usize = 64 * 1024;

/// Cut `content` to [`MAX_TOOL_RESULT_BYTES`] on a UTF-8 character boundary.
pub fn truncate_tool_result(mut content: String) -> (String, bool) {
    if content.len() <= MAX_TOOL_RESULT_BYTES {
        return (content, false);
    }
    let end = content.floor_char_boundary(MAX_TOOL_RESULT_BYTES);
    content.truncate(end);
    (content, true)
}

pub struct TranscriptWriter {
    file: File,
    path: PathBuf,
}

impl TranscriptWriter {
    /// Open (creating parents) in append mode. If a previous crash left a
    /// partial last line, terminate it so the next record starts on its own line.
    pub fn open(path: impl Into<PathBuf>) -> Result<Self, CoreError> {
        let path = path.into();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| CoreError::io(parent, e))?;
        }
        let mut file = OpenOptions::new()
            .create(true)
            .read(true)
            .append(true)
            .open(&path)
            .map_err(|e| CoreError::io(&path, e))?;
        let len = file.metadata().map_err(|e| CoreError::io(&path, e))?.len();
        if len > 0 {
            let mut last = [0u8; 1];
            file.seek(SeekFrom::Start(len - 1))
                .and_then(|_| file.read_exact(&mut last))
                .map_err(|e| CoreError::io(&path, e))?;
            if last[0] != b'\n' {
                file.write_all(b"\n").map_err(|e| CoreError::io(&path, e))?;
            }
        }
        Ok(Self { file, path })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn append(&mut self, record: TranscriptRecord) -> Result<(), CoreError> {
        self.append_timed(&TimedRecord::now(record))
    }

    pub fn append_timed(&mut self, record: &TimedRecord) -> Result<(), CoreError> {
        let mut line = serde_json::to_vec(record)
            .map_err(|e| CoreError::io(&self.path, std::io::Error::other(e)))?;
        line.push(b'\n');
        // One write call per record so concurrent appends cannot interleave.
        self.file
            .write_all(&line)
            .and_then(|_| self.file.flush())
            .map_err(|e| CoreError::io(&self.path, e))
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct TranscriptLoad {
    pub records: Vec<TimedRecord>,
    /// The log ends mid-turn (crash): add an "Interrupted" divider.
    pub needs_interrupted_divider: bool,
    /// Malformed lines dropped while loading (including a torn last line).
    pub skipped_lines: usize,
}

/// Load a transcript. A missing file is an empty transcript.
pub fn read_transcript(path: &Path) -> Result<TranscriptLoad, CoreError> {
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(TranscriptLoad::default()),
        Err(e) => return Err(CoreError::io(path, e)),
    };
    let text = String::from_utf8_lossy(&bytes);
    let lines: Vec<(usize, &str)> = text
        .lines()
        .enumerate()
        .filter(|(_, l)| !l.trim().is_empty())
        .collect();
    let last = lines.len().saturating_sub(1);

    let mut load = TranscriptLoad::default();
    for (n, (lineno, line)) in lines.iter().enumerate() {
        match serde_json::from_str::<TimedRecord>(line) {
            Ok(r) => load.records.push(r),
            Err(e) => {
                load.skipped_lines += 1;
                // The error's message can quote the line, so only its kind is logged.
                let (kind, column) = (e.classify(), e.column());
                if n == last {
                    tracing::warn!("{}: ignoring malformed final line: {kind:?} error at column {column}", path.display());
                } else {
                    tracing::warn!("{}:{}: skipping malformed line: {kind:?} error at column {column}", path.display(), lineno + 1);
                }
            }
        }
    }
    load.needs_interrupted_divider = has_open_turn(&load.records);
    Ok(load)
}

/// Any turn content after the last `turn_end` (or interrupted divider).
fn has_open_turn(records: &[TimedRecord]) -> bool {
    let mut open = false;
    for r in records {
        match &r.record {
            TranscriptRecord::User { .. }
            | TranscriptRecord::Assistant { .. }
            | TranscriptRecord::ToolUse { .. }
            | TranscriptRecord::ToolResult { .. }
            | TranscriptRecord::Permission { .. } => open = true,
            TranscriptRecord::TurnEnd { .. } => open = false,
            // Once the divider is stored the turn is closed for good.
            TranscriptRecord::Divider {
                kind: DividerKind::Interrupted,
            } => open = false,
            TranscriptRecord::Divider { .. } => {}
        }
    }
    open
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transcript::{Decision, TurnStatus, Usage};
    use serde_json::json;

    fn tmp() -> (tempfile::TempDir, PathBuf) {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("sessions").join("sess_x.jsonl");
        (d, p)
    }

    fn turn_end() -> TranscriptRecord {
        TranscriptRecord::TurnEnd {
            status: TurnStatus::Ok,
            duration_ms: 12,
            usage: Some(Usage { input_tokens: 1, output_tokens: 2, ..Usage::default() }),
            cost_usd: Some(0.25),
            error: None,
        }
    }

    #[test]
    fn roundtrip_all_record_types() {
        let (_d, p) = tmp();
        let mut w = TranscriptWriter::open(&p).unwrap();
        let records = vec![
            TranscriptRecord::User { text: "hi".into() },
            TranscriptRecord::Assistant { message_id: "m".into(), text: "yo".into(), parent_tool_use_id: None },
            TranscriptRecord::ToolUse {
                id: "t1".into(),
                name: "Task".into(),
                input: json!({"a": 1}),
                parent_tool_use_id: None,
            },
            TranscriptRecord::ToolUse {
                id: "t2".into(),
                name: "Bash".into(),
                input: json!({}),
                parent_tool_use_id: Some("t1".into()),
            },
            TranscriptRecord::tool_result("t2", "out".into(), true),
            TranscriptRecord::Permission {
                request_id: "r".into(),
                tool_name: "AskUserQuestion".into(),
                decision: Decision::Allow,
                answers: Some(json!({"Q": "A"})),
            },
            TranscriptRecord::Divider { kind: DividerKind::Resumed },
            turn_end(),
        ];
        for r in &records {
            w.append(r.clone()).unwrap();
        }
        let load = read_transcript(&p).unwrap();
        assert_eq!(load.skipped_lines, 0);
        assert!(!load.needs_interrupted_divider);
        let got: Vec<_> = load.records.into_iter().map(|r| r.record).collect();
        assert_eq!(got, records);
    }

    #[test]
    fn line_format() {
        let (_d, p) = tmp();
        let mut w = TranscriptWriter::open(&p).unwrap();
        w.append(TranscriptRecord::User { text: "hi".into() }).unwrap();
        w.append(TranscriptRecord::Divider { kind: DividerKind::Interrupted }).unwrap();
        let text = std::fs::read_to_string(&p).unwrap();
        let lines: Vec<serde_json::Value> =
            text.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
        assert_eq!(lines[0]["t"], "user");
        assert!(lines[0]["ts"].is_string());
        assert_eq!(lines[1]["t"], "divider");
        assert_eq!(lines[1]["kind"], "interrupted");
        assert!(text.ends_with('\n') && !text.contains("\n\n"));
    }

    #[test]
    fn append_mode_preserves_existing() {
        let (_d, p) = tmp();
        TranscriptWriter::open(&p).unwrap().append(TranscriptRecord::User { text: "1".into() }).unwrap();
        TranscriptWriter::open(&p).unwrap().append(TranscriptRecord::User { text: "2".into() }).unwrap();
        assert_eq!(read_transcript(&p).unwrap().records.len(), 2);
    }

    #[test]
    fn truncation_is_utf8_safe_mid_char() {
        // 65_535 ASCII bytes then a 3-byte char straddling the 65_536 limit.
        let mut s = "a".repeat(MAX_TOOL_RESULT_BYTES - 1);
        s.push('€');
        s.push_str("tail");
        let (out, truncated) = truncate_tool_result(s);
        assert!(truncated);
        assert_eq!(out.len(), MAX_TOOL_RESULT_BYTES - 1);
        assert!(out.is_char_boundary(out.len()));

        let (out, truncated) = truncate_tool_result("b".repeat(MAX_TOOL_RESULT_BYTES));
        assert!(!truncated);
        assert_eq!(out.len(), MAX_TOOL_RESULT_BYTES);

        let (out, truncated) = truncate_tool_result("é".repeat(MAX_TOOL_RESULT_BYTES));
        assert!(truncated);
        assert_eq!(out.len(), MAX_TOOL_RESULT_BYTES); // 2-byte chars align exactly
    }

    #[test]
    fn tool_result_record_marks_truncated() {
        let r = TranscriptRecord::tool_result("t", "x".repeat(70_000), false);
        let TranscriptRecord::ToolResult { content, truncated, .. } = r else { panic!() };
        assert!(truncated);
        assert_eq!(content.len(), MAX_TOOL_RESULT_BYTES);
    }

    #[test]
    fn corrupt_final_line_is_ignored() {
        let (_d, p) = tmp();
        let mut w = TranscriptWriter::open(&p).unwrap();
        w.append(TranscriptRecord::User { text: "hi".into() }).unwrap();
        w.append(turn_end()).unwrap();
        drop(w);
        let mut f = OpenOptions::new().append(true).open(&p).unwrap();
        f.write_all(b"{\"t\":\"assistant\",\"ts\":\"2026-01-01T00:00:0").unwrap();
        drop(f);
        let load = read_transcript(&p).unwrap();
        assert_eq!(load.records.len(), 2);
        assert_eq!(load.skipped_lines, 1);
        assert!(!load.needs_interrupted_divider);
    }

    #[test]
    fn corrupt_interior_line_is_skipped() {
        let (_d, p) = tmp();
        let mut w = TranscriptWriter::open(&p).unwrap();
        w.append(TranscriptRecord::User { text: "a".into() }).unwrap();
        drop(w);
        let mut f = OpenOptions::new().append(true).open(&p).unwrap();
        f.write_all(b"garbage\n").unwrap();
        drop(f);
        let mut w = TranscriptWriter::open(&p).unwrap();
        w.append(TranscriptRecord::User { text: "b".into() }).unwrap();
        let load = read_transcript(&p).unwrap();
        assert_eq!(load.records.len(), 2);
        assert_eq!(load.skipped_lines, 1);
    }

    #[test]
    fn writer_repairs_torn_tail_before_appending() {
        let (_d, p) = tmp();
        TranscriptWriter::open(&p).unwrap().append(TranscriptRecord::User { text: "a".into() }).unwrap();
        let mut f = OpenOptions::new().append(true).open(&p).unwrap();
        f.write_all(b"{\"t\":\"user\",\"te").unwrap();
        drop(f);
        TranscriptWriter::open(&p).unwrap().append(TranscriptRecord::User { text: "b".into() }).unwrap();
        let load = read_transcript(&p).unwrap();
        assert_eq!(load.records.len(), 2); // the new record is not glued to the torn one
        assert_eq!(load.skipped_lines, 1);
    }

    #[test]
    fn detects_unclosed_turn() {
        let (_d, p) = tmp();
        let mut w = TranscriptWriter::open(&p).unwrap();
        w.append(TranscriptRecord::User { text: "a".into() }).unwrap();
        w.append(turn_end()).unwrap();
        assert!(!read_transcript(&p).unwrap().needs_interrupted_divider);
        w.append(TranscriptRecord::User { text: "b".into() }).unwrap();
        w.append(TranscriptRecord::Assistant { message_id: "m".into(), text: "x".into(), parent_tool_use_id: None }).unwrap();
        assert!(read_transcript(&p).unwrap().needs_interrupted_divider);
        w.append(TranscriptRecord::Divider { kind: DividerKind::Interrupted }).unwrap();
        assert!(!read_transcript(&p).unwrap().needs_interrupted_divider);
        w.append(TranscriptRecord::Permission {
            request_id: "r".into(),
            tool_name: "Bash".into(),
            decision: Decision::Deny,
            answers: None,
        })
        .unwrap();
        assert!(read_transcript(&p).unwrap().needs_interrupted_divider);
    }

    #[derive(Clone, Default)]
    struct Captured(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

    impl Write for Captured {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn skipped_lines_are_logged_without_their_content() {
        let (_dir, path) = tmp();
        let bad = r#"{"ts":"2026-01-01T00:00:00Z","t":"SECRET-TEXT"}"#;
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, format!("{bad}\n{bad}\n")).unwrap();
        let log = Captured::default();
        let sink = log.clone();
        let subscriber = tracing_subscriber::fmt().with_writer(move || sink.clone()).finish();
        tracing::subscriber::with_default(subscriber, || read_transcript(&path).unwrap());
        let text = String::from_utf8(log.0.lock().unwrap().clone()).unwrap();
        assert!(text.contains("malformed"), "nothing logged: {text}");
        assert!(!text.contains("SECRET-TEXT"), "content leaked: {text}");
    }

    #[test]
    fn missing_and_empty_files() {
        let (_d, p) = tmp();
        let load = read_transcript(&p).unwrap();
        assert!(load.records.is_empty() && !load.needs_interrupted_divider);
        TranscriptWriter::open(&p).unwrap();
        assert!(read_transcript(&p).unwrap().records.is_empty());
    }
}
