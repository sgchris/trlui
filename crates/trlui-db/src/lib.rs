//! Headless database client: SQL text handling, storage and drivers. No UI dependencies.

pub mod assist;
pub mod chats;
pub mod collect;
pub mod driver;
pub mod export;
pub mod json;
pub mod model;
pub mod spool;
pub mod sql;
pub mod store;
pub mod tabs;

/// The SQL flavour of a connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dialect {
    Postgres,
    Sqlite,
}
