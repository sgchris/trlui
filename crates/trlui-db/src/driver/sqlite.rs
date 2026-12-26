use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::pin::pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use futures_util::TryStreamExt;
use sqlx::sqlite::{SqliteConnectOptions, SqliteRow};
use sqlx::{
    AssertSqlSafe, Column as _, ConnectOptions, Connection, Either, Executor, Row,
    SqliteConnection, Statement, TypeInfo, ValueRef,
};

use crate::Dialect;
use crate::collect::{Flow, RowCollector};
use crate::export::RowSink;
use crate::model::{
    Cell, Column, DbError, ErrorKind, ForeignKey, Outcome, ResultSet, RunReport, Schema,
    ServerInfo, SqliteConfig, Table, TableColumn, TableKind, TxState,
};
use crate::sql::classify::{Class, TxCommand, classify};

const MAX_TABLES: usize = 5_000;
const MAX_COLUMNS: usize = 100_000;
/// SQLite steps between checks of the cancel flag.
const PROGRESS_STEPS: i32 = 1_000;

pub(crate) struct SqliteDb {
    conn: SqliteConnection,
    cancel: Arc<AtomicBool>,
    tmp_dir: PathBuf,
    tx: TxState,
}

fn error(e: sqlx::Error) -> DbError {
    match e {
        sqlx::Error::Database(e) => {
            let code = e.code().map(|c| c.into_owned());
            // The low byte of an extended code is the primary code.
            let kind = match code.as_deref().and_then(|c| c.parse::<u32>().ok()) {
                Some(c) if c & 0xff == 9 => ErrorKind::Cancelled,
                Some(c) if c & 0xff == 10 => ErrorKind::ConnectionLost,
                _ => ErrorKind::Query,
            };
            DbError {
                code,
                ..DbError::new(kind, e.message())
            }
        }
        e @ (sqlx::Error::Io(_) | sqlx::Error::WorkerCrashed) => {
            DbError::new(ErrorKind::ConnectionLost, e.to_string())
        }
        e => DbError::new(ErrorKind::Query, e.to_string()),
    }
}

fn connect_error(e: sqlx::Error) -> DbError {
    DbError {
        kind: ErrorKind::Connect,
        ..error(e)
    }
}

fn cancelled() -> DbError {
    DbError::new(ErrorKind::Cancelled, "interrupted")
}

fn raw(sql: &str) -> sqlx::RawSql {
    // The user's own query, run as typed.
    sqlx::raw_sql(AssertSqlSafe(sql.to_string()))
}

async fn version(conn: &mut SqliteConnection) -> Result<String, sqlx::Error> {
    let row = conn.fetch_one(raw("SELECT sqlite_version()")).await?;
    Ok(format!("SQLite {}", row.try_get::<String, _>(0)?))
}

fn value(row: &SqliteRow, i: usize) -> Result<(Cell, Option<String>), sqlx::Error> {
    let raw = row.try_get_raw(i)?;
    if raw.is_null() {
        return Ok((Cell::Null, None));
    }
    let type_name = raw.type_info().name().to_string();
    let cell = match type_name.as_str() {
        "INTEGER" => Cell::Number(row.try_get_unchecked::<i64, _>(i)?.to_string()),
        // `{:?}` keeps `2.0` as `2.0`.
        "REAL" => Cell::Number(format!("{:?}", row.try_get_unchecked::<f64, _>(i)?)),
        "TEXT" => match String::from_utf8(row.try_get_unchecked::<Vec<u8>, _>(i)?) {
            Ok(text) => Cell::Text(text),
            Err(e) => Cell::Binary(e.into_bytes()),
        },
        _ => Cell::Binary(row.try_get_unchecked::<Vec<u8>, _>(i)?),
    };
    Ok((cell, Some(type_name)))
}

impl SqliteDb {
    pub(crate) async fn connect(
        config: &SqliteConfig,
        tmp_dir: PathBuf,
    ) -> Result<(Self, ServerInfo), DbError> {
        let started = Instant::now();
        let create = config.create_if_missing && !config.read_only;
        if !create && !config.path.exists() {
            return Err(DbError::new(
                ErrorKind::Connect,
                format!("The file doesn't exist: {}", config.path.display()),
            ));
        }
        let mut conn = SqliteConnectOptions::new()
            .filename(&config.path)
            .read_only(config.read_only)
            .create_if_missing(create)
            .foreign_keys(config.foreign_keys)
            .busy_timeout(Duration::from_secs(config.busy_timeout_secs.into()))
            .disable_statement_logging()
            .connect()
            .await
            .map_err(connect_error)?;
        let version = version(&mut conn).await.map_err(connect_error)?;
        // Makes a file that isn't a database fail now, not at the first query.
        conn.execute(raw("PRAGMA schema_version"))
            .await
            .map_err(connect_error)?;

        let cancel = Arc::new(AtomicBool::new(false));
        let flag = cancel.clone();
        conn.lock_handle()
            .await
            .map_err(connect_error)?
            .set_progress_handler(PROGRESS_STEPS, move || !flag.load(Ordering::Relaxed));

        let db = Self {
            conn,
            cancel,
            tmp_dir,
            tx: TxState::None,
        };
        let info = ServerInfo {
            version,
            elapsed: started.elapsed(),
        };
        Ok((db, info))
    }

    pub(crate) async fn test(config: &SqliteConfig) -> Result<ServerInfo, DbError> {
        let started = Instant::now();
        if config.create_if_missing && !config.read_only && !config.path.exists() {
            check_writable(&config.path)?;
            let mut memory = SqliteConnectOptions::new()
                .disable_statement_logging()
                .connect()
                .await
                .map_err(connect_error)?;
            let version = version(&mut memory).await.map_err(connect_error)?;
            return Ok(ServerInfo {
                version,
                elapsed: started.elapsed(),
            });
        }
        let existing = SqliteConfig {
            create_if_missing: false,
            ..config.clone()
        };
        let (db, info) = Self::connect(&existing, PathBuf::new()).await?;
        db.close().await;
        Ok(info)
    }

    pub(crate) fn cancel_flag(&self) -> Arc<AtomicBool> {
        self.cancel.clone()
    }

    pub(crate) fn tx_state(&self) -> TxState {
        self.tx
    }

    pub(crate) async fn close(self) {
        if let Err(e) = self.conn.close().await {
            tracing::warn!("closing SQLite failed: {e}");
        }
    }

    /// Forget a cancel meant for an earlier query.
    fn clear_cancel(&self) {
        self.cancel.store(false, Ordering::Relaxed);
    }

    pub(crate) async fn run(&mut self, sql: &str) -> Result<RunReport, DbError> {
        self.clear_cancel();
        let class = classify(sql, Dialect::Sqlite);
        let started = Instant::now();
        match self.outcome(sql, &class).await {
            Ok(outcome) => {
                match class.tx {
                    Some(TxCommand::Begin) => self.tx = TxState::Open,
                    Some(TxCommand::End) => self.tx = TxState::None,
                    None => {}
                }
                Ok(RunReport {
                    outcome,
                    elapsed: started.elapsed(),
                    tx: self.tx,
                    changes_schema: class.changes_schema,
                })
            }
            Err(e) => {
                if self.tx == TxState::Open {
                    self.check_transaction().await;
                }
                Err(e)
            }
        }
    }

    /// Some errors end the transaction. `BEGIN` succeeds only if none is open.
    async fn check_transaction(&mut self) {
        self.clear_cancel();
        if self.conn.execute(raw("BEGIN")).await.is_ok() {
            self.tx = TxState::None;
            if let Err(e) = self.conn.execute(raw("ROLLBACK")).await {
                tracing::warn!("rollback after a transaction check failed: {e}");
            }
        }
    }

    /// Column names and declared types, known even for an empty result.
    async fn columns(&mut self, sql: &str) -> Result<Vec<Column>, DbError> {
        // sqlx never finishes preparing text with a NUL, and Stop can't end it.
        if sql.contains('\0') {
            return Err(DbError::new(
                ErrorKind::Query,
                "The query contains a NUL character",
            ));
        }
        let columns = {
            let statement = (&mut self.conn)
                .prepare(sqlx::SqlSafeStr::into_sql_str(AssertSqlSafe(
                    sql.to_string(),
                )))
                .await
                .map_err(error)?;
            statement
                .columns()
                .iter()
                .map(|c| Column {
                    name: c.name().to_string(),
                    type_name: Some(c.type_info().name().to_string()).filter(|t| t != "NULL"),
                    numeric: false,
                })
                .collect()
        };
        // A cached statement would keep these columns after a schema change.
        self.conn.clear_cached_statements().await.map_err(error)?;
        Ok(columns)
    }

    async fn outcome(&mut self, sql: &str, class: &Class) -> Result<Outcome, DbError> {
        let mut columns = self.columns(sql).await?;
        // Columns whose type the first non-null value has decided.
        let mut seen = vec![false; columns.len()];
        let mut collector = RowCollector::new(class.replayable, self.tmp_dir.clone());
        let mut affected = 0;
        {
            let mut stream = pin!((&mut self.conn).fetch_many(raw(sql)));
            while let Some(step) = stream.try_next().await.map_err(error)? {
                let row = match step {
                    Either::Left(done) => {
                        affected += done.rows_affected();
                        continue;
                    }
                    Either::Right(row) => row,
                };
                let mut cells = Vec::with_capacity(columns.len());
                for (i, (column, seen)) in columns.iter_mut().zip(&mut seen).enumerate() {
                    let (cell, type_name) = value(&row, i).map_err(error)?;
                    if let Some(type_name) = type_name
                        && !*seen
                    {
                        *seen = true;
                        column.numeric = matches!(cell, Cell::Number(_));
                        column.type_name.get_or_insert(type_name);
                    }
                    cells.push(cell);
                }
                if collector.push(cells) == Flow::Stop {
                    break;
                }
            }
        }
        Ok(if !columns.is_empty() {
            let (rows, rest, size_limited) = collector.finish();
            Outcome::Rows(ResultSet {
                columns,
                rows,
                rest,
                size_limited,
                sql: sql.to_string(),
                replayable: class.replayable,
            })
        } else if class.changes_data {
            Outcome::Affected(affected)
        } else {
            Outcome::Done
        })
    }

    pub(crate) async fn export(
        &mut self,
        sql: &str,
        sink: &mut dyn RowSink,
        progress: &AtomicU64,
    ) -> Result<u64, DbError> {
        self.clear_cancel();
        if !classify(sql, Dialect::Sqlite).replayable {
            return Err(DbError::new(
                ErrorKind::Query,
                "This query can't be run again",
            ));
        }
        let io = |e: std::io::Error| DbError::new(ErrorKind::Io, e.to_string());
        let columns = self.columns(sql).await?;
        sink.begin(&columns).map_err(io)?;
        let mut written = 0;
        progress.store(0, Ordering::Relaxed);
        {
            let mut stream = pin!((&mut self.conn).fetch(raw(sql)));
            while let Some(row) = stream.try_next().await.map_err(error)? {
                // Rows already read from SQLite don't reach its progress handler.
                if self.cancel.load(Ordering::Relaxed) {
                    return Err(cancelled());
                }
                let cells = (0..columns.len())
                    .map(|i| value(&row, i).map(|(cell, _)| cell))
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(error)?;
                sink.row(&cells).map_err(io)?;
                written += 1;
                progress.store(written, Ordering::Relaxed);
            }
        }
        sink.end().map_err(io)?;
        Ok(written)
    }

    /// Rows of a catalogue query with text parameters.
    async fn catalogue(&mut self, sql: String, binds: &[&str]) -> Result<Vec<SqliteRow>, DbError> {
        let mut query = sqlx::query(AssertSqlSafe(sql)).persistent(false);
        for bind in binds {
            query = query.bind(bind.to_string());
        }
        query.fetch_all(&mut self.conn).await.map_err(error)
    }

    /// Columns and foreign keys of one table, and its primary key.
    async fn describe(&mut self, table: &mut Table, schema: &str) -> Result<Vec<String>, DbError> {
        let name = table.name.clone();
        let mut primary = Vec::new();
        for row in self
            .catalogue(
                "SELECT name, type, hidden, pk FROM pragma_table_xinfo(?, ?)".into(),
                &[&name, schema],
            )
            .await?
        {
            // Hidden columns of virtual tables.
            if row.try_get::<i64, _>(2).map_err(error)? == 1 {
                continue;
            }
            let column = TableColumn {
                name: row.try_get(0).map_err(error)?,
                type_name: row.try_get(1).map_err(error)?,
            };
            let position: i64 = row.try_get(3).map_err(error)?;
            if position > 0 {
                primary.push((position, column.name.clone()));
            }
            table.columns.push(column);
        }

        let mut last = None;
        for row in self
            .catalogue(
                "SELECT id, \"table\", \"from\", \"to\" FROM pragma_foreign_key_list(?, ?) \
                 ORDER BY id, seq"
                    .into(),
                &[&name, schema],
            )
            .await?
        {
            let id: i64 = row.try_get(0).map_err(error)?;
            if last != Some(id) {
                last = Some(id);
                table.foreign_keys.push(ForeignKey {
                    columns: Vec::new(),
                    ref_schema: Some(schema.to_string()),
                    ref_table: row.try_get(1).map_err(error)?,
                    ref_columns: Vec::new(),
                });
            }
            if let Some(key) = table.foreign_keys.last_mut() {
                key.columns.push(row.try_get(2).map_err(error)?);
                // `NULL` refers to the other table's primary key.
                let to: Option<String> = row.try_get(3).map_err(error)?;
                key.ref_columns.extend(to);
            }
        }

        primary.sort();
        Ok(primary.into_iter().map(|(_, name)| name).collect())
    }

    pub(crate) async fn load_schema(&mut self) -> Result<Schema, DbError> {
        self.clear_cancel();
        let mut schema = Schema::default();
        for row in self
            .catalogue("SELECT name FROM pragma_database_list".into(), &[])
            .await?
        {
            schema.schemas.push(row.try_get(0).map_err(error)?);
        }

        let mut primary_keys = HashMap::new();
        let mut columns = 0;
        for name in schema.schemas.clone() {
            let quoted = name.replace('"', "\"\"");
            let sql = format!(
                "SELECT type, name FROM \"{quoted}\".sqlite_schema \
                 WHERE type IN ('table', 'view') AND name NOT LIKE 'sqlite\\_%' ESCAPE '\\' \
                 ORDER BY name"
            );
            for row in self.catalogue(sql, &[]).await? {
                if schema.tables.len() >= MAX_TABLES || columns >= MAX_COLUMNS {
                    schema.truncated = true;
                    break;
                }
                let kind: String = row.try_get(0).map_err(error)?;
                let mut table = Table {
                    schema: Some(name.clone()),
                    name: row.try_get(1).map_err(error)?,
                    kind: if kind == "view" {
                        TableKind::View
                    } else {
                        TableKind::Table
                    },
                    visible: name == "main" || name == "temp",
                    columns: Vec::new(),
                    foreign_keys: Vec::new(),
                };
                match self.describe(&mut table, &name).await {
                    Ok(primary) => {
                        primary_keys.insert((name.clone(), table.name.to_lowercase()), primary);
                    }
                    // Such as a view of a dropped table: list it without columns.
                    Err(e) if e.kind == ErrorKind::Query => {}
                    Err(e) => return Err(e),
                }
                columns += table.columns.len();
                schema.tables.push(table);
            }
        }

        for table in &mut schema.tables {
            for key in &mut table.foreign_keys {
                if key.ref_columns.is_empty()
                    && let Some(schema) = &key.ref_schema
                    && let Some(primary) =
                        primary_keys.get(&(schema.clone(), key.ref_table.to_lowercase()))
                {
                    key.ref_columns = primary.clone();
                }
            }
        }
        Ok(schema)
    }
}

/// Fails unless a new file could be created next to `path`.
fn check_writable(path: &Path) -> Result<(), DbError> {
    let folder = match path.parent() {
        Some(folder) if !folder.as_os_str().is_empty() => folder,
        _ => Path::new("."),
    };
    let probe = folder.join(format!(".trlui-test-{}", ulid::Ulid::generate()));
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
        .and_then(|_| std::fs::remove_file(&probe))
        .map_err(|e| {
            DbError::new(
                ErrorKind::Connect,
                format!("Can't create a file in {}: {e}", folder.display()),
            )
        })
}
