//! `databases.json` and the query text files (database spec §11).

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use trlui_core::TrluiPaths;
use trlui_core::ids::ConnectionId;

use crate::model::{ConnectionConfig, Target};

pub const DATABASES_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DatabasesFile {
    pub version: u32,
    #[serde(default)]
    pub selected: Option<ConnectionId>,
    #[serde(default)]
    pub ui: DbUi,
    #[serde(default)]
    pub connections: Vec<ConnectionConfig>,
}

impl Default for DatabasesFile {
    fn default() -> Self {
        Self {
            version: DATABASES_VERSION,
            selected: None,
            ui: DbUi::default(),
            connections: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DbUi {
    pub editor_fraction: f32,
    pub value_panel_fraction: f32,
}

impl Default for DbUi {
    fn default() -> Self {
        Self {
            editor_fraction: 0.4,
            value_panel_fraction: 0.25,
        }
    }
}

#[derive(Debug)]
pub enum DbLoad {
    Loaded(DatabasesFile),
    Recovered {
        file: DatabasesFile,
        backup: PathBuf,
    },
}

#[derive(Debug, thiserror::Error)]
pub enum DbStoreError {
    #[error("databases.json version {found} is newer than this Trlui supports; update Trlui")]
    UnsupportedVersion { found: u32 },
    #[error("couldn't access {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("couldn't serialize databases.json: {0}")]
    Serialize(#[from] serde_json::Error),
}

fn store_io(path: &Path) -> impl FnOnce(io::Error) -> DbStoreError {
    let path = path.to_path_buf();
    move |source| DbStoreError::Io { path, source }
}

#[derive(Deserialize)]
struct VersionPeek {
    version: u32,
}

/// A missing file is an empty `DatabasesFile`.
pub fn load(paths: &TrluiPaths) -> Result<DbLoad, DbStoreError> {
    let path = paths.databases_path();
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return Ok(DbLoad::Loaded(DatabasesFile::default()));
        }
        Err(e) => return Err(store_io(&path)(e)),
    };
    // A newer file is never parsed or touched.
    if let Ok(peek) = serde_json::from_slice::<VersionPeek>(&bytes)
        && peek.version > DATABASES_VERSION
    {
        return Err(DbStoreError::UnsupportedVersion {
            found: peek.version,
        });
    }
    match serde_json::from_slice(&bytes) {
        Ok(file) => Ok(DbLoad::Loaded(file)),
        Err(e) => {
            // Only the position: serde's message can quote a value, such as a password.
            tracing::warn!(
                "databases.json is corrupt at line {}, column {}",
                e.line(),
                e.column()
            );
            let backup = backup_path(&path);
            fs::rename(&path, &backup).map_err(store_io(&path))?;
            Ok(DbLoad::Recovered {
                file: DatabasesFile::default(),
                backup,
            })
        }
    }
}

fn backup_path(path: &Path) -> PathBuf {
    let base = format!(
        "databases.json.corrupt-{}",
        chrono::Utc::now().format("%Y%m%dT%H%M%SZ")
    );
    let mut candidate = path.with_file_name(&base);
    let mut n = 1;
    while candidate.exists() {
        candidate = path.with_file_name(format!("{base}-{n}"));
        n += 1;
    }
    candidate
}

/// A password that isn't to be saved is written as `null`.
pub fn save(paths: &TrluiPaths, file: &DatabasesFile) -> Result<(), DbStoreError> {
    if file.version != DATABASES_VERSION {
        return Err(DbStoreError::UnsupportedVersion {
            found: file.version,
        });
    }
    let mut written = file.clone();
    for connection in &mut written.connections {
        if let Target::Postgres(pg) = &mut connection.target
            && !pg.save_password
        {
            pg.password = None;
        }
    }
    let json = serde_json::to_vec_pretty(&written)?;
    let path = paths.databases_path();
    write_private(&path, &json).map_err(store_io(&path))
}

/// A missing file is `""`.
pub fn load_query(paths: &TrluiPaths, id: &ConnectionId) -> io::Result<String> {
    match fs::read_to_string(paths.query_path(id)) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(String::new()),
        other => other,
    }
}

pub fn save_query(paths: &TrluiPaths, id: &ConnectionId, text: &str) -> io::Result<()> {
    write_private(&paths.query_path(id), text.as_bytes())
}

pub fn delete_query(paths: &TrluiPaths, id: &ConnectionId) -> io::Result<()> {
    match fs::remove_file(paths.query_path(id)) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

/// Delete spool files left over from an earlier run.
pub fn clean_tmp(paths: &TrluiPaths) {
    let Ok(entries) = fs::read_dir(paths.db_tmp_dir()) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().is_some_and(|e| e == "rows")
            && let Err(e) = fs::remove_file(&path)
        {
            tracing::warn!("couldn't delete {}: {e}", path.display());
        }
    }
}

/// Options for a new file that, on Unix, only the user can read.
pub(crate) fn private_options() -> OpenOptions {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options
}

/// Atomically replace `path`: write `<path>.tmp`, fsync, rename.
pub(crate) fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(dir)?;
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".tmp");
    let tmp = path.with_file_name(name);
    // A leftover may have other permissions, so it is never reused.
    match fs::remove_file(&tmp) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let mut file = private_options().open(&tmp)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    fs::rename(&tmp, path)?;
    #[cfg(unix)]
    fs::File::open(dir)?.sync_all()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Password, PostgresConfig, SqliteConfig, Target};

    fn paths() -> (tempfile::TempDir, TrluiPaths) {
        let dir = tempfile::tempdir().unwrap();
        let paths = TrluiPaths::from_base(dir.path().join(".trlui"));
        (dir, paths)
    }

    fn connection(target: Target) -> ConnectionConfig {
        ConnectionConfig {
            id: ConnectionId::new(),
            name: "n".into(),
            caret: 3,
            scroll_line: 1,
            target,
        }
    }

    fn postgres(save_password: bool) -> ConnectionConfig {
        connection(Target::Postgres(PostgresConfig {
            database: "shop".into(),
            password: Some(Password::new("s3cret")),
            save_password,
            ..Default::default()
        }))
    }

    fn password(file: &DatabasesFile) -> Option<&str> {
        match &file.connections[0].target {
            Target::Postgres(pg) => pg.password.as_ref().map(Password::expose),
            Target::Sqlite(_) => None,
        }
    }

    fn loaded(paths: &TrluiPaths) -> DatabasesFile {
        match load(paths).unwrap() {
            DbLoad::Loaded(file) => file,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn missing_file_is_empty() {
        let (_dir, paths) = paths();
        let file = loaded(&paths);
        assert_eq!(file, DatabasesFile::default());
        assert_eq!(
            (
                file.version,
                file.ui.editor_fraction,
                file.ui.value_panel_fraction
            ),
            (1, 0.4, 0.25)
        );
    }

    #[test]
    fn round_trip() {
        let (_dir, paths) = paths();
        let sqlite = connection(Target::Sqlite(SqliteConfig::default()));
        let file = DatabasesFile {
            selected: Some(sqlite.id.clone()),
            connections: vec![postgres(true), sqlite],
            ..Default::default()
        };
        save(&paths, &file).unwrap();
        save(&paths, &file).unwrap();
        assert_eq!(loaded(&paths), file);
    }

    #[test]
    fn corrupt_file_is_moved_aside() {
        let (_dir, paths) = paths();
        let id = ConnectionId::new();
        save_query(&paths, &id, "select 1").unwrap();
        fs::write(paths.databases_path(), "{ nope").unwrap();
        let DbLoad::Recovered { file, backup } = load(&paths).unwrap() else {
            panic!("not recovered");
        };
        assert_eq!(file, DatabasesFile::default());
        assert_eq!(fs::read_to_string(&backup).unwrap(), "{ nope");
        assert!(
            backup
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("databases.json.corrupt-")
        );
        assert!(!paths.databases_path().exists());
        assert_eq!(load_query(&paths, &id).unwrap(), "select 1");
    }

    #[test]
    fn newer_version_is_refused_and_untouched() {
        let (_dir, paths) = paths();
        fs::create_dir_all(paths.base()).unwrap();
        let text = r#"{"version":2,"shape":"unknown"}"#;
        fs::write(paths.databases_path(), text).unwrap();
        assert!(matches!(
            load(&paths),
            Err(DbStoreError::UnsupportedVersion { found: 2 })
        ));
        assert_eq!(fs::read_to_string(paths.databases_path()).unwrap(), text);

        let newer = DatabasesFile {
            version: 2,
            ..Default::default()
        };
        assert!(save(&paths, &newer).is_err());
        assert_eq!(fs::read_to_string(paths.databases_path()).unwrap(), text);
    }

    #[test]
    fn unsaved_password_is_not_written() {
        let (_dir, paths) = paths();
        let file = DatabasesFile {
            connections: vec![postgres(false)],
            ..Default::default()
        };
        save(&paths, &file).unwrap();
        let text = fs::read_to_string(paths.databases_path()).unwrap();
        assert!(!text.contains("s3cret"), "{text}");
        assert_eq!(password(&file), Some("s3cret"));
        assert_eq!(password(&loaded(&paths)), None);
    }

    #[test]
    fn query_text_round_trips() {
        let (_dir, paths) = paths();
        let id = ConnectionId::new();
        assert_eq!(load_query(&paths, &id).unwrap(), "");
        let text = "שלום\r\n\n";
        save_query(&paths, &id, text).unwrap();
        assert_eq!(fs::read(paths.query_path(&id)).unwrap(), text.as_bytes());
        assert_eq!(load_query(&paths, &id).unwrap(), text);
        delete_query(&paths, &id).unwrap();
        delete_query(&paths, &id).unwrap();
        assert!(!paths.query_path(&id).exists());
    }

    #[cfg(unix)]
    #[test]
    fn files_are_private() {
        use std::os::unix::fs::PermissionsExt;
        let (_dir, paths) = paths();
        let id = ConnectionId::new();
        save(&paths, &DatabasesFile::default()).unwrap();
        save_query(&paths, &id, "x").unwrap();
        for path in [paths.databases_path(), paths.query_path(&id)] {
            let mode = fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600, "{path:?}");
        }
    }

    #[test]
    fn clean_tmp_removes_only_rows_files() {
        let (_dir, paths) = paths();
        clean_tmp(&paths);
        let tmp = paths.db_tmp_dir();
        fs::create_dir_all(&tmp).unwrap();
        fs::write(tmp.join("a.rows"), "").unwrap();
        fs::write(tmp.join("keep.txt"), "").unwrap();
        clean_tmp(&paths);
        assert!(!tmp.join("a.rows").exists());
        assert!(tmp.join("keep.txt").exists());
    }
}
