//! `databases.json` and the query text files (database spec §11).

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use trlui_core::TrluiPaths;
use trlui_core::ids::{ConnectionId, TabId};

use crate::model::{ConnectionConfig, Target};
use crate::tabs::QueryTabs;

pub const DATABASES_VERSION: u32 = 2;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DatabasesFile {
    pub version: u32,
    #[serde(default)]
    pub selected: Option<ConnectionId>,
    #[serde(default)]
    pub ui: DbUi,
    #[serde(default)]
    pub connections: Vec<ConnectionConfig>,
    /// Names and keywords used in queries, the latest first.
    #[serde(default)]
    pub recent: Vec<String>,
}

impl Default for DatabasesFile {
    fn default() -> Self {
        Self {
            version: DATABASES_VERSION,
            selected: None,
            ui: DbUi::default(),
            connections: Vec::new(),
            recent: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DbUi {
    pub editor_fraction: f32,
    pub value_panel_fraction: f32,
    /// Width of the AI chat panel, and whether it is shown.
    pub chat_width: f32,
    pub chat_open: bool,
}

impl Default for DbUi {
    fn default() -> Self {
        Self {
            editor_fraction: 0.4,
            value_panel_fraction: 0.25,
            chat_width: 360.0,
            chat_open: true,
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
    #[error("db_chats.json version {found} is newer than this Trlui supports; update Trlui")]
    UnsupportedChats { found: u32 },
    #[error("couldn't access {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("couldn't serialize databases.json: {0}")]
    Serialize(#[from] serde_json::Error),
}

pub(crate) fn store_io(path: &Path) -> impl FnOnce(io::Error) -> DbStoreError {
    let path = path.to_path_buf();
    move |source| DbStoreError::Io { path, source }
}

#[derive(Deserialize)]
struct VersionPeek {
    version: u32,
}

/// What version 1 kept on each connection, in the file's order.
#[derive(Deserialize)]
struct Version1 {
    #[serde(default)]
    connections: Vec<Version1Position>,
}

#[derive(Deserialize)]
struct Version1Position {
    #[serde(default)]
    caret: usize,
    #[serde(default)]
    scroll_line: usize,
}

/// A missing file is an empty `DatabasesFile`. A version 1 file is upgraded.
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
    match parse(&bytes) {
        Ok((mut file, positions)) => {
            if let Some(positions) = positions {
                upgrade(paths, &mut file, positions)?;
            }
            Ok(DbLoad::Loaded(file))
        }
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

/// The file, and the positions of a version 1 file.
fn parse(bytes: &[u8]) -> serde_json::Result<(DatabasesFile, Option<Version1>)> {
    let file: DatabasesFile = serde_json::from_slice(bytes)?;
    let positions = (file.version == 1)
        .then(|| serde_json::from_slice(bytes))
        .transpose()?;
    Ok((file, positions))
}

/// Give each connection a `Tab 1` holding its query text. The tab's id comes
/// from the connection, so running this again after a crash finds the same files.
fn upgrade(
    paths: &TrluiPaths,
    file: &mut DatabasesFile,
    old: Version1,
) -> Result<(), DbStoreError> {
    for (connection, position) in file.connections.iter_mut().zip(old.connections) {
        let tab = TabId::from_connection(&connection.id);
        let (from, to) = (paths.legacy_query_path(&connection.id), paths.query_path(&tab));
        connection.tabs = QueryTabs::single(tab, position.caret, position.scroll_line);
        // A text already moved wins; both files are then left alone.
        if !to.is_file() && from.try_exists().map_err(store_io(&from))? {
            fs::rename(&from, &to).map_err(store_io(&from))?;
        }
    }
    file.version = DATABASES_VERSION;
    save(paths, file)
}

/// A free name beside `path` for a file that could not be parsed.
pub(crate) fn backup_path(path: &Path) -> PathBuf {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let base = format!(
        "{name}.corrupt-{}",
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
pub fn load_query(paths: &TrluiPaths, id: &TabId) -> io::Result<String> {
    match fs::read_to_string(paths.query_path(id)) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(String::new()),
        other => other,
    }
}

pub fn save_query(paths: &TrluiPaths, id: &TabId, text: &str) -> io::Result<()> {
    write_private(&paths.query_path(id), text.as_bytes())
}

pub fn delete_query(paths: &TrluiPaths, id: &TabId) -> io::Result<()> {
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
    use crate::tabs::QueryTabs;
    use trlui_core::ids::TabId;

    fn paths() -> (tempfile::TempDir, TrluiPaths) {
        let dir = tempfile::tempdir().unwrap();
        let paths = TrluiPaths::from_base(dir.path().join(".trlui"));
        (dir, paths)
    }

    fn connection(target: Target) -> ConnectionConfig {
        ConnectionConfig {
            id: ConnectionId::new(),
            name: "n".into(),
            tabs: QueryTabs::single(TabId::new(), 3, 1),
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
            (2, 0.4, 0.25)
        );
    }

    #[test]
    fn round_trip() {
        let (_dir, paths) = paths();
        let sqlite = connection(Target::Sqlite(SqliteConfig::default()));
        let file = DatabasesFile {
            selected: Some(sqlite.id.clone()),
            connections: vec![postgres(true), sqlite],
            recent: vec!["orders".into(), "select".into()],
            ..Default::default()
        };
        save(&paths, &file).unwrap();
        save(&paths, &file).unwrap();
        assert_eq!(loaded(&paths), file);
    }

    #[test]
    fn corrupt_file_is_moved_aside() {
        let (_dir, paths) = paths();
        let id = TabId::new();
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
        let text = r#"{"version":3,"shape":"unknown"}"#;
        fs::write(paths.databases_path(), text).unwrap();
        assert!(matches!(
            load(&paths),
            Err(DbStoreError::UnsupportedVersion { found: 3 })
        ));
        assert_eq!(fs::read_to_string(paths.databases_path()).unwrap(), text);

        let newer = DatabasesFile {
            version: 3,
            ..Default::default()
        };
        assert!(save(&paths, &newer).is_err());
        assert_eq!(fs::read_to_string(paths.databases_path()).unwrap(), text);
    }

    /// A version 1 file holding SQLite connections with these positions.
    fn version_1(paths: &TrluiPaths, connections: &[(&ConnectionId, usize, usize)]) -> String {
        let entries: Vec<String> = connections
            .iter()
            .map(|(id, caret, line)| {
                format!(
                    r#"{{"id":"{id}","name":"{id}","caret":{caret},"scroll_line":{line},"kind":"sqlite","path":"a.db"}}"#
                )
            })
            .collect();
        let text = format!(r#"{{"version":1,"connections":[{}]}}"#, entries.join(","));
        fs::create_dir_all(paths.queries_dir()).unwrap();
        fs::write(paths.databases_path(), &text).unwrap();
        text
    }

    #[test]
    fn version_1_becomes_tab_1() {
        let (_dir, paths) = paths();
        let (with, without) = (ConnectionId::new(), ConnectionId::new());
        version_1(&paths, &[(&with, 42, 3), (&without, 0, 0)]);
        fs::write(paths.legacy_query_path(&with), "select 1").unwrap();

        let file = loaded(&paths);
        for (connection, id, position) in [
            (&file.connections[0], &with, (42, 3)),
            (&file.connections[1], &without, (0, 0)),
        ] {
            let tabs = connection.tabs.items();
            assert_eq!(tabs.len(), 1);
            assert_eq!(tabs[0].name, "Tab 1");
            assert_eq!(tabs[0].id, TabId::from_connection(id));
            assert_eq!((tabs[0].caret, tabs[0].scroll_line), position);
        }
        let tab = TabId::from_connection(&with);
        assert_eq!(load_query(&paths, &tab).unwrap(), "select 1");
        assert!(!paths.legacy_query_path(&with).exists());
        let written = fs::read_to_string(paths.databases_path()).unwrap();
        let json: serde_json::Value = serde_json::from_str(&written).unwrap();
        assert_eq!(json["version"], 2);
        assert_eq!(loaded(&paths), file);
    }

    #[test]
    fn an_interrupted_upgrade_finishes() {
        let (_dir, paths) = paths();
        let (moved, both) = (ConnectionId::new(), ConnectionId::new());
        version_1(&paths, &[(&moved, 0, 0), (&both, 0, 0)]);
        let tab = |id| TabId::from_connection(id);
        save_query(&paths, &tab(&moved), "moved").unwrap();
        save_query(&paths, &tab(&both), "new").unwrap();
        fs::write(paths.legacy_query_path(&both), "old").unwrap();

        loaded(&paths);
        assert_eq!(load_query(&paths, &tab(&moved)).unwrap(), "moved");
        assert_eq!(load_query(&paths, &tab(&both)).unwrap(), "new");
        assert_eq!(fs::read_to_string(paths.legacy_query_path(&both)).unwrap(), "old");
    }

    #[test]
    fn a_failed_upgrade_changes_nothing() {
        let (_dir, paths) = paths();
        let id = ConnectionId::new();
        let before = version_1(&paths, &[(&id, 1, 0)]);
        fs::write(paths.legacy_query_path(&id), "select 1").unwrap();
        let blocked = paths.query_path(&TabId::from_connection(&id));
        fs::create_dir_all(blocked.join("not-empty")).unwrap();

        assert!(matches!(load(&paths), Err(DbStoreError::Io { .. })));
        assert_eq!(fs::read_to_string(paths.databases_path()).unwrap(), before);
        assert_eq!(
            fs::read_to_string(paths.legacy_query_path(&id)).unwrap(),
            "select 1"
        );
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
        let id = TabId::new();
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
        let id = TabId::new();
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
