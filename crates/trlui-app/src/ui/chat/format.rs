//! Pure formatters for collapsed tool lines and the status bar (Spec §7.4).

use std::path::Path;

use gpui_kit_assets::IconName;
use serde_json::Value;
use trlui_core::config::SessionStats;

/// `raw` relative to the worktree when inside it, else unchanged.
pub fn display_path(raw: &str, worktree: &Path) -> String {
    match Path::new(raw).strip_prefix(worktree) {
        Ok(rel) if !rel.as_os_str().is_empty() => rel.to_string_lossy().into_owned(),
        _ => raw.to_string(),
    }
}

/// `(added, removed)` line counts of an `Edit` input.
pub fn edit_line_counts(input: &Value) -> (usize, usize) {
    let n = |k: &str| input.get(k).and_then(Value::as_str).map_or(0, |s| s.lines().count());
    (n("new_string"), n("old_string"))
}

fn str_field<'a>(input: &'a Value, key: &str) -> Option<&'a str> {
    input.get(key).and_then(Value::as_str).filter(|s| !s.is_empty())
}

/// The collapsed line without the caret, e.g. `Read src/lib.rs`.
pub fn tool_header(name: &str, input: &Value, worktree: &Path) -> String {
    let with = |detail: Option<String>| match detail {
        Some(d) => format!("{name} {d}"),
        None => name.to_string(),
    };
    match name {
        "Read" | "Write" => with(str_field(input, "file_path").map(|p| display_path(p, worktree))),
        "Edit" => match str_field(input, "file_path") {
            Some(p) => {
                let (add, del) = edit_line_counts(input);
                format!("Edit {} (+{add} \u{2212}{del})", display_path(p, worktree))
            }
            None => name.to_string(),
        },
        "Bash" => match str_field(input, "command") {
            Some(c) => format!("Bash: {}", c.lines().next().unwrap_or("")),
            None => name.to_string(),
        },
        "Grep" | "Glob" => with(str_field(input, "pattern").map(str::to_string)),
        _ => name.to_string(),
    }
}

/// Icon for a tool's collapsed line.
pub fn tool_icon(name: &str) -> IconName {
    match name {
        "Read" => IconName::FileText,
        "Write" | "Edit" | "MultiEdit" | "NotebookEdit" => IconName::FilePen,
        "Bash" | "PowerShell" => IconName::Terminal,
        "Grep" | "Glob" => IconName::Search,
        "Task" | "Agent" => IconName::Bot,
        "WebFetch" | "WebSearch" => IconName::Globe,
        "TodoWrite" => IconName::ListTodo,
        _ => IconName::Wrench,
    }
}

fn scaled(n: u64, div: f64, suffix: &str) -> String {
    let v = (n as f64 / div * 10.0).round() / 10.0;
    if v.fract() == 0.0 {
        format!("{}{suffix}", v as u64)
    } else {
        format!("{v:.1}{suffix}")
    }
}

pub fn format_tokens(n: u64) -> String {
    if n < 1000 {
        n.to_string()
    } else if n < 999_950 {
        scaled(n, 1e3, "K")
    } else {
        scaled(n, 1e6, "M")
    }
}

pub fn format_duration_ms(ms: u64) -> String {
    let s = ms / 1000;
    if s < 60 {
        format!("{s}s")
    } else if s < 3600 {
        format!("{}m {:02}s", s / 60, s % 60)
    } else {
        format!("{}h {:02}m", s / 3600, (s % 3600) / 60)
    }
}

pub fn format_cost(usd: f64) -> String {
    format!("~${usd:.2} est.")
}

pub fn tokens_in(s: &SessionStats) -> u64 {
    s.input_tokens + s.cache_creation_tokens + s.cache_read_tokens
}

pub fn token_tooltip(s: &SessionStats) -> String {
    format!(
        "Input: {}\nCache read: {}\nCache creation: {}\nOutput: {}\nTurns: {}",
        format_tokens(s.input_tokens),
        format_tokens(s.cache_read_tokens),
        format_tokens(s.cache_creation_tokens),
        format_tokens(s.output_tokens),
        s.turns
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn headers_per_tool() {
        let wt = Path::new("/w");
        assert_eq!(tool_header("Read", &json!({"file_path": "/w/src/lib.rs"}), wt), "Read src/lib.rs");
        assert_eq!(tool_header("Write", &json!({"file_path": "/elsewhere/x"}), wt), "Write /elsewhere/x");
        assert_eq!(
            tool_header("Edit", &json!({"file_path": "/w/a.rs", "old_string": "x", "new_string": "a\nb\nc"}), wt),
            "Edit a.rs (+3 \u{2212}1)"
        );
        assert_eq!(tool_header("Bash", &json!({"command": "cargo test\n--all"}), wt), "Bash: cargo test");
        assert_eq!(tool_header("Grep", &json!({"pattern": "fn main"}), wt), "Grep fn main");
        assert_eq!(tool_header("Glob", &json!({"pattern": "**/*.rs"}), wt), "Glob **/*.rs");
        assert_eq!(tool_header("Task", &json!({"description": "x"}), wt), "Task");
        assert_eq!(tool_header("Read", &json!({}), wt), "Read");
    }

    #[test]
    fn token_and_time_formats() {
        assert_eq!(format_tokens(999), "999");
        assert_eq!(format_tokens(1000), "1K");
        assert_eq!(format_tokens(18_420), "18.4K");
        assert_eq!(format_tokens(999_999), "1M");
        assert_eq!(format_tokens(1_250_000), "1.3M");
        assert_eq!(format_duration_ms(0), "0s");
        assert_eq!(format_duration_ms(45_000), "45s");
        assert_eq!(format_duration_ms(728_000), "12m 08s");
        assert_eq!(format_duration_ms(3_725_000), "1h 02m");
        assert_eq!(format_cost(0.1449), "~$0.14 est.");
    }

    #[test]
    fn tokens_in_sums_cache() {
        let s = SessionStats {
            input_tokens: 10,
            cache_read_tokens: 5,
            cache_creation_tokens: 2,
            ..Default::default()
        };
        assert_eq!(tokens_in(&s), 17);
    }
}
