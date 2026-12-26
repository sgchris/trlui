use std::collections::HashMap;
use std::path::PathBuf;
use std::pin::pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use futures_util::TryStreamExt;
use sqlx::postgres::{PgConnectOptions, PgDatabaseError, PgErrorPosition, PgRow, PgSslMode};
use sqlx::{
    AssertSqlSafe, Column as _, ConnectOptions, Connection, Either, Executor, PgConnection, Row,
    Statement, TypeInfo, ValueRef,
};

use crate::Dialect;
use crate::collect::{Flow, ROW_LIMIT, RowCollector};
use crate::export::RowSink;
use crate::model::{
    Cell, Column, DbError, ErrorKind, ForeignKey, Outcome, PostgresConfig, ResultSet, RunReport,
    Schema, ServerInfo, SslMode, Table, TableColumn, TableKind, TxState,
};
use crate::sql::classify::{Class, classify};
use crate::sql::lexer::{blocks, lex_block};

/// Everything before the user's SQL in the cursor's declaration.
const DECLARE: &str = "DECLARE trlui_cur NO SCROLL CURSOR FOR ";
const EXPORT_BATCH: usize = 1_000;
const MAX_TABLES: usize = 5_000;
const MAX_COLUMNS: usize = 100_000;

/// Leaves PostgreSQL's own schemas out.
macro_rules! user_schemas {
    () => {
        "n.nspname not in ('pg_catalog','information_schema') \
         and n.nspname not like 'pg\\_toast%' and n.nspname not like 'pg\\_temp%'"
    };
}

/// One row per column, and one for a table without any. Partitions are left
/// out; their parent stands for them.
const TABLES: &str = concat!(
    "select n.nspname, c.relname, c.relkind, pg_table_is_visible(c.oid), a.attname, \
     format_type(a.atttypid, a.atttypmod) \
     from pg_class c join pg_namespace n on n.oid = c.relnamespace \
     left join pg_attribute a \
     on a.attrelid = c.oid and a.attnum > 0 and not a.attisdropped \
     where c.relkind in ('r','p','v','m','f') and not c.relispartition and ",
    user_schemas!(),
    " order by n.nspname, c.relname, a.attnum limit 100001"
);

/// Columns in key order.
const FOREIGN_KEYS: &str = concat!(
    "select n.nspname, c.relname, rn.nspname, rc.relname, \
     (select json_agg(a.attname order by k.ord) \
      from unnest(f.conkey) with ordinality k(num, ord) \
      join pg_attribute a on a.attrelid = f.conrelid and a.attnum = k.num), \
     (select json_agg(a.attname order by k.ord) \
      from unnest(f.confkey) with ordinality k(num, ord) \
      join pg_attribute a on a.attrelid = f.confrelid and a.attnum = k.num) \
     from pg_constraint f join pg_class c on c.oid = f.conrelid \
     join pg_namespace n on n.oid = c.relnamespace \
     join pg_class rc on rc.oid = f.confrelid \
     join pg_namespace rn on rn.oid = rc.relnamespace \
     where f.contype = 'f' and ",
    user_schemas!()
);

/// The user's functions; the built-in ones come from `sql::keywords`.
const FUNCTIONS: &str = concat!(
    "select distinct p.proname from pg_proc p join pg_namespace n on n.oid = p.pronamespace \
     where p.prokind in ('f','a','w') and ",
    user_schemas!(),
    " order by 1 limit 5000"
);

const SCHEMAS: &str = concat!(
    "select n.nspname from pg_namespace n where ",
    user_schemas!(),
    " order by 1"
);

pub(super) struct PostgresDb {
    conn: PgConnection,
    canceller: PgCanceller,
    /// Runs so far; the latest one's number.
    runs: u64,
    tx: TxState,
    tmp_dir: PathBuf,
}

/// What a running query shares with those who stop it.
#[derive(Default)]
struct RunState {
    /// The number of the run in progress, 0 when idle.
    current: AtomicU64,
    /// The last run that was asked to stop.
    stop: AtomicU64,
    /// Held while the signal is sent, so that a run can wait for it.
    sending: smol::lock::Mutex<()>,
    signalled: AtomicBool,
}

/// Stops the query from a second connection with the same settings.
#[derive(Clone)]
pub(super) struct PgCanceller {
    options: PgConnectOptions,
    config: PostgresConfig,
    pid: i32,
    state: Arc<RunState>,
}

impl PgCanceller {
    pub(super) async fn cancel(&self) -> Result<(), DbError> {
        let run = self.state.current.load(Ordering::SeqCst);
        if run == 0 {
            return Ok(());
        }
        // Between two statements the server has nothing to stop.
        self.state.stop.store(run, Ordering::SeqCst);
        let (mut conn, ..) = open(&self.options, &self.config).await?;
        let sent = {
            let _sending = self.state.sending.lock().await;
            if self.state.current.load(Ordering::SeqCst) == run {
                self.state.signalled.store(true, Ordering::SeqCst);
                let signal = format!("select pg_cancel_backend({})", self.pid);
                conn.execute(raw(signal)).await.map(drop).map_err(error)
            } else {
                Ok(())
            }
        };
        if let Err(e) = conn.close().await {
            tracing::warn!("closing the cancel connection failed: {e}");
        }
        sent
    }
}

/// Every setting is given here, so `PGUSER`, `PGPASSWORD` and `~/.pgpass` have
/// no effect.
pub(super) fn connect_options(c: &PostgresConfig, os_user: &str) -> PgConnectOptions {
    let username = c.username.as_deref().filter(|name| !name.is_empty());
    let ssl_mode = match c.ssl_mode {
        SslMode::Disable => PgSslMode::Disable,
        SslMode::Prefer => PgSslMode::Prefer,
        // `sqlx` accepts any certificate for `Require`, CA file or not.
        SslMode::Require if c.ssl_root_cert.is_some() => PgSslMode::VerifyCa,
        SslMode::Require => PgSslMode::Require,
        SslMode::VerifyCa => PgSslMode::VerifyCa,
        SslMode::VerifyFull => PgSslMode::VerifyFull,
    };
    let mut options = PgConnectOptions::new_without_pgpass()
        .host(&c.host)
        .port(c.port)
        .database(&c.database)
        .username(username.unwrap_or(os_user))
        .password(c.password.as_ref().map_or("", |p| p.expose()))
        .ssl_mode(ssl_mode)
        .application_name("Trlui")
        .disable_statement_logging();
    for (kind, path) in certificates(c) {
        options = match kind {
            "CA certificate" => options.ssl_root_cert(path),
            "client certificate" => options.ssl_client_cert(path),
            _ => options.ssl_client_key(path),
        };
    }
    if c.read_only {
        options = options.options([("default_transaction_read_only", "on")]);
    }
    options
}

/// A variable that `sqlx` reads and `connect_options` can't override, so it
/// would change where or how this connection is made.
fn inherited_variable(
    c: &PostgresConfig,
    var: impl Fn(&str) -> Option<String>,
) -> Option<&'static str> {
    let verifies = matches!(c.ssl_mode, SslMode::VerifyCa | SslMode::VerifyFull);
    let encrypts = c.ssl_mode != SslMode::Disable;
    [
        // Another address for the host, which gets the username and password.
        ("PGHOSTADDR", true),
        // Settings of the server session.
        ("PGOPTIONS", true),
        // The connection's own files replace these.
        ("PGSSLROOTCERT", verifies && c.ssl_root_cert.is_none()),
        ("PGSSLCERT", encrypts && c.ssl_client_cert.is_none()),
        ("PGSSLKEY", encrypts && c.ssl_client_key.is_none()),
    ]
    .into_iter()
    .find(|(name, applies)| *applies && var(name).is_some_and(|value| !value.is_empty()))
    .map(|(name, _)| name)
}

/// The files that the SSL mode uses.
fn certificates(c: &PostgresConfig) -> impl Iterator<Item = (&'static str, &PathBuf)> {
    let root = !matches!(c.ssl_mode, SslMode::Disable | SslMode::Prefer);
    let client = c.ssl_mode != SslMode::Disable;
    [
        ("CA certificate", &c.ssl_root_cert, root),
        ("client certificate", &c.ssl_client_cert, client),
        ("client key", &c.ssl_client_key, client),
    ]
    .into_iter()
    .filter_map(|(kind, path, used)| Some((kind, path.as_ref().filter(|_| used)?)))
}

pub(super) fn to_cell(text: Option<&str>, type_name: &str) -> Cell {
    let Some(text) = text else {
        return Cell::Null;
    };
    match type_name {
        t if is_number(t) => Cell::Number(text.to_string()),
        "BOOL" => Cell::Bool(text == "t"),
        "JSON" | "JSONB" => Cell::Json(text.to_string()),
        "BYTEA" => match text.strip_prefix("\\x").and_then(from_hex) {
            Some(bytes) => Cell::Binary(bytes),
            None => Cell::Text(text.to_string()),
        },
        _ => Cell::Text(text.to_string()),
    }
}

fn is_number(type_name: &str) -> bool {
    matches!(
        type_name,
        "INT2" | "INT4" | "INT8" | "OID" | "FLOAT4" | "FLOAT8" | "NUMERIC"
    )
}

fn from_hex(hex: &str) -> Option<Vec<u8>> {
    let digit = |b: u8| char::from(b).to_digit(16);
    let pairs = hex.as_bytes().chunks(2);
    pairs
        .map(|pair| match pair {
            [high, low] => u8::try_from(digit(*high)? * 16 + digit(*low)?).ok(),
            _ => None,
        })
        .collect()
}

/// The byte offset in `sql` of PostgreSQL's position, which counts characters
/// from 1, in a statement that had `offset` characters before `sql`.
fn byte_position(sql: &str, position: usize, offset: usize) -> Option<usize> {
    let index = position.checked_sub(1 + offset)?;
    sql.char_indices()
        .map(|(at, _)| at)
        .chain([sql.len()])
        .nth(index)
}

/// `sql` is the user's text in the statement that failed, after `offset` other
/// characters; empty when the statement wasn't made from it.
pub(super) fn map_error(e: sqlx::Error, sql: &str, offset: usize) -> DbError {
    match e {
        sqlx::Error::Database(e) => {
            let Some(pg) = e.try_downcast_ref::<PgDatabaseError>() else {
                return DbError::new(ErrorKind::Query, e.message());
            };
            let code = pg.code();
            let kind = match code {
                "28P01" | "28000" => ErrorKind::Auth,
                "57014" => ErrorKind::Cancelled,
                "57P01" => ErrorKind::ConnectionLost,
                c if c.starts_with("08") => ErrorKind::ConnectionLost,
                _ => ErrorKind::Query,
            };
            let position = match pg.position() {
                Some(PgErrorPosition::Original(at)) if !sql.is_empty() => {
                    byte_position(sql, at, offset)
                }
                _ => None,
            };
            DbError {
                code: Some(code.to_string()),
                detail: pg.detail().map(str::to_string),
                hint: pg.hint().map(str::to_string),
                position,
                ..DbError::new(kind, pg.message())
            }
        }
        e @ (sqlx::Error::Io(_) | sqlx::Error::Protocol(_)) => {
            DbError::new(ErrorKind::ConnectionLost, e.to_string())
        }
        e => DbError::new(ErrorKind::Query, e.to_string()),
    }
}

/// An error of a statement that holds none of the user's text.
fn error(e: sqlx::Error) -> DbError {
    map_error(e, "", 0)
}

fn raw(sql: String) -> sqlx::RawSql {
    // The user's own query, run as typed, or one of Trlui's.
    sqlx::raw_sql(AssertSqlSafe(sql))
}

/// The value's text and the column made of it.
fn value(row: &PgRow, i: usize) -> Result<(Cell, String), sqlx::Error> {
    let value = row.try_get_raw(i)?;
    let type_name = value.type_info().name().to_string();
    if value.is_null() {
        return Ok((Cell::Null, type_name));
    }
    let cell = match value.as_str() {
        Ok(text) => to_cell(Some(text), &type_name),
        // A database without an encoding can hold bytes that aren't text.
        Err(_) => Cell::Binary(value.as_bytes().map_err(sqlx::Error::Decode)?.to_vec()),
    };
    Ok((cell, type_name))
}

fn cells(row: &PgRow) -> Result<Vec<Cell>, DbError> {
    (0..row.len())
        .map(|i| value(row, i).map(|(cell, _)| cell))
        .collect::<Result<_, _>>()
        .map_err(error)
}

fn optional(row: &PgRow, i: usize) -> Result<Option<String>, DbError> {
    row.try_get_unchecked(i).map_err(error)
}

fn string(row: &PgRow, i: usize) -> Result<String, DbError> {
    row.try_get_unchecked(i).map_err(error)
}

/// Fill `tables` from the rows of `TABLES`. Returns whether some didn't fit.
fn add_tables(tables: &mut Vec<Table>, rows: &[PgRow]) -> Result<bool, DbError> {
    let mut columns = 0;
    for row in rows {
        let (schema, name) = (string(row, 0)?, string(row, 1)?);
        let new = tables
            .last()
            .is_none_or(|t| t.name != name || t.schema.as_deref() != Some(&schema));
        if new {
            if tables.len() == MAX_TABLES {
                return Ok(true);
            }
            tables.push(Table {
                schema: Some(schema),
                name,
                kind: if matches!(string(row, 2)?.as_str(), "v" | "m") {
                    TableKind::View
                } else {
                    TableKind::Table
                },
                visible: string(row, 3)? == "t",
                columns: Vec::new(),
                foreign_keys: Vec::new(),
            });
        }
        let (Some(table), Some(column)) = (tables.last_mut(), optional(row, 4)?) else {
            continue;
        };
        if columns == MAX_COLUMNS {
            return Ok(true);
        }
        columns += 1;
        table.columns.push(TableColumn {
            name: column,
            type_name: string(row, 5)?,
        });
    }
    Ok(false)
}

fn column(name: &str, type_name: &str) -> Column {
    Column {
        name: name.to_string(),
        // `raw_sql` rows don't name custom types.
        type_name: Some(type_name.to_string()).filter(|t| t != "?"),
        numeric: is_number(type_name),
    }
}

/// `COPY` through the client needs a protocol that isn't spoken here: it would
/// leave the connection waiting for data.
fn copies_through_client(sql: &str) -> bool {
    let mut tokens = blocks(sql)
        .into_iter()
        .flat_map(|block| lex_block(sql, block, Dialect::Postgres))
        .filter(|t| t.kind == crate::sql::lexer::TokenKind::Word);
    tokens.next().is_some_and(|t| t.is_word(sql, "COPY"))
        && tokens.any(|t| t.is_word(sql, "STDIN") || t.is_word(sql, "STDOUT"))
}

fn check(sql: &str) -> Result<(), DbError> {
    let refused = if sql.contains('\0') {
        "The query contains a NUL character"
    } else if copies_through_client(sql) {
        "COPY with STDIN or STDOUT isn't supported"
    } else {
        return Ok(());
    };
    Err(DbError::new(ErrorKind::Query, refused))
}

/// Anything but a rejected login means there is no connection.
fn connect_error(e: sqlx::Error, c: &PostgresConfig) -> DbError {
    let to = format!("{}:{}", c.host, c.port);
    match e {
        sqlx::Error::Io(e) => {
            DbError::new(ErrorKind::Connect, format!("Can't connect to {to}: {e}"))
        }
        sqlx::Error::Tls(e) => DbError::new(
            ErrorKind::Connect,
            format!("Can't connect to {to} securely: {e}"),
        ),
        e => {
            let mut error = error(e);
            if error.kind != ErrorKind::Auth {
                error.kind = ErrorKind::Connect;
            }
            error
        }
    }
}

fn os_user() -> String {
    std::env::var(if cfg!(windows) { "USERNAME" } else { "USER" }).unwrap_or_default()
}

/// The backend's process ID and the server's version.
async fn hello(conn: &mut PgConnection) -> Result<(i32, String), sqlx::Error> {
    let row = conn
        .fetch_one(sqlx::raw_sql(
            "select pg_backend_pid(), current_setting('server_version')",
        ))
        .await?;
    // Such as "17.2 (Debian 17.2-1)".
    let version: String = row.try_get_unchecked(1)?;
    let version = version.split(' ').next().unwrap_or_default();
    Ok((
        row.try_get_unchecked::<String, _>(0)?
            .parse()
            .map_err(|e| sqlx::Error::Protocol(format!("backend PID: {e}")))?,
        format!("PostgreSQL {version}"),
    ))
}

/// `sqlx` has no connect timeout.
async fn open(
    options: &PgConnectOptions,
    c: &PostgresConfig,
) -> Result<(PgConnection, i32, String), DbError> {
    let attempt = async {
        let mut conn = options.connect().await?;
        let (pid, version) = hello(&mut conn).await?;
        Ok((conn, pid, version))
    };
    let timeout = async {
        smol::Timer::after(Duration::from_secs(c.connect_timeout_secs.into())).await;
        Err(DbError::new(
            ErrorKind::Connect,
            format!(
                "No answer from {}:{} after {} s",
                c.host, c.port, c.connect_timeout_secs
            ),
        ))
    };
    smol::future::or(
        async { attempt.await.map_err(|e| connect_error(e, c)) },
        timeout,
    )
    .await
}

impl PostgresDb {
    pub(super) async fn connect(
        c: &PostgresConfig,
        tmp_dir: PathBuf,
    ) -> Result<(Self, ServerInfo), DbError> {
        let started = Instant::now();
        if let Some(name) = inherited_variable(c, |name| std::env::var(name).ok()) {
            return Err(DbError::new(
                ErrorKind::Connect,
                format!(
                    "{name} is set in the environment and would change this connection. \
                     Unset it and restart Trlui"
                ),
            ));
        }
        if let Some((kind, path)) = certificates(c).find(|(_, path)| !path.exists()) {
            return Err(DbError::new(
                ErrorKind::Connect,
                format!("The {kind} wasn't found: {}", path.display()),
            ));
        }
        let options = connect_options(c, &os_user());
        let (conn, pid, version) = open(&options, c).await?;
        let db = Self {
            conn,
            canceller: PgCanceller {
                options,
                config: c.clone(),
                pid,
                state: Arc::default(),
            },
            runs: 0,
            tx: TxState::None,
            tmp_dir,
        };
        let info = ServerInfo {
            version,
            elapsed: started.elapsed(),
        };
        Ok((db, info))
    }

    pub(super) fn canceller(&self) -> PgCanceller {
        self.canceller.clone()
    }

    fn start_run(&mut self) {
        self.runs += 1;
        self.canceller
            .state
            .current
            .store(self.runs, Ordering::SeqCst);
    }

    fn check_stop(&self) -> Result<(), DbError> {
        if self.canceller.state.stop.load(Ordering::SeqCst) == self.runs {
            return Err(DbError::new(ErrorKind::Cancelled, "Stopped"));
        }
        Ok(())
    }

    /// Leave nothing of a cancel behind for the next query, and see whether a
    /// transaction is open.
    async fn settle<T>(&mut self, result: &Result<T, DbError>) {
        let state = self.canceller.state.clone();
        state.current.store(0, Ordering::SeqCst);
        drop(state.sending.lock().await);
        let signalled = state.signalled.swap(false, Ordering::SeqCst);
        if matches!(result, Err(e) if e.kind == ErrorKind::ConnectionLost) {
            return;
        }
        // The query may have ended before the signal arrived.
        if signalled
            && let Err(e) = self.execute("select 1").await
            && e.kind != ErrorKind::Cancelled
        {
            tracing::debug!("the check after a cancel failed: {:?}", e.kind);
        }
        self.refresh_tx().await;
    }

    async fn execute(&mut self, sql: &str) -> Result<(), DbError> {
        self.conn
            .execute(raw(sql.to_string()))
            .await
            .map(drop)
            .map_err(error)
    }

    /// Column names and types, known even for an empty result. `None` for a
    /// statement that can't be prepared.
    async fn columns(&mut self, sql: &str) -> Result<Option<Vec<Column>>, DbError> {
        let prepared = (&mut self.conn)
            .prepare(sqlx::SqlSafeStr::into_sql_str(AssertSqlSafe(
                sql.to_string(),
            )))
            .await
            .map(|statement| {
                statement
                    .columns()
                    .iter()
                    .map(|c| column(c.name(), c.type_info().name()))
                    .collect()
            });
        // A cached statement would keep these columns after a schema change.
        self.conn.clear_cached_statements().await.map_err(error)?;
        match prepared {
            Ok(columns) => Ok(Some(columns)),
            Err(e) => {
                let e = map_error(e, sql, 0);
                // In a transaction the failure has aborted it, so running the
                // statement could only hide this error.
                if e.code.as_deref() == Some("0A000") && self.tx == TxState::None {
                    Ok(None)
                } else {
                    Err(e)
                }
            }
        }
    }

    /// Ask the server whether a transaction is open.
    async fn refresh_tx(&mut self) {
        let probe = raw("select now() <> statement_timestamp()".into());
        let open = match self.conn.fetch_one(probe).await {
            Ok(row) => row.try_get_unchecked::<String, _>(0).map(|t| t == "t"),
            Err(e) => Err(e),
        };
        match open {
            Ok(true) => self.tx = TxState::Open,
            Ok(false) => self.tx = TxState::None,
            Err(e) => {
                let e = error(e);
                if e.code.as_deref() == Some("25P02") {
                    self.tx = TxState::Failed;
                } else {
                    tracing::warn!("the transaction check failed: {:?}", e.kind);
                }
            }
        }
    }

    pub(super) async fn run(&mut self, sql: &str) -> Result<RunReport, DbError> {
        check(sql)?;
        let class = classify(sql, Dialect::Postgres);
        let started = Instant::now();
        self.start_run();
        let outcome = self.outcome(sql, &class).await;
        let elapsed = started.elapsed();
        self.settle(&outcome).await;
        Ok(RunReport {
            outcome: outcome?,
            elapsed,
            tx: self.tx,
            changes_schema: class.changes_schema,
        })
    }

    async fn outcome(&mut self, sql: &str, class: &Class) -> Result<Outcome, DbError> {
        let mut columns = self.columns(sql).await?.unwrap_or_default();
        let mut collector = RowCollector::new(class.replayable, self.tmp_dir.clone());
        let mut affected = 0;
        // Only a cursor stops the server early.
        if class.replayable && self.tx != TxState::Failed {
            let own = self.begin_cursor(sql).await?;
            let read = self.fetch_first(&mut collector).await;
            self.end_cursor(own, read).await?;
        } else {
            self.check_stop()?;
            let mut stream = pin!((&mut self.conn).fetch_many(raw(sql.to_string())));
            while let Some(step) = stream.try_next().await.map_err(|e| map_error(e, sql, 0))? {
                let row = match step {
                    Either::Left(done) => {
                        affected += done.rows_affected();
                        continue;
                    }
                    Either::Right(row) => row,
                };
                if columns.len() != row.len() {
                    columns = row
                        .columns()
                        .iter()
                        .map(|c| column(c.name(), c.type_info().name()))
                        .collect();
                }
                if collector.push(cells(&row)?) == Flow::Stop {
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

    /// Declare the cursor, in a transaction of Trlui's own if none is open.
    /// Returns whether it is.
    async fn begin_cursor(&mut self, sql: &str) -> Result<bool, DbError> {
        let own = self.tx == TxState::None;
        if own {
            self.execute("BEGIN").await?;
        }
        if let Err(e) = self.check_stop() {
            self.roll_back(own).await;
            return Err(e);
        }
        let declared = self
            .conn
            .execute(raw(format!("{DECLARE}{sql}")))
            .await
            .map(drop)
            .map_err(|e| map_error(e, sql, DECLARE.len()));
        match declared {
            Ok(()) => Ok(own),
            Err(e) => {
                self.roll_back(own).await;
                Err(e)
            }
        }
    }

    /// Close the cursor, and end Trlui's own transaction. The user's one is
    /// never committed or rolled back.
    async fn end_cursor<T>(&mut self, own: bool, read: Result<T, DbError>) -> Result<T, DbError> {
        match read {
            Ok(value) => {
                self.execute("CLOSE trlui_cur").await?;
                if own {
                    self.execute("COMMIT").await?;
                }
                Ok(value)
            }
            Err(e) => {
                if own {
                    self.roll_back(own).await;
                } else if e.kind != ErrorKind::ConnectionLost {
                    // Fails in an aborted transaction, which drops the cursor anyway.
                    let _ = self.execute("CLOSE trlui_cur").await;
                }
                Err(e)
            }
        }
    }

    async fn roll_back(&mut self, own: bool) {
        if own && let Err(e) = self.execute("ROLLBACK").await {
            tracing::warn!("rollback failed: {:?}", e.kind);
        }
    }

    /// One row more than is shown, which tells that more exist.
    async fn fetch_first(&mut self, collector: &mut RowCollector) -> Result<(), DbError> {
        self.check_stop()?;
        let fetch = format!("FETCH FORWARD {} FROM trlui_cur", ROW_LIMIT + 1);
        let mut stream = pin!((&mut self.conn).fetch(raw(fetch)));
        while let Some(row) = stream.try_next().await.map_err(error)? {
            if collector.push(cells(&row)?) == Flow::Stop {
                break;
            }
        }
        Ok(())
    }

    pub(super) async fn export(
        &mut self,
        sql: &str,
        sink: &mut dyn RowSink,
        progress: &AtomicU64,
    ) -> Result<u64, DbError> {
        check(sql)?;
        if !classify(sql, Dialect::Postgres).replayable {
            return Err(DbError::new(
                ErrorKind::Query,
                "This query can't be run again",
            ));
        }
        progress.store(0, Ordering::Relaxed);
        // A download that is stopped or fails mustn't abort the user's own
        // transaction, which only reading has been asked of.
        let saved = self.tx == TxState::Open;
        if saved {
            self.execute("SAVEPOINT trlui_export").await?;
        }
        self.start_run();
        let written = self.write_all(sql, sink, progress).await;
        self.settle(&written).await;
        let lost = matches!(&written, Err(e) if e.kind == ErrorKind::ConnectionLost);
        if saved && !lost {
            if written.is_err() {
                self.execute("ROLLBACK TO SAVEPOINT trlui_export").await?;
            }
            self.execute("RELEASE SAVEPOINT trlui_export").await?;
            self.refresh_tx().await;
        }
        written
    }

    async fn write_all(
        &mut self,
        sql: &str,
        sink: &mut dyn RowSink,
        progress: &AtomicU64,
    ) -> Result<u64, DbError> {
        let columns = self.columns(sql).await?.unwrap_or_default();
        let own = self.begin_cursor(sql).await?;
        let written = self.fetch_all(&columns, sink, progress).await;
        self.end_cursor(own, written).await
    }

    async fn fetch_all(
        &mut self,
        columns: &[Column],
        sink: &mut dyn RowSink,
        progress: &AtomicU64,
    ) -> Result<u64, DbError> {
        let io = |e: std::io::Error| DbError::new(ErrorKind::Io, e.to_string());
        sink.begin(columns).map_err(io)?;
        let fetch = format!("FETCH FORWARD {EXPORT_BATCH} FROM trlui_cur");
        let mut written = 0;
        loop {
            self.check_stop()?;
            let rows = self
                .conn
                .fetch_all(raw(fetch.clone()))
                .await
                .map_err(error)?;
            for row in &rows {
                sink.row(&cells(row)?).map_err(io)?;
                written += 1;
                progress.store(written, Ordering::Relaxed);
            }
            if rows.len() < EXPORT_BATCH {
                break;
            }
        }
        sink.end().map_err(io)?;
        Ok(written)
    }

    async fn catalogue(&mut self, sql: &'static str) -> Result<Vec<PgRow>, DbError> {
        self.conn.fetch_all(sqlx::raw_sql(sql)).await.map_err(error)
    }

    pub(super) async fn load_schema(&mut self) -> Result<Schema, DbError> {
        if self.tx == TxState::Failed {
            return Err(DbError::new(
                ErrorKind::Query,
                "The transaction failed. Run ROLLBACK to read the schema",
            ));
        }
        let mut schema = Schema::default();
        let rows = self.catalogue(TABLES).await?;
        schema.truncated = add_tables(&mut schema.tables, &rows)?;

        // Where each table is, to give it its keys.
        let places: HashMap<(String, String), usize> = schema
            .tables
            .iter()
            .enumerate()
            .filter_map(|(i, t)| Some(((t.schema.clone()?, t.name.clone()), i)))
            .collect();
        for row in self.catalogue(FOREIGN_KEYS).await? {
            let names = |i| -> Result<Vec<String>, DbError> {
                serde_json::from_str(&string(&row, i)?)
                    .map_err(|e| DbError::new(ErrorKind::Query, e.to_string()))
            };
            let Some(&i) = places.get(&(string(&row, 0)?, string(&row, 1)?)) else {
                continue;
            };
            let key = ForeignKey {
                columns: names(4)?,
                ref_schema: Some(string(&row, 2)?),
                ref_table: string(&row, 3)?,
                ref_columns: names(5)?,
            };
            if let Some(table) = schema.tables.get_mut(i) {
                table.foreign_keys.push(key);
            }
        }

        for row in self.catalogue(FUNCTIONS).await? {
            schema.functions.push(string(&row, 0)?);
        }
        for row in self.catalogue(SCHEMAS).await? {
            schema.schemas.push(string(&row, 0)?);
        }
        Ok(schema)
    }

    pub(super) fn tx_state(&self) -> TxState {
        self.tx
    }

    pub(super) async fn close(self) {
        if let Err(e) = self.conn.close().await {
            tracing::warn!("closing PostgreSQL failed: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use sqlx::postgres::PgSslMode;

    use super::*;
    use crate::model::SslMode;

    #[test]
    fn to_cell_table() {
        use Cell::*;
        let number = |s: &str| Number(s.into());
        for type_name in ["INT2", "INT4", "INT8", "OID", "FLOAT4", "FLOAT8", "NUMERIC"] {
            assert_eq!(to_cell(Some("1"), type_name), number("1"), "{type_name}");
        }
        for (text, type_name, want) in [
            (Some("t"), "BOOL", Bool(true)),
            (Some("f"), "BOOL", Bool(false)),
            (Some("{}"), "JSON", Json("{}".into())),
            (Some("[1]"), "JSONB", Json("[1]".into())),
            (Some(r"\x00fF"), "BYTEA", Binary(vec![0, 255])),
            (Some(r"\x"), "BYTEA", Binary(vec![])),
            // `bytea_output = escape`.
            (Some("abc"), "BYTEA", Text("abc".into())),
            (Some(r"\x0"), "BYTEA", Text(r"\x0".into())),
            (Some("$1.00"), "MONEY", Text("$1.00".into())),
            (Some("{1,2}"), "INT4[]", Text("{1,2}".into())),
            (Some("sad"), "?", Text("sad".into())),
            (Some(""), "TEXT", Text("".into())),
            (None, "INT4", Null),
        ] {
            assert_eq!(to_cell(text, type_name), want, "{text:?} {type_name}");
        }
    }

    #[test]
    fn positions_become_byte_offsets() {
        let sql = "é nope";
        assert_eq!(byte_position(sql, 3, 0), Some(3));
        assert_eq!(byte_position(sql, 13, 10), Some(3));
        // Just past the end, as for a missing word.
        assert_eq!(byte_position(sql, 7, 0), Some(sql.len()));
        assert_eq!(byte_position(sql, 8, 0), None);
        // Inside what was added before the SQL.
        assert_eq!(byte_position(sql, 10, 10), None);
    }

    #[test]
    fn variables_that_would_change_the_connection_are_named() {
        let found = |config: &PostgresConfig, set: &str| {
            inherited_variable(config, |name| (name == set).then(|| "x".to_string()))
        };
        let plain = PostgresConfig::default();
        for name in ["PGHOSTADDR", "PGOPTIONS", "PGSSLCERT", "PGSSLKEY"] {
            assert_eq!(found(&plain, name), Some(name));
        }
        // Set explicitly on every connection, so they have no effect.
        for name in ["PGHOST", "PGPORT", "PGUSER", "PGPASSWORD", "PGSSLMODE"] {
            assert_eq!(found(&plain, name), None, "{name}");
        }
        assert_eq!(inherited_variable(&plain, |_| Some(String::new())), None);

        // Only the verifying modes trust a CA file.
        assert_eq!(found(&plain, "PGSSLROOTCERT"), None);
        let mut verified = PostgresConfig {
            ssl_mode: SslMode::VerifyFull,
            ..plain.clone()
        };
        assert_eq!(found(&verified, "PGSSLROOTCERT"), Some("PGSSLROOTCERT"));
        verified.ssl_root_cert = Some("ca.crt".into());
        assert_eq!(found(&verified, "PGSSLROOTCERT"), None);

        let unencrypted = PostgresConfig {
            ssl_mode: SslMode::Disable,
            ..plain
        };
        assert_eq!(found(&unencrypted, "PGSSLCERT"), None);
    }

    #[test]
    fn os_user_when_username_is_empty() {
        let user = |username: Option<&str>| {
            let config = PostgresConfig {
                username: username.map(str::to_string),
                ..Default::default()
            };
            connect_options(&config, "ada").get_username().to_string()
        };
        assert_eq!(user(None), "ada");
        assert_eq!(user(Some("")), "ada");
        assert_eq!(user(Some("grace")), "grace");
    }

    #[test]
    fn every_ssl_mode_is_mapped() {
        let mode = |ssl_mode, ca: Option<&str>| {
            let config = PostgresConfig {
                ssl_mode,
                ssl_root_cert: ca.map(PathBuf::from),
                ..Default::default()
            };
            format!("{:?}", connect_options(&config, "ada").get_ssl_mode())
        };
        let want = |m: PgSslMode| format!("{m:?}");
        for ca in [None, Some("ca.crt")] {
            assert_eq!(mode(SslMode::Disable, ca), want(PgSslMode::Disable));
            assert_eq!(mode(SslMode::Prefer, ca), want(PgSslMode::Prefer));
            assert_eq!(mode(SslMode::VerifyCa, ca), want(PgSslMode::VerifyCa));
            assert_eq!(mode(SslMode::VerifyFull, ca), want(PgSslMode::VerifyFull));
        }
        assert_eq!(mode(SslMode::Require, None), want(PgSslMode::Require));
        assert_eq!(
            mode(SslMode::Require, Some("ca.crt")),
            want(PgSslMode::VerifyCa)
        );
    }

    #[test]
    fn the_target_is_set_from_the_config() {
        let config = PostgresConfig {
            host: "db.example.com".into(),
            port: 6000,
            database: "shop".into(),
            ..Default::default()
        };
        let options = connect_options(&config, "ada");
        assert_eq!(
            (
                options.get_host(),
                options.get_port(),
                options.get_database()
            ),
            ("db.example.com", 6000, Some("shop"))
        );
        assert_eq!(options.get_application_name(), Some("Trlui"));
        assert_eq!(options.get_options(), None);
        let read_only = PostgresConfig {
            read_only: true,
            ..config
        };
        assert_eq!(
            connect_options(&read_only, "ada").get_options(),
            Some("-c default_transaction_read_only=on")
        );
    }
}
