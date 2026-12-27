use std::path::PathBuf;

use trlui_core::ids::{ConnectionId, TabId};
use trlui_db::model::{ConnectionConfig, PostgresConfig, SqliteConfig, Target};

pub fn config(name: &str, target: Target) -> ConnectionConfig {
    ConnectionConfig {
        id: ConnectionId::new(),
        name: name.into(),
        tabs: Default::default(),
        target,
    }
}

/// The tab a connection opens on.
pub fn tab(config: &ConnectionConfig) -> TabId {
    config.tabs.active().clone()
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
