//! Connection, result, schema and error types.

use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use trlui_core::ids::ConnectionId;

use crate::Dialect;
use crate::tabs::QueryTabs;
pub use crate::spool::SpoolFile;

/// Stored as plain text in `databases.json`; never shown by `Debug`.
#[derive(Serialize, Deserialize, Clone, PartialEq, Default)]
#[serde(transparent)]
pub struct Password(String);

impl Password {
    pub fn new(s: impl Into<String>) -> Self {
        Self(s.into())
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Password {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Password(***)")
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConnectionConfig {
    pub id: ConnectionId,
    pub name: String,
    #[serde(default)]
    pub tabs: QueryTabs,
    #[serde(flatten)]
    pub target: Target,
}

impl ConnectionConfig {
    pub fn dialect(&self) -> Dialect {
        match self.target {
            Target::Postgres(_) => Dialect::Postgres,
            Target::Sqlite(_) => Dialect::Sqlite,
        }
    }

    /// `host:port/database`, or the file path.
    pub fn short_target(&self) -> String {
        match &self.target {
            Target::Postgres(pg) => format!("{}:{}/{}", pg.host, pg.port, pg.database),
            Target::Sqlite(lite) => lite.path.display().to_string(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Target {
    Postgres(PostgresConfig),
    Sqlite(SqliteConfig),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PostgresConfig {
    pub host: String,
    pub port: u16,
    pub database: String,
    pub username: Option<String>,
    pub password: Option<Password>,
    pub save_password: bool,
    pub ssl_mode: SslMode,
    pub ssl_root_cert: Option<PathBuf>,
    pub ssl_client_cert: Option<PathBuf>,
    pub ssl_client_key: Option<PathBuf>,
    pub connect_timeout_secs: u16,
    pub read_only: bool,
}

impl Default for PostgresConfig {
    fn default() -> Self {
        Self {
            host: "localhost".into(),
            port: 5432,
            database: String::new(),
            username: None,
            password: None,
            save_password: true,
            ssl_mode: SslMode::default(),
            ssl_root_cert: None,
            ssl_client_cert: None,
            ssl_client_key: None,
            connect_timeout_secs: 10,
            read_only: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SslMode {
    Disable,
    #[default]
    Prefer,
    Require,
    VerifyCa,
    VerifyFull,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SqliteConfig {
    pub path: PathBuf,
    pub create_if_missing: bool,
    pub read_only: bool,
    pub foreign_keys: bool,
    pub busy_timeout_secs: u16,
}

impl Default for SqliteConfig {
    fn default() -> Self {
        Self {
            path: PathBuf::new(),
            create_if_missing: false,
            read_only: false,
            foreign_keys: true,
            busy_timeout_secs: 5,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Cell {
    Null,
    Text(String),
    Number(String),
    Bool(bool),
    Json(String),
    Binary(Vec<u8>),
}

impl Cell {
    /// Bytes of the value, for the memory limit.
    pub fn size(&self) -> usize {
        match self {
            Cell::Null => 0,
            Cell::Text(s) | Cell::Number(s) | Cell::Json(s) => s.len(),
            Cell::Bool(_) => 1,
            Cell::Binary(b) => b.len(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Column {
    pub name: String,
    pub type_name: Option<String>,
    pub numeric: bool,
}

/// Rows past the ones kept in memory.
#[derive(Debug, Clone, PartialEq)]
pub enum Rest {
    None,
    More,
    Spooled { total: u64, file: Arc<SpoolFile> },
    Lost { total: u64, reason: String },
}

#[derive(Debug, Clone, PartialEq)]
pub struct ResultSet {
    pub columns: Vec<Column>,
    pub rows: Vec<Vec<Cell>>,
    pub rest: Rest,
    pub size_limited: bool,
    pub sql: String,
    pub replayable: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    Rows(ResultSet),
    Affected(u64),
    Done,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TxState {
    #[default]
    None,
    Open,
    Failed,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RunReport {
    pub outcome: Outcome,
    pub elapsed: Duration,
    pub tx: TxState,
    pub changes_schema: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    Query,
    Auth,
    Connect,
    ConnectionLost,
    Cancelled,
    Io,
}

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[error("{message}")]
pub struct DbError {
    pub kind: ErrorKind,
    pub message: String,
    pub detail: Option<String>,
    pub hint: Option<String>,
    pub code: Option<String>,
    /// Byte offset inside the SQL that was run.
    pub position: Option<usize>,
}

impl DbError {
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            detail: None,
            hint: None,
            code: None,
            position: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Schema {
    pub tables: Vec<Table>,
    pub schemas: Vec<String>,
    pub functions: Vec<String>,
    pub truncated: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TableKind {
    Table,
    View,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Table {
    pub schema: Option<String>,
    pub name: String,
    pub kind: TableKind,
    /// Needs no schema prefix.
    pub visible: bool,
    pub columns: Vec<TableColumn>,
    pub foreign_keys: Vec<ForeignKey>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TableColumn {
    pub name: String,
    pub type_name: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ForeignKey {
    pub columns: Vec<String>,
    pub ref_schema: Option<String>,
    pub ref_table: String,
    pub ref_columns: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ServerInfo {
    pub version: String,
    pub elapsed: Duration,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The sample in database spec §11.
    const SAMPLE: &str = r#"[
      {
        "id": "db_01JG0000000000000000000000", "name": "shop-dev",
        "tabs": { "active": "tab_01JG0000000000000000000000", "items": [
          { "id": "tab_01JG0000000000000000000000", "name": "Tab 1", "caret": 42, "scroll_line": 0 } ] },
        "kind": "postgres",
        "host": "localhost", "port": 5432, "database": "shop", "username": "gregory",
        "password": "s3cret",
        "save_password": true, "ssl_mode": "prefer",
        "ssl_root_cert": null, "ssl_client_cert": null, "ssl_client_key": null,
        "connect_timeout_secs": 10, "read_only": false
      },
      {
        "id": "db_01JH0000000000000000000000", "name": "app.sqlite",
        "tabs": { "active": "tab_01JH0000000000000000000000", "items": [
          { "id": "tab_01JH0000000000000000000000", "name": "Tab 1", "caret": 0, "scroll_line": 0 } ] },
        "kind": "sqlite",
        "path": "/Users/gregory/dev/app/app.sqlite",
        "create_if_missing": false, "read_only": false,
        "foreign_keys": true, "busy_timeout_secs": 5
      }
    ]"#;

    #[test]
    fn spec_sample_round_trips() {
        let configs: Vec<ConnectionConfig> = serde_json::from_str(SAMPLE).unwrap();
        assert_eq!(
            serde_json::to_value(&configs).unwrap(),
            serde_json::from_str::<serde_json::Value>(SAMPLE).unwrap()
        );
        assert_eq!(configs[0].dialect(), Dialect::Postgres);
        assert_eq!(configs[1].dialect(), Dialect::Sqlite);
        assert_eq!(configs[0].short_target(), "localhost:5432/shop");
        assert_eq!(
            configs[1].short_target(),
            "/Users/gregory/dev/app/app.sqlite"
        );
    }

    #[test]
    fn password_is_not_shown_in_debug() {
        let configs: Vec<ConnectionConfig> = serde_json::from_str(SAMPLE).unwrap();
        let shown = format!("{:?}", configs[0]);
        assert!(shown.contains("Password(***)"), "{shown}");
        assert!(!shown.contains("s3cret"));
    }

    #[test]
    fn missing_fields_take_defaults() {
        let config: ConnectionConfig = serde_json::from_str(
            r#"{"id":"db_01JG0000000000000000000000","name":"n","kind":"postgres",
                "host":"h","database":"d"}"#,
        )
        .unwrap();
        let Target::Postgres(pg) = config.target else {
            panic!("not postgres");
        };
        assert_eq!(
            (
                pg.port,
                pg.ssl_mode,
                pg.connect_timeout_secs,
                pg.save_password
            ),
            (5432, SslMode::Prefer, 10, true)
        );
        let tab = &config.tabs.items()[0];
        assert_eq!((tab.name.as_str(), tab.caret, tab.scroll_line), ("Tab 1", 0, 0));
    }

    #[test]
    fn ssl_modes_are_kebab_case() {
        assert_eq!(
            serde_json::to_string(&SslMode::VerifyFull).unwrap(),
            r#""verify-full""#
        );
    }

    #[test]
    fn cell_sizes_and_round_trip() {
        let cells = vec![
            Cell::Null,
            Cell::Text("a\nb".into()),
            Cell::Number("1.0".into()),
            Cell::Bool(true),
            Cell::Json("{}".into()),
            Cell::Binary(vec![0, 255]),
        ];
        assert_eq!(
            cells.iter().map(Cell::size).collect::<Vec<_>>(),
            [0, 3, 3, 1, 2, 2]
        );
        let line = serde_json::to_string(&cells).unwrap();
        assert!(!line.contains('\n'));
        assert_eq!(serde_json::from_str::<Vec<Cell>>(&line).unwrap(), cells);
    }
}
