//! `~/.trlui/code.json`: what the Code tab remembers.

use std::fs::{self, OpenOptions};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use trlui_core::TrluiPaths;

pub const CODE_VERSION: u32 = 1;
pub const DEFAULT_SIDEBAR_WIDTH: f32 = 280.0;
pub const DEFAULT_FONT_SIZE: f32 = 13.0;
/// How many worktrees are remembered.
pub const MAX_WORKTREES: usize = 50;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CodeConfig {
    pub version: u32,
    /// The worktree shown last.
    pub worktree: Option<PathBuf>,
    pub sidebar_width: f32,
    /// Long lines are wrapped in the editor.
    pub wrap: bool,
    /// Of the editor's text, in pixels.
    pub font_size: f32,
    /// The editor's colour theme, by its id.
    pub theme: String,
    /// Most recently used first.
    pub worktrees: Vec<WorktreeMemory>,
}

impl Default for CodeConfig {
    fn default() -> Self {
        Self {
            version: CODE_VERSION,
            worktree: None,
            sidebar_width: DEFAULT_SIDEBAR_WIDTH,
            wrap: false,
            font_size: DEFAULT_FONT_SIZE,
            theme: String::new(),
            worktrees: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WorktreeMemory {
    pub path: PathBuf,
    pub expanded: Vec<PathBuf>,
    pub open: Vec<OpenFile>,
    pub active: Option<PathBuf>,
    /// Files shown here, latest first.
    pub recent: Vec<PathBuf>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct OpenFile {
    pub path: PathBuf,
    pub caret: usize,
    pub scroll_line: usize,
}

#[derive(Debug)]
pub enum Loaded {
    Ok(CodeConfig),
    /// The file couldn't be read and was moved to `backup`; start empty.
    Recovered {
        backup: PathBuf,
    },
    /// Written by a newer Trlui; never write over it.
    Newer {
        found: u32,
    },
}

#[derive(Deserialize)]
struct VersionPeek {
    version: u32,
}

fn config_path(paths: &TrluiPaths) -> PathBuf {
    paths.base().join("code.json")
}

/// A missing file is an empty configuration.
pub fn load(paths: &TrluiPaths) -> io::Result<Loaded> {
    let path = config_path(paths);
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return Ok(Loaded::Ok(CodeConfig::default()));
        }
        Err(e) => return Err(e),
    };
    // A newer file is never parsed or touched.
    if let Ok(peek) = serde_json::from_slice::<VersionPeek>(&bytes)
        && peek.version > CODE_VERSION
    {
        return Ok(Loaded::Newer {
            found: peek.version,
        });
    }
    match serde_json::from_slice(&bytes) {
        Ok(config) => Ok(Loaded::Ok(config)),
        Err(e) => {
            tracing::warn!("code.json is corrupt: {e}");
            let backup = backup_path(&path);
            fs::rename(&path, &backup)?;
            Ok(Loaded::Recovered { backup })
        }
    }
}

fn backup_path(path: &Path) -> PathBuf {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let base = format!("code.json.corrupt-{seconds}");
    let mut candidate = path.with_file_name(&base);
    let mut n = 1;
    while candidate.exists() {
        candidate = path.with_file_name(format!("{base}-{n}"));
        n += 1;
    }
    candidate
}

/// Atomically replace the file, readable by the user alone.
pub fn save(paths: &TrluiPaths, config: &CodeConfig) -> io::Result<()> {
    if config.version != CODE_VERSION {
        return Err(io::Error::other(format!(
            "code.json version {} can't be written",
            config.version
        )));
    }
    let mut written = config.clone();
    written.worktrees.truncate(MAX_WORKTREES);
    let json = serde_json::to_vec_pretty(&written)?;
    fs::create_dir_all(paths.base())?;
    let path = config_path(paths);
    let tmp = paths.base().join("code.json.tmp");
    // A leftover may have other permissions, so it is never reused.
    match fs::remove_file(&tmp) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(&tmp)?;
    file.write_all(&json)?;
    file.sync_all()?;
    drop(file);
    fs::rename(&tmp, &path)?;
    #[cfg(unix)]
    fs::File::open(paths.base())?.sync_all()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths() -> (tempfile::TempDir, TrluiPaths) {
        let dir = tempfile::tempdir().unwrap();
        let paths = TrluiPaths::from_base(dir.path().join(".trlui"));
        (dir, paths)
    }

    fn file(paths: &TrluiPaths) -> PathBuf {
        paths.base().join("code.json")
    }

    fn loaded(paths: &TrluiPaths) -> CodeConfig {
        match load(paths).unwrap() {
            Loaded::Ok(config) => config,
            other => panic!("{other:?}"),
        }
    }

    fn memory(n: usize) -> WorktreeMemory {
        WorktreeMemory {
            path: format!("/w/{n}").into(),
            ..Default::default()
        }
    }

    #[test]
    fn a_missing_file_is_empty() {
        let (_dir, paths) = paths();
        let config = loaded(&paths);
        assert_eq!(config, CodeConfig::default());
        assert_eq!((config.version, config.sidebar_width), (1, 280.0));
        assert_eq!((config.wrap, config.font_size), (false, 13.0));
        assert!(!file(&paths).exists());
    }

    #[test]
    fn round_trip() {
        let (_dir, paths) = paths();
        let config = CodeConfig {
            worktree: Some("/w/1".into()),
            sidebar_width: 333.0,
            wrap: true,
            font_size: 16.0,
            worktrees: vec![WorktreeMemory {
                path: "/w/1".into(),
                expanded: vec!["src".into()],
                open: vec![OpenFile {
                    path: "src/a.rs".into(),
                    caret: 7,
                    scroll_line: 2,
                }],
                active: Some("src/a.rs".into()),
                recent: vec!["src/a.rs".into()],
            }],
            ..Default::default()
        };
        save(&paths, &config).unwrap();
        save(&paths, &config).unwrap();
        assert_eq!(loaded(&paths), config);
        assert_eq!(fs::read_dir(paths.base()).unwrap().count(), 1);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(file(&paths)).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    #[test]
    fn missing_fields_are_filled_in() {
        let (_dir, paths) = paths();
        fs::create_dir_all(paths.base()).unwrap();
        fs::write(
            file(&paths),
            r#"{"worktrees":[{"path":"/w/1","open":[{}]}]}"#,
        )
        .unwrap();
        let config = loaded(&paths);
        assert_eq!((config.version, config.sidebar_width), (1, 280.0));
        assert_eq!((config.wrap, config.font_size), (false, 13.0));
        assert_eq!(config.worktrees[0].open, [OpenFile::default()]);
    }

    #[test]
    fn a_corrupt_file_is_moved_aside() {
        let (_dir, paths) = paths();
        fs::create_dir_all(paths.base()).unwrap();
        for text in ["{ nope", r#"{"version":1,"worktrees":5}"#] {
            fs::write(file(&paths), text).unwrap();
            let Loaded::Recovered { backup } = load(&paths).unwrap() else {
                panic!("not recovered");
            };
            // A second one in the same second must not replace the first.
            assert_eq!(fs::read_to_string(&backup).unwrap(), text);
            let name = backup.file_name().unwrap().to_string_lossy().into_owned();
            assert!(name.starts_with("code.json.corrupt-"), "{name}");
            assert!(!file(&paths).exists());
        }
        assert_eq!(fs::read_dir(paths.base()).unwrap().count(), 2);
    }

    #[test]
    fn a_newer_file_is_left_alone() {
        let (_dir, paths) = paths();
        fs::create_dir_all(paths.base()).unwrap();
        let text = r#"{"version":2,"worktrees":"another shape"}"#;
        fs::write(file(&paths), text).unwrap();
        assert!(matches!(load(&paths).unwrap(), Loaded::Newer { found: 2 }));
        assert_eq!(fs::read_to_string(file(&paths)).unwrap(), text);
        let newer = CodeConfig {
            version: 2,
            ..Default::default()
        };
        assert!(save(&paths, &newer).is_err());
        assert_eq!(fs::read_to_string(file(&paths)).unwrap(), text);
    }

    #[test]
    fn the_51st_worktree_is_dropped() {
        let (_dir, paths) = paths();
        let config = CodeConfig {
            worktrees: (0..51).map(memory).collect(),
            ..Default::default()
        };
        save(&paths, &config).unwrap();
        let saved = loaded(&paths).worktrees;
        assert_eq!(saved, config.worktrees[..50]);
    }
}
