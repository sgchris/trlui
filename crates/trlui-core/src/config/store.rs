//! Loading and atomic saving of `config.json`.

use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};

use chrono::Utc;
use serde::Deserialize;

use super::{Config, SUPPORTED_CONFIG_VERSION};
use crate::paths::TrluiPaths;

#[derive(Debug)]
pub enum LoadOutcome {
    Loaded(Config),
    RecoveredFromCorruption { config: Config, backup_path: PathBuf },
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigLoadError {
    #[error("config version {found} is newer than supported version {supported}")]
    UnsupportedVersion { found: u32, supported: u32 },
    #[error("failed to read {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigSaveError {
    #[error("refusing to write config version {0}; only version {SUPPORTED_CONFIG_VERSION} is supported")]
    UnsupportedVersion(u32),
    #[error("failed to serialize config: {0}")]
    Serialize(#[from] serde_json::Error),
    #[error("failed to write {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
}

#[derive(Deserialize)]
struct VersionPeek {
    version: u32,
}

pub struct ConfigStore;

impl ConfigStore {
    pub fn load(paths: &TrluiPaths) -> Result<LoadOutcome, ConfigLoadError> {
        let path = paths.config_path();
        let bytes = match fs::read(&path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Ok(LoadOutcome::Loaded(Config::default()));
            }
            Err(source) => return Err(ConfigLoadError::Io { path, source }),
        };

        // Pass 1: peek the version so a newer file is never parsed or touched.
        if let Ok(peek) = serde_json::from_slice::<VersionPeek>(&bytes)
            && peek.version > SUPPORTED_CONFIG_VERSION
        {
            return Err(ConfigLoadError::UnsupportedVersion {
                found: peek.version,
                supported: SUPPORTED_CONFIG_VERSION,
            });
        }

        // Pass 2: full parse.
        match serde_json::from_slice::<Config>(&bytes) {
            Ok(config) => Ok(LoadOutcome::Loaded(config)),
            Err(err) => {
                tracing::warn!("config.json is corrupt: {err}");
                let backup_path = corrupt_backup_path(&path);
                fs::rename(&path, &backup_path).map_err(|source| ConfigLoadError::Io {
                    path: path.clone(),
                    source,
                })?;
                Ok(LoadOutcome::RecoveredFromCorruption {
                    config: Config::default(),
                    backup_path,
                })
            }
        }
    }

    /// Write `config.json.tmp`, fsync, rename over `config.json`, fsync the directory.
    pub fn save_atomic(paths: &TrluiPaths, config: &Config) -> Result<(), ConfigSaveError> {
        if config.version != SUPPORTED_CONFIG_VERSION {
            return Err(ConfigSaveError::UnsupportedVersion(config.version));
        }
        let json = serde_json::to_vec_pretty(config)?;
        let dir = paths.base().to_path_buf();
        let io = |path: &Path| {
            let path = path.to_path_buf();
            move |source| ConfigSaveError::Io { path, source }
        };
        fs::create_dir_all(&dir).map_err(io(&dir))?;

        let final_path = paths.config_path();
        let tmp_path = dir.join("config.json.tmp");
        let mut file = File::create(&tmp_path).map_err(io(&tmp_path))?;
        file.write_all(&json).map_err(io(&tmp_path))?;
        file.sync_all().map_err(io(&tmp_path))?;
        drop(file);
        fs::rename(&tmp_path, &final_path).map_err(io(&final_path))?;

        #[cfg(unix)]
        File::open(&dir)
            .and_then(|d| d.sync_all())
            .map_err(io(&dir))?;
        Ok(())
    }
}

fn corrupt_backup_path(config_path: &Path) -> PathBuf {
    let ts = Utc::now().format("%Y%m%dT%H%M%SZ");
    let base = format!("config.json.corrupt-{ts}");
    let dir = config_path.parent().unwrap_or_else(|| Path::new("."));
    let mut candidate = dir.join(&base);
    let mut n = 1;
    while candidate.exists() {
        candidate = dir.join(format!("{base}-{n}"));
        n += 1;
    }
    candidate
}
