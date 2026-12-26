//! Temporary file for rows past the display limit of a query that can't be
//! run again (database spec §6.5). One JSON array of cells per line.

use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};

use crate::model::Cell;
use crate::store::private_options;

/// Deletes the file when dropped.
#[derive(Debug, PartialEq, Eq)]
pub struct SpoolFile {
    path: PathBuf,
}

impl SpoolFile {
    /// A new `<ulid>.rows` file in `dir`, which is created if needed.
    pub(crate) fn create(dir: &Path) -> io::Result<(Self, SpoolWriter)> {
        fs::create_dir_all(dir)?;
        let path = dir.join(format!("{}.rows", ulid::Ulid::generate()));
        let file = private_options().open(&path)?;
        Ok((Self { path }, SpoolWriter(BufWriter::new(file))))
    }

    pub fn read(&self) -> io::Result<impl Iterator<Item = io::Result<Vec<Cell>>>> {
        let lines = BufReader::new(File::open(&self.path)?).lines();
        Ok(lines.map(|line| serde_json::from_str(&line?).map_err(io::Error::from)))
    }
}

impl Drop for SpoolFile {
    fn drop(&mut self) {
        if let Err(e) = fs::remove_file(&self.path) {
            tracing::warn!("couldn't delete {}: {e}", self.path.display());
        }
    }
}

pub(crate) struct SpoolWriter(BufWriter<File>);

impl SpoolWriter {
    pub(crate) fn write(&mut self, row: &[Cell]) -> io::Result<()> {
        serde_json::to_writer(&mut self.0, row)?;
        self.0.write_all(b"\n")
    }

    pub(crate) fn finish(mut self) -> io::Result<()> {
        self.0.flush()
    }
}
