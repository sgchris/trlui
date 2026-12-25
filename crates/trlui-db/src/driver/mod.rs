//! One `Database` type over every driver, so callers never know which one they
//! talk to. Each value is a single connection.

mod postgres;
mod sqlite;

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use crate::export::RowSink;
use crate::model::{
    ConnectionConfig, DbError, ErrorKind, RunReport, Schema, ServerInfo, Target, TxState,
};
use postgres::{PgCanceller, PostgresDb};
use sqlite::SqliteDb;

enum Inner {
    Sqlite(SqliteDb),
    Postgres(Box<PostgresDb>),
}

fn unavailable() -> DbError {
    DbError::new(ErrorKind::Query, "Not available yet")
}

pub struct Database {
    inner: Inner,
}

impl Database {
    /// `tmp_dir` holds the spool files of large results.
    pub async fn connect(
        config: &ConnectionConfig,
        tmp_dir: PathBuf,
    ) -> Result<(Self, ServerInfo), DbError> {
        match &config.target {
            Target::Sqlite(lite) => {
                let (db, info) = SqliteDb::connect(lite, tmp_dir).await?;
                Ok((
                    Self {
                        inner: Inner::Sqlite(db),
                    },
                    info,
                ))
            }
            Target::Postgres(pg) => {
                let (db, info) = PostgresDb::connect(pg, tmp_dir).await?;
                Ok((
                    Self {
                        inner: Inner::Postgres(Box::new(db)),
                    },
                    info,
                ))
            }
        }
    }

    /// The form's "Test connection": never creates a file.
    pub async fn test(config: &ConnectionConfig) -> Result<ServerInfo, DbError> {
        match &config.target {
            Target::Sqlite(lite) => SqliteDb::test(lite).await,
            Target::Postgres(pg) => {
                let (db, info) = PostgresDb::connect(pg, PathBuf::new()).await?;
                db.close().await;
                Ok(info)
            }
        }
    }

    pub fn canceller(&self) -> Canceller {
        Canceller(match &self.inner {
            Inner::Sqlite(db) => Cancel::Sqlite(db.cancel_flag()),
            Inner::Postgres(db) => Cancel::Postgres(Box::new(db.canceller())),
        })
    }

    /// Whether a transaction is open, also after a failed query.
    pub fn tx_state(&self) -> TxState {
        match &self.inner {
            Inner::Sqlite(db) => db.tx_state(),
            Inner::Postgres(db) => db.tx_state(),
        }
    }

    /// Run one query.
    pub async fn run(&mut self, sql: &str) -> Result<RunReport, DbError> {
        match &mut self.inner {
            Inner::Sqlite(db) => db.run(sql).await,
            Inner::Postgres(db) => db.run(sql).await,
        }
    }

    /// Run a replayable query again and write every row to `sink`. `progress`
    /// counts the rows written.
    pub async fn export(
        &mut self,
        sql: &str,
        sink: &mut dyn RowSink,
        progress: &AtomicU64,
    ) -> Result<u64, DbError> {
        match &mut self.inner {
            Inner::Sqlite(db) => db.export(sql, sink, progress).await,
            Inner::Postgres(db) => db.export(sql, sink, progress).await,
        }
    }

    pub async fn load_schema(&mut self) -> Result<Schema, DbError> {
        match &mut self.inner {
            Inner::Sqlite(db) => db.load_schema().await,
            Inner::Postgres(_) => Err(unavailable()),
        }
    }

    pub async fn close(self) {
        match self.inner {
            Inner::Sqlite(db) => db.close().await,
            Inner::Postgres(db) => db.close().await,
        }
    }
}

/// Stops the running query from another task.
#[derive(Clone)]
pub struct Canceller(Cancel);

#[derive(Clone)]
enum Cancel {
    Sqlite(Arc<AtomicBool>),
    Postgres(Box<PgCanceller>),
}

impl Canceller {
    pub async fn cancel(&self) -> Result<(), DbError> {
        match &self.0 {
            Cancel::Sqlite(flag) => {
                flag.store(true, Ordering::Relaxed);
                Ok(())
            }
            Cancel::Postgres(canceller) => canceller.cancel().await,
        }
    }
}
