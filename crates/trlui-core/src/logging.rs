//! Rotating file log (5 MB, 3 files) wired to `tracing`.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use crate::error::CoreError;
use crate::paths::TrluiPaths;

pub const MAX_LOG_BYTES: u64 = 5 * 1024 * 1024;
pub const LOG_FILES: usize = 3;

struct Inner {
    path: PathBuf,
    file: File,
    size: u64,
    max_bytes: u64,
    files: usize,
}

/// Size-rotating writer: `trlui.log`, `trlui.log.1`, `trlui.log.2`.
#[derive(Clone)]
pub struct RotatingWriter(Arc<Mutex<Inner>>);

fn rotated(path: &Path, n: usize) -> PathBuf {
    let mut s = path.as_os_str().to_os_string();
    s.push(format!(".{n}"));
    PathBuf::from(s)
}

impl RotatingWriter {
    pub fn open(path: PathBuf, max_bytes: u64, files: usize) -> io::Result<Self> {
        let file = OpenOptions::new().create(true).append(true).open(&path)?;
        let size = file.metadata()?.len();
        Ok(Self(Arc::new(Mutex::new(Inner {
            path,
            file,
            size,
            max_bytes,
            files: files.max(1),
        }))))
    }
}

impl Inner {
    fn rotate(&mut self) -> io::Result<()> {
        // Drop the oldest, shift the rest up, then start a fresh file.
        let oldest = self.files - 1;
        if oldest >= 1 {
            let _ = fs::remove_file(rotated(&self.path, oldest));
            for n in (1..oldest).rev() {
                let from = rotated(&self.path, n);
                if from.exists() {
                    fs::rename(&from, rotated(&self.path, n + 1))?;
                }
            }
            self.file.flush()?;
            fs::rename(&self.path, rotated(&self.path, 1))?;
        } else {
            let _ = fs::remove_file(&self.path);
        }
        self.file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?;
        self.size = 0;
        Ok(())
    }
}

impl Write for RotatingWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut g = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if g.size > 0 && g.size + buf.len() as u64 > g.max_bytes {
            g.rotate()?;
        }
        let n = g.file.write(buf)?;
        g.size += n as u64;
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).file.flush()
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for RotatingWriter {
    type Writer = RotatingWriter;
    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

/// Create `logs/` and `sessions/`, then install the global `tracing` subscriber.
/// Safe to call more than once; later calls only ensure directories exist.
pub fn init_logging(paths: &TrluiPaths) -> Result<(), CoreError> {
    for dir in [paths.logs_dir(), paths.sessions_dir()] {
        fs::create_dir_all(&dir).map_err(|e| CoreError::io(&dir, e))?;
    }
    let log_path = paths.logs_dir().join("trlui.log");
    let writer = RotatingWriter::open(log_path.clone(), MAX_LOG_BYTES, LOG_FILES)
        .map_err(|e| CoreError::io(&log_path, e))?;
    let _ = tracing_subscriber::fmt()
        .with_writer(writer)
        .with_ansi(false)
        .try_init();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotation_keeps_three_files() {
        let t = tempfile::tempdir().unwrap();
        let path = t.path().join("trlui.log");
        let mut w = RotatingWriter::open(path.clone(), 100, 3).unwrap();
        for i in 0..10 {
            w.write_all(format!("{i}{}\n", "x".repeat(59)).as_bytes()).unwrap();
        }
        w.flush().unwrap();
        assert!(path.exists());
        assert!(rotated(&path, 1).exists());
        assert!(rotated(&path, 2).exists());
        assert!(!rotated(&path, 3).exists());
        assert!(fs::metadata(&path).unwrap().len() <= 100);
    }

    #[test]
    fn init_creates_dirs() {
        let t = tempfile::tempdir().unwrap();
        let p = TrluiPaths::from_base(t.path().join(".trlui"));
        init_logging(&p).unwrap();
        assert!(p.logs_dir().is_dir() && p.sessions_dir().is_dir());
    }
}
