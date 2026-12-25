//! What a download needs besides the rows: whether it can have them all, its
//! name and its writers (database spec §8.5).

use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use chrono::{DateTime, Local};
use trlui_db::export::{CsvSink, JsonSink, PartFile, RowSink};
use trlui_db::model::{Cell, Column, Rest, ResultSet, Target};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportFormat {
    Csv,
    Json,
}

impl ExportFormat {
    pub fn extension(self) -> &'static str {
        match self {
            Self::Csv => "csv",
            Self::Json => "json",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExportPlan {
    /// The rows kept, and those spooled.
    FromMemory,
    RunAgain,
    Unavailable(String),
}

pub fn export_plan(r: &ResultSet) -> ExportPlan {
    match &r.rest {
        Rest::None | Rest::Spooled { .. } => ExportPlan::FromMemory,
        Rest::More => ExportPlan::RunAgain,
        Rest::Lost { reason, .. } => ExportPlan::Unavailable(reason.clone()),
    }
}

pub fn suggested_file_name(connection: &str, now: DateTime<Local>, f: ExportFormat) -> String {
    let name: String = connection
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '-'
            }
        })
        .collect();
    format!("{name}-{}.{}", now.format("%Y%m%d-%H%M%S"), f.extension())
}

/// Whether saving to `target` would overwrite the database being read.
pub fn is_open_database(connection: &Target, target: &Path) -> bool {
    let Target::Sqlite(lite) = connection else {
        return false;
    };
    ["", "-wal", "-shm", "-journal"].iter().any(|suffix| {
        let mut file = lite.path.clone().into_os_string();
        file.push(suffix);
        let file = PathBuf::from(file);
        file == target || same_file::is_same_file(&file, target).unwrap_or(false)
    })
}

/// Counts the rows written, and fails once `cancel` is set.
struct Counted<'a> {
    sink: Box<dyn RowSink + 'a>,
    rows: &'a AtomicU64,
    cancel: &'a AtomicBool,
}

impl RowSink for Counted<'_> {
    fn begin(&mut self, c: &[Column]) -> io::Result<()> {
        self.sink.begin(c)
    }

    fn row(&mut self, r: &[Cell]) -> io::Result<()> {
        if self.cancel.load(Ordering::Relaxed) {
            return Err(io::Error::other("cancelled"));
        }
        self.sink.row(r)?;
        self.rows.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    fn end(&mut self) -> io::Result<()> {
        if self.cancel.load(Ordering::Relaxed) {
            return Err(io::Error::other("cancelled"));
        }
        self.sink.end()
    }
}

/// The writer of `format` into `part`.
pub fn sink<'a>(
    format: ExportFormat,
    part: &'a mut PartFile,
    rows: &'a AtomicU64,
    cancel: &'a AtomicBool,
) -> impl RowSink + 'a {
    let sink: Box<dyn RowSink + 'a> = match format {
        ExportFormat::Csv => Box::new(CsvSink::new(part)),
        ExportFormat::Json => Box::new(JsonSink::new(part)),
    };
    Counted { sink, rows, cancel }
}
