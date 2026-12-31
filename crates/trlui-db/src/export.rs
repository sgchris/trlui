//! CSV, JSON and clipboard writers (database spec §8.3, §8.5).

use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};

use crate::json::{json_keys, record};
use crate::model::{Cell, Column, Rest, ResultSet};

pub trait RowSink: Send {
    fn begin(&mut self, c: &[Column]) -> io::Result<()>;
    fn row(&mut self, r: &[Cell]) -> io::Result<()>;
    fn end(&mut self) -> io::Result<()>;
}

/// The value as plain text: `NULL` is empty, binary is `0x…`.
pub fn plain(cell: &Cell) -> String {
    match cell {
        Cell::Null => String::new(),
        Cell::Text(s) | Cell::Number(s) | Cell::Json(s) => s.clone(),
        Cell::Bool(b) => b.to_string(),
        Cell::Binary(bytes) => {
            use std::fmt::Write as _;
            let mut out = String::from("0x");
            for byte in bytes {
                let _ = write!(out, "{byte:02x}");
            }
            out
        }
    }
}

fn quote(text: &str) -> String {
    format!("\"{}\"", text.replace('"', "\"\""))
}

fn csv_field(text: &str) -> String {
    let needs_quotes = text.is_empty()
        || text.contains([',', '"', '\r', '\n'])
        || text.starts_with(' ')
        || text.ends_with(' ');
    if needs_quotes {
        quote(text)
    } else {
        text.to_string()
    }
}

/// RFC 4180 with CRLF. `NULL` is an empty field and an empty string is `""`,
/// which the `csv` crate can't tell apart.
pub struct CsvSink<W> {
    out: W,
}

impl<W: Write + Send> CsvSink<W> {
    pub fn new(out: W) -> Self {
        Self { out }
    }

    fn line(&mut self, fields: impl Iterator<Item = String>) -> io::Result<()> {
        let line = fields.collect::<Vec<_>>().join(",");
        write!(self.out, "{line}\r\n")
    }
}

impl<W: Write + Send> RowSink for CsvSink<W> {
    fn begin(&mut self, c: &[Column]) -> io::Result<()> {
        self.line(c.iter().map(|c| csv_field(&c.name)))
    }

    fn row(&mut self, r: &[Cell]) -> io::Result<()> {
        self.line(r.iter().map(|cell| match cell {
            Cell::Null => String::new(),
            cell => csv_field(&plain(cell)),
        }))
    }

    fn end(&mut self) -> io::Result<()> {
        self.out.flush()
    }
}

/// One array of row objects.
pub struct JsonSink<W> {
    out: W,
    keys: Vec<String>,
    any: bool,
}

impl<W: Write + Send> JsonSink<W> {
    pub fn new(out: W) -> Self {
        Self {
            out,
            keys: Vec::new(),
            any: false,
        }
    }
}

impl<W: Write + Send> RowSink for JsonSink<W> {
    fn begin(&mut self, c: &[Column]) -> io::Result<()> {
        self.keys = json_keys(c);
        self.out.write_all(b"[")
    }

    fn row(&mut self, r: &[Cell]) -> io::Result<()> {
        let separator = if self.any { "," } else { "" };
        self.any = true;
        write!(self.out, "{separator}\n  {}", record(&self.keys, r, 2))
    }

    fn end(&mut self) -> io::Result<()> {
        let close = if self.any { "\n]\n" } else { "]\n" };
        self.out.write_all(close.as_bytes())?;
        self.out.flush()
    }
}

/// Writes to `<target>.part`, renamed by `commit`. Dropped without it, the part
/// file is deleted and the target is left alone.
pub struct PartFile {
    target: PathBuf,
    part: PathBuf,
    /// `None` once committed or closed.
    out: Option<BufWriter<File>>,
    done: bool,
}

impl PartFile {
    pub fn create(target: &Path) -> io::Result<Self> {
        let mut part = OsString::from(target);
        part.push(".part");
        let part = PathBuf::from(part);
        let file = File::create(&part)?;
        Ok(Self {
            target: target.to_path_buf(),
            part,
            out: Some(BufWriter::new(file)),
            done: false,
        })
    }

    pub fn commit(mut self) -> io::Result<()> {
        if let Some(out) = self.out.take() {
            let file = out.into_inner().map_err(io::IntoInnerError::into_error)?;
            file.sync_all()?;
        }
        fs::rename(&self.part, &self.target)?;
        self.done = true;
        Ok(())
    }

    fn out(&mut self) -> io::Result<&mut BufWriter<File>> {
        self.out
            .as_mut()
            .ok_or_else(|| io::Error::other("the file is closed"))
    }
}

impl Write for PartFile {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.out()?.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.out()?.flush()
    }
}

impl Drop for PartFile {
    fn drop(&mut self) {
        // Close before deleting.
        self.out = None;
        if !self.done
            && let Err(e) = fs::remove_file(&self.part)
        {
            tracing::warn!("couldn't delete {}: {e}", self.part.display());
        }
    }
}

/// Every row of a result, from memory and its spool file. Fails for a result
/// that doesn't have them all, so a partial file can't pass for a full one.
pub fn write_result(result: &ResultSet, sink: &mut dyn RowSink) -> io::Result<u64> {
    let (spool, total) = match &result.rest {
        Rest::None => (None, result.rows.len() as u64),
        Rest::Spooled { total, file } => (Some(file), *total),
        Rest::More => return Err(io::Error::other("the query has to run again")),
        Rest::Lost { reason, .. } => return Err(io::Error::other(reason.clone())),
    };
    sink.begin(&result.columns)?;
    let mut written = 0;
    for row in &result.rows {
        sink.row(row)?;
        written += 1;
    }
    if let Some(file) = spool {
        for row in file.read()? {
            sink.row(&row?)?;
            written += 1;
        }
    }
    if written != total {
        return Err(io::Error::other("the temporary file is incomplete"));
    }
    sink.end()?;
    Ok(written)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextFormat {
    Csv,
    Json,
}

/// A whole result as text, for the clipboard.
#[derive(Debug, PartialEq, Eq)]
pub struct Copied {
    pub text: String,
    pub rows: u64,
    /// The result has more rows than are held.
    pub partial: bool,
}

/// Keeps what is written, up to `limit` bytes.
struct Capped {
    out: Vec<u8>,
    limit: usize,
}

impl Write for Capped {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if buf.len() > self.limit - self.out.len() {
            return Err(io::Error::other("too large to copy"));
        }
        self.out.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Every held row of a result in the format of a download. Fails above `limit`
/// bytes.
pub fn copy_result(result: &ResultSet, format: TextFormat, limit: usize) -> io::Result<Copied> {
    let mut held = Capped {
        out: Vec::new(),
        limit,
    };
    let partial = matches!(result.rest, Rest::More | Rest::Lost { .. });
    let mut sink: Box<dyn RowSink + '_> = match format {
        TextFormat::Csv => Box::new(CsvSink::new(&mut held)),
        TextFormat::Json => Box::new(JsonSink::new(&mut held)),
    };
    let rows = if partial {
        sink.begin(&result.columns)?;
        for row in &result.rows {
            sink.row(row)?;
        }
        sink.end()?;
        result.rows.len() as u64
    } else {
        write_result(result, sink.as_mut())?
    };
    drop(sink);
    let text = String::from_utf8(held.out).map_err(io::Error::other)?;
    Ok(Copied {
        text,
        rows,
        partial,
    })
}

/// Tab-separated text for the clipboard.
pub fn tsv(columns: Option<&[Column]>, rows: &[&[Cell]]) -> String {
    fn field(text: String) -> String {
        if text.contains(['\t', '"', '\r', '\n']) {
            quote(&text)
        } else {
            text
        }
    }
    let header = columns.map(|columns| {
        columns
            .iter()
            .map(|c| field(c.name.clone()))
            .collect::<Vec<_>>()
            .join("\t")
    });
    let lines = rows.iter().map(|row| {
        row.iter()
            .map(|cell| field(plain(cell)))
            .collect::<Vec<_>>()
            .join("\t")
    });
    header
        .into_iter()
        .chain(lines)
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::collect::RowCollector;
    use crate::model::Rest;

    fn result(names: &[&str], rows: Vec<Vec<Cell>>, rest: Rest) -> ResultSet {
        ResultSet {
            columns: names
                .iter()
                .map(|n| Column {
                    name: n.to_string(),
                    type_name: None,
                    numeric: false,
                })
                .collect(),
            rows,
            rest,
            size_limited: false,
            sql: "select".into(),
            replayable: true,
        }
    }

    fn text(s: &str) -> Cell {
        Cell::Text(s.into())
    }

    fn csv(result: &ResultSet) -> String {
        let mut out = Vec::new();
        write_result(result, &mut CsvSink::new(&mut out)).unwrap();
        String::from_utf8(out).unwrap()
    }

    fn json(result: &ResultSet) -> String {
        let mut out = Vec::new();
        write_result(result, &mut JsonSink::new(&mut out)).unwrap();
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn csv_null_versus_empty() {
        let r = result(
            &["a", "b", "c"],
            vec![vec![Cell::Null, text(""), text("x,\"y\"\n")]],
            Rest::None,
        );
        assert_eq!(csv(&r), "a,b,c\r\n,\"\",\"x,\"\"y\"\"\n\"\r\n");
    }

    #[test]
    fn csv_quotes_only_when_needed() {
        let r = result(
            &["a b", " c"],
            vec![vec![text("x y"), text("z ")]],
            Rest::None,
        );
        assert_eq!(csv(&r), "a b,\" c\"\r\nx y,\"z \"\r\n");
    }

    #[test]
    fn json_file_is_valid() {
        let r = result(
            &["id", "id"],
            vec![
                vec![Cell::Number("1".into()), text("{\"a\":[]}")],
                vec![Cell::Number("2".into()), Cell::Null],
            ],
            Rest::None,
        );
        let value: serde_json::Value = serde_json::from_str(&json(&r)).unwrap();
        assert_eq!(
            value,
            serde_json::json!([{"id": 1, "id_2": {"a": []}}, {"id": 2, "id_2": null}])
        );
        assert_eq!(json(&result(&["a"], vec![], Rest::None)).trim(), "[]");
    }

    #[test]
    fn spooled_rows_are_written_too() {
        let tmp = tempfile::tempdir().unwrap();
        let mut c = RowCollector::new(false, tmp.path().to_path_buf()).with_limits(2, 1000);
        for i in 0..5 {
            c.push(vec![Cell::Number(i.to_string())]);
        }
        let (rows, rest, _) = c.finish();
        let r = result(&["n"], rows, rest);
        let mut out = Vec::new();
        assert_eq!(write_result(&r, &mut CsvSink::new(&mut out)).unwrap(), 5);
        assert_eq!(out, b"n\r\n0\r\n1\r\n2\r\n3\r\n4\r\n");
    }

    #[test]
    fn cut_results_cannot_be_written_from_memory() {
        let lost = Rest::Lost {
            total: 9,
            reason: "full".into(),
        };
        for rest in [Rest::More, lost] {
            let mut out = Vec::new();
            let r = result(&["a"], vec![vec![Cell::Null]], rest);
            assert!(write_result(&r, &mut CsvSink::new(&mut out)).is_err());
            assert!(out.is_empty());
        }
    }

    #[test]
    fn a_copy_has_every_row_that_is_held() {
        let tmp = tempfile::tempdir().unwrap();
        let mut c = RowCollector::new(false, tmp.path().to_path_buf()).with_limits(2, 1000);
        for i in 0..3 {
            c.push(vec![Cell::Number(i.to_string())]);
        }
        let (rows, rest, _) = c.finish();
        let spooled = result(&["n"], rows, rest);
        let copied = copy_result(&spooled, TextFormat::Csv, 1000).unwrap();
        assert_eq!(copied.text, "n\r\n0\r\n1\r\n2\r\n");
        assert_eq!((copied.rows, copied.partial), (3, false));
        let copied = copy_result(&spooled, TextFormat::Json, 1000).unwrap();
        assert_eq!(copied.text, json(&spooled));

        let cut = result(&["n"], vec![vec![Cell::Null]], Rest::More);
        let copied = copy_result(&cut, TextFormat::Csv, 1000).unwrap();
        assert_eq!(copied.text, "n\r\n\r\n");
        assert_eq!((copied.rows, copied.partial), (1, true));

        assert!(copy_result(&spooled, TextFormat::Csv, 5).is_err());
    }

    #[test]
    fn dropped_part_file_keeps_existing() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("out.csv");
        let part = dir.path().join("out.csv.part");
        fs::write(&target, "old").unwrap();

        let mut file = PartFile::create(&target).unwrap();
        file.write_all(b"new").unwrap();
        assert!(part.exists());
        drop(file);
        assert_eq!(fs::read_to_string(&target).unwrap(), "old");
        assert!(!part.exists());

        let mut file = PartFile::create(&target).unwrap();
        file.write_all(b"new").unwrap();
        file.commit().unwrap();
        assert_eq!(fs::read_to_string(&target).unwrap(), "new");
        assert!(!part.exists());
    }

    #[test]
    fn clipboard_text() {
        let columns = result(&["a", "b"], vec![], Rest::None).columns;
        let one = [text("x\ty"), Cell::Null];
        let two = [text("say \"hi\""), Cell::Binary(vec![1])];
        assert_eq!(
            tsv(Some(&columns), &[&one, &two]),
            "a\tb\n\"x\ty\"\t\n\"say \"\"hi\"\"\"\t0x01"
        );
        assert_eq!(tsv(None, &[&one[1..]]), "");
        assert_eq!(plain(&Cell::Bool(false)), "false");
    }
}
