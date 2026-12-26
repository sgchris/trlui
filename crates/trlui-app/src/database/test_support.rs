use std::path::PathBuf;

use trlui_core::ids::ConnectionId;
use trlui_db::model::{ConnectionConfig, PostgresConfig, SqliteConfig, Target};

pub fn config(name: &str, target: Target) -> ConnectionConfig {
    ConnectionConfig {
        id: ConnectionId::new(),
        name: name.into(),
        caret: 0,
        scroll_line: 0,
        target,
    }
}

pub fn sqlite(name: &str, path: impl Into<PathBuf>) -> ConnectionConfig {
    config(
        name,
        Target::Sqlite(SqliteConfig {
            path: path.into(),
            create_if_missing: true,
            ..Default::default()
        }),
    )
}

pub fn postgres(name: &str) -> ConnectionConfig {
    config(
        name,
        Target::Postgres(PostgresConfig {
            database: name.into(),
            ..Default::default()
        }),
    )
}
