//! Single-instance lock on `~/.trlui/trlui.lock`.

use std::fs::{self, File, OpenOptions, TryLockError};

use crate::error::CoreError;
use crate::paths::TrluiPaths;

#[derive(Debug)]
pub enum LockOutcome {
    Acquired(InstanceLock),
    AlreadyRunning,
}

/// Holds the OS file lock until dropped.
#[derive(Debug)]
pub struct InstanceLock {
    _file: File,
}

impl InstanceLock {
    pub fn try_acquire(paths: &TrluiPaths) -> Result<LockOutcome, CoreError> {
        let path = paths.lock_path();
        fs::create_dir_all(paths.base()).map_err(|e| CoreError::io(paths.base(), e))?;
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(&path)
            .map_err(|e| CoreError::io(&path, e))?;
        match file.try_lock() {
            Ok(()) => Ok(LockOutcome::Acquired(InstanceLock { _file: file })),
            Err(TryLockError::WouldBlock) => Ok(LockOutcome::AlreadyRunning),
            Err(TryLockError::Error(e)) => Err(CoreError::io(&path, e)),
        }
    }
}
