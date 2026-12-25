//! Keeps the rows that are shown, and spools the rest when the query can't be
//! run again.

use std::io;
use std::path::PathBuf;
use std::sync::Arc;

use crate::model::{Cell, Rest};
use crate::spool::{SpoolFile, SpoolWriter};

pub const ROW_LIMIT: usize = 500;
/// Bytes of values kept in memory.
pub const MEMORY_LIMIT: usize = 200 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flow {
    Continue,
    Stop,
}

enum Spool {
    Unused,
    Writing(SpoolFile, SpoolWriter),
    Failed(String),
}

pub struct RowCollector {
    replayable: bool,
    tmp_dir: PathBuf,
    max_rows: usize,
    max_bytes: usize,
    rows: Vec<Vec<Cell>>,
    bytes: usize,
    total: u64,
    cut: bool,
    size_limited: bool,
    spool: Spool,
}

impl RowCollector {
    /// `replayable`: stop once cut. Otherwise read to the end and spool the rest
    /// into `tmp_dir`.
    pub fn new(replayable: bool, tmp_dir: PathBuf) -> Self {
        Self {
            replayable,
            tmp_dir,
            max_rows: ROW_LIMIT,
            max_bytes: MEMORY_LIMIT,
            rows: Vec::new(),
            bytes: 0,
            total: 0,
            cut: false,
            size_limited: false,
            spool: Spool::Unused,
        }
    }

    pub fn with_limits(mut self, rows: usize, bytes: usize) -> Self {
        self.max_rows = rows;
        self.max_bytes = bytes;
        self
    }

    pub fn push(&mut self, row: Vec<Cell>) -> Flow {
        self.total += 1;
        if !self.cut {
            let bytes = self.bytes + row.iter().map(Cell::size).sum::<usize>();
            let full = self.rows.len() >= self.max_rows;
            if !full && (self.rows.is_empty() || bytes <= self.max_bytes) {
                self.bytes = bytes;
                self.rows.push(row);
                return Flow::Continue;
            }
            self.cut = true;
            self.size_limited = !full;
        }
        if self.replayable {
            return Flow::Stop;
        }
        if let Err(e) = self.spill(&row) {
            // Dropping the writer and file deletes the partial file.
            self.spool = Spool::Failed(failure(&e));
        }
        Flow::Continue
    }

    fn spill(&mut self, row: &[Cell]) -> io::Result<()> {
        if matches!(self.spool, Spool::Unused) {
            let (file, writer) = SpoolFile::create(&self.tmp_dir)?;
            self.spool = Spool::Writing(file, writer);
        }
        match &mut self.spool {
            Spool::Writing(_, writer) => writer.write(row),
            Spool::Unused | Spool::Failed(_) => Ok(()),
        }
    }

    /// The kept rows, what became of the others, and whether the byte limit cut.
    pub fn finish(self) -> (Vec<Vec<Cell>>, Rest, bool) {
        let total = self.total;
        let rest = match self.spool {
            _ if !self.cut => Rest::None,
            _ if self.replayable => Rest::More,
            Spool::Writing(file, writer) => match writer.finish() {
                Ok(()) => Rest::Spooled {
                    total,
                    file: Arc::new(file),
                },
                Err(e) => Rest::Lost {
                    total,
                    reason: failure(&e),
                },
            },
            Spool::Failed(reason) => Rest::Lost { total, reason },
            // A cut query that isn't replayable always tries to spool.
            Spool::Unused => Rest::Lost {
                total,
                reason: String::new(),
            },
        };
        (self.rows, rest, self.size_limited)
    }
}

fn failure(e: &io::Error) -> String {
    format!("Couldn't write the temporary file: {e}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(i: u32) -> Vec<Cell> {
        vec![
            Cell::Number(i.to_string()),
            Cell::Null,
            Cell::Binary(vec![0, i as u8]),
            Cell::Text(format!("a\r\nb{i}")),
        ]
    }

    fn collect(
        replayable: bool,
        tmp: &std::path::Path,
        n: u32,
    ) -> (Vec<Flow>, Vec<Vec<Cell>>, Rest) {
        let mut c = RowCollector::new(replayable, tmp.to_path_buf()).with_limits(3, 1 << 20);
        let flows = (0..n).map(|i| c.push(row(i))).collect();
        let (rows, rest, size_limited) = c.finish();
        assert!(!size_limited);
        (flows, rows, rest)
    }

    #[test]
    fn replayable_stops_after_limit() {
        let tmp = tempfile::tempdir().unwrap();
        let (flows, rows, rest) = collect(true, tmp.path(), 4);
        assert_eq!(
            flows,
            [Flow::Continue, Flow::Continue, Flow::Continue, Flow::Stop]
        );
        assert_eq!((rows.len(), rest), (3, Rest::More));
        assert_eq!(tmp.path().read_dir().unwrap().count(), 0);
    }

    #[test]
    fn exact_limit_is_not_cut() {
        let tmp = tempfile::tempdir().unwrap();
        for replayable in [true, false] {
            let (_, rows, rest) = collect(replayable, tmp.path(), 3);
            assert_eq!((rows.len(), rest), (3, Rest::None));
        }
    }

    #[test]
    fn other_queries_spool_the_rest() {
        let tmp = tempfile::tempdir().unwrap();
        let (flows, rows, rest) = collect(false, &tmp.path().join("new"), 10);
        assert!(flows.iter().all(|f| *f == Flow::Continue));
        assert_eq!(rows, (0..3).map(row).collect::<Vec<_>>());
        let Rest::Spooled { total, file } = rest else {
            panic!("{rest:?}");
        };
        assert_eq!(total, 10);
        let spooled: Vec<_> = file.read().unwrap().map(Result::unwrap).collect();
        assert_eq!(spooled, (3..10).map(row).collect::<Vec<_>>());
    }

    #[test]
    fn size_limit_cuts_early() {
        let tmp = tempfile::tempdir().unwrap();
        let text = |n: usize| vec![Cell::Text("x".repeat(n))];
        let mut c = RowCollector::new(false, tmp.path().to_path_buf()).with_limits(500, 10);
        for n in [6, 6, 1] {
            c.push(text(n));
        }
        let (rows, rest, size_limited) = c.finish();
        assert!(size_limited);
        assert_eq!(rows, [text(6)]);
        assert!(matches!(rest, Rest::Spooled { total: 3, .. }));

        // The first row is kept however large it is.
        let mut c = RowCollector::new(true, tmp.path().to_path_buf()).with_limits(500, 10);
        assert_eq!(c.push(text(50)), Flow::Continue);
        assert_eq!(c.push(text(0)), Flow::Stop);
        assert_eq!(c.finish(), (vec![text(50)], Rest::More, true));
    }

    #[test]
    fn spool_failure_is_reported_not_fatal() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let (flows, rows, rest) = collect(false, file.path(), 10);
        assert!(flows.iter().all(|f| *f == Flow::Continue));
        assert_eq!(rows.len(), 3);
        assert!(
            matches!(rest, Rest::Lost { total: 10, ref reason } if !reason.is_empty()),
            "{rest:?}"
        );
    }

    #[test]
    fn spool_is_deleted_on_drop() {
        let tmp = tempfile::tempdir().unwrap();
        let (_, _, rest) = collect(false, tmp.path(), 5);
        let count = || tmp.path().read_dir().unwrap().count();
        assert_eq!(count(), 1);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let entry = tmp.path().read_dir().unwrap().next().unwrap().unwrap();
            assert_eq!(
                entry.metadata().unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        drop(rest);
        assert_eq!(count(), 0);
    }
}
