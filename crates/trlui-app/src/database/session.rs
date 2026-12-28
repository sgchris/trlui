//! One connection used since launch: it connects, runs one query at a time and
//! keeps the last result.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use gpui::{AppContext as _, Context, EventEmitter, Task};
use trlui_db::driver::{Canceller, Database};
use trlui_db::export::{PartFile, write_result};
use trlui_db::model::{
    ConnectionConfig, DbError, ErrorKind, Outcome, Password, RunReport, Schema, ServerInfo, Target,
    TxState,
};
use trlui_db::sql::classify::classify;
use trlui_db::sql::statements::{AtCaret, at_caret};
use trlui_db::sql::variables::{Filled, SourceMap, fill};

pub use super::export::{ExportFormat, ExportPlan, export_plan, suggested_file_name};
use super::export::{is_open_database, sink};
use super::run::{BETWEEN_TWO, DEFINITION, NO_QUERY, elapsed_text};

const BUSY: &str = "A query is already running.";
const QUITTING: &str = "Trlui is quitting.";
/// Between checks whether a stopped query has ended.
const STOP_CHECK: Duration = Duration::from_millis(100);
/// A query that hasn't ended after this many checks loses its connection.
const STOP_CHECKS: u32 = 50;
/// The cancel is sent again this often, in case it arrived too early.
const CANCEL_EVERY: u32 = 10;

/// How results are shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ResultMode {
    #[default]
    Table,
    Json,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ConnState {
    Disconnected,
    Connecting,
    Connected(ServerInfo),
    Failed(DbError),
}

#[derive(Debug, Clone)]
pub enum Activity {
    Idle,
    Running {
        since: Instant,
        stopping: bool,
    },
    /// Running the query again to save every row.
    Exporting {
        stopping: bool,
    },
}

/// The last query that finished.
#[derive(Debug, Clone)]
pub struct Ran {
    /// Where `sql` began in the editor's text.
    pub source: SourceMap,
    pub sql: String,
    pub result: Result<Arc<RunReport>, DbError>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunRequest {
    Started,
    Confirm {
        sql: String,
        source: SourceMap,
        question: String,
        /// Drops, empties or changes every row.
        destructive: bool,
    },
    Refused(String),
}

struct Query {
    sql: String,
    source: SourceMap,
}

/// A download that ended, well or not.
pub struct Exported {
    pub target: PathBuf,
    /// The rows saved, or why no file was.
    pub result: Result<u64, String>,
}

struct ExportJob {
    sql: String,
    target: PathBuf,
    format: ExportFormat,
}

struct Export {
    target: PathBuf,
    rows: Arc<AtomicU64>,
    cancel: Arc<AtomicBool>,
    /// The query runs again, so the connection is busy meanwhile.
    uses_db: bool,
    task: Option<Task<()>>,
}

const CANCELLED: &str = "Download cancelled.";

pub struct DbSession {
    pub(super) config: ConnectionConfig,
    tmp_dir: PathBuf,
    pub(super) conn: ConnState,
    activity: Activity,
    /// Absent while a background task uses it.
    db: Option<Database>,
    canceller: Option<Canceller>,
    tx: TxState,
    last: Option<Ran>,
    message: Option<String>,
    /// Kept for this connection while the app runs.
    mode: ResultMode,
    schema: Arc<Schema>,
    schema_error: Option<DbError>,
    /// The query to run once the database is free.
    waiting: Option<Query>,
    schema_due: bool,
    /// Quitting: nothing new starts.
    closing: bool,
    /// Results of an older connection are discarded.
    generation: u64,
    /// Counts the queries started.
    runs: u64,
    query: Option<Task<()>>,
    export: Option<Export>,
    /// A download to run once the database is free.
    waiting_export: Option<ExportJob>,
}

impl EventEmitter<Exported> for DbSession {}

/// A query changed the tables; this session reloads them by itself.
pub struct SchemaChanged;

impl EventEmitter<SchemaChanged> for DbSession {}

impl DbSession {
    pub fn new(config: ConnectionConfig, tmp_dir: PathBuf, _cx: &mut Context<Self>) -> Self {
        Self {
            config,
            tmp_dir,
            conn: ConnState::Disconnected,
            activity: Activity::Idle,
            db: None,
            canceller: None,
            tx: TxState::None,
            last: None,
            message: None,
            mode: ResultMode::default(),
            schema: Arc::default(),
            schema_error: None,
            waiting: None,
            schema_due: false,
            closing: false,
            generation: 0,
            runs: 0,
            query: None,
            export: None,
            waiting_export: None,
        }
    }

    pub fn config(&self) -> &ConnectionConfig {
        &self.config
    }

    pub fn conn(&self) -> &ConnState {
        &self.conn
    }

    pub fn activity(&self) -> &Activity {
        &self.activity
    }

    pub fn tx(&self) -> TxState {
        self.tx
    }

    pub fn last(&self) -> Option<&Ran> {
        self.last.as_ref()
    }

    pub fn message(&self) -> Option<&str> {
        self.message.as_deref()
    }

    pub fn mode(&self) -> ResultMode {
        self.mode
    }

    pub fn set_mode(&mut self, mode: ResultMode, cx: &mut Context<Self>) {
        self.mode = mode;
        cx.notify();
    }

    /// For suggestions.
    pub fn schema(&self) -> Arc<Schema> {
        self.schema.clone()
    }

    pub fn schema_error(&self) -> Option<&DbError> {
        self.schema_error.as_ref()
    }

    #[cfg(test)]
    pub fn set_schema(&mut self, schema: Schema, error: Option<DbError>, cx: &mut Context<Self>) {
        self.schema = Arc::new(schema);
        self.schema_error = error;
        cx.notify();
    }

    pub fn connect(&mut self, cx: &mut Context<Self>) {
        if !self.closing && !matches!(self.conn, ConnState::Connecting | ConnState::Connected(_)) {
            self.start_connect(cx);
        }
    }

    pub fn cancel_connect(&mut self, cx: &mut Context<Self>) {
        if self.conn == ConnState::Connecting {
            self.abandon(cx);
        }
    }

    pub fn disconnect(&mut self, cx: &mut Context<Self>) {
        self.message = None;
        self.abandon(cx);
    }

    /// Run the query at the caret, asking first about one that writes.
    pub fn request_run(&mut self, text: &str, caret: usize, cx: &mut Context<Self>) -> RunRequest {
        self.message = None;
        if self.closing {
            return self.refuse(QUITTING, cx);
        }
        if !matches!(self.activity, Activity::Idle) {
            return self.refuse(BUSY, cx);
        }
        let statement = match at_caret(text, caret, self.config.dialect()) {
            AtCaret::Run(statement) => statement,
            AtCaret::BetweenTwo => return self.refuse(BETWEEN_TWO, cx),
            AtCaret::Definition => return self.refuse(DEFINITION, cx),
            AtCaret::Nothing => return self.refuse(NO_QUERY, cx),
        };
        let Filled { sql, source } = match fill(text, &statement, self.config.dialect()) {
            Ok(filled) => filled,
            Err(why) => return self.refuse(why.to_string(), cx),
        };
        let class = classify(&sql, self.config.dialect());
        if class.writes || class.destructive.is_some() {
            cx.notify();
            let destructive = class.destructive.is_some();
            let question = class.destructive.map_or_else(
                || "This query changes the database. Run it?".to_string(),
                |d| d.question(),
            );
            return RunRequest::Confirm {
                sql,
                source,
                question,
                destructive,
            };
        }
        self.run_now(sql, source, cx);
        RunRequest::Started
    }

    /// Run `sql`, connecting first if needed.
    pub fn run_now(
        &mut self,
        sql: String,
        source: impl Into<SourceMap>,
        cx: &mut Context<Self>,
    ) {
        if self.closing || !matches!(self.activity, Activity::Idle) {
            return;
        }
        self.message = None;
        self.activity = Activity::Running {
            since: Instant::now(),
            stopping: false,
        };
        let source = source.into();
        self.waiting = Some(Query { sql, source });
        match self.conn {
            ConnState::Connected(_) => self.advance(cx),
            ConnState::Connecting => {}
            _ => self.start_connect(cx),
        }
        cx.notify();
    }

    /// Stop the running query.
    pub fn stop(&mut self, cx: &mut Context<Self>) {
        let Activity::Running { since, stopping } = &mut self.activity else {
            return;
        };
        if *stopping {
            return;
        }
        let since = *since;
        if self.waiting.take().is_some() {
            // Not sent yet, so there is nothing to cancel.
            self.activity = Activity::Idle;
            self.message = Some(stopped_after(since));
            self.cancel_connect(cx);
            cx.notify();
            return;
        }
        *stopping = true;
        self.cancel_until_done("Disconnected to stop the query", cx);
        cx.notify();
    }

    /// Cancel what runs, again in case it arrived too early, and give the
    /// connection up if that doesn't end it.
    fn cancel_until_done(&mut self, gave_up: &'static str, cx: &mut Context<Self>) {
        let (run, canceller) = (self.runs, self.canceller.clone());
        cx.spawn(async move |this, cx| {
            for check in 0..STOP_CHECKS {
                if check % CANCEL_EVERY == 0
                    && let Some(canceller) = canceller.clone()
                {
                    cx.background_spawn(async move {
                        if let Err(e) = canceller.cancel().await {
                            tracing::warn!("cancelling a query failed: {e}");
                        }
                    })
                    .detach();
                }
                cx.background_executor().timer(STOP_CHECK).await;
                if !matches!(this.update(cx, |s, _| s.is_running(run)), Ok(true)) {
                    return;
                }
            }
            this.update(cx, |s, cx| {
                s.abandon(cx);
                s.message = Some(gave_up.into());
            })
            .ok();
        })
        .detach();
    }

    /// Refuse new work and cancel what runs.
    pub fn shutdown(&mut self, cx: &mut Context<Self>) {
        self.closing = true;
        self.schema_due = false;
        self.stop(cx);
        self.stop_export(cx);
        self.cancel_connect(cx);
    }

    /// Whether no query or download is still ending.
    pub fn is_quiet(&self) -> bool {
        matches!(self.activity, Activity::Idle) && self.export.is_none()
    }

    /// Stop writing at once; the connection is dropped with the session.
    pub fn kill(&mut self, cx: &mut Context<Self>) {
        self.closing = true;
        if let Some(export) = &self.export {
            export.cancel.store(true, Ordering::Relaxed);
        }
        self.abandon(cx);
    }

    pub fn reload_schema(&mut self, cx: &mut Context<Self>) {
        self.schema_due = true;
        self.advance(cx);
    }

    pub fn export_in_flight(&self) -> bool {
        self.export.is_some()
    }

    /// Rows written so far by the download in flight.
    pub fn export_rows(&self) -> Option<u64> {
        self.export
            .as_ref()
            .map(|e| e.rows.load(Ordering::Relaxed))
    }

    /// The last result, if the query succeeded.
    pub fn report(&self) -> Option<Arc<RunReport>> {
        self.last.as_ref().and_then(|ran| ran.result.clone().ok())
    }

    /// Save every row of the last result.
    #[cfg(test)]
    pub fn export(
        &mut self,
        target: PathBuf,
        format: ExportFormat,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let report = self.report().ok_or("There is nothing to save.")?;
        self.export_report(report, target, format, cx)
    }

    /// Save every row of `report` to `target`. An error is why it didn't
    /// start; what happens later is told by [`Exported`].
    pub fn export_report(
        &mut self,
        report: Arc<RunReport>,
        target: PathBuf,
        format: ExportFormat,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if self.closing {
            return Err(QUITTING.into());
        }
        if self.export.is_some() {
            return Err("A download is already running.".into());
        }
        if is_open_database(&self.config.target, &target) {
            return Err("That file is the open database. Choose another name.".into());
        }
        let Outcome::Rows(set) = &report.outcome else {
            return Err("There is nothing to save.".into());
        };
        let rows = Arc::new(AtomicU64::new(0));
        let cancel = Arc::new(AtomicBool::new(false));
        let plan = export_plan(set);
        let mut export = Export {
            target: target.clone(),
            rows: rows.clone(),
            cancel: cancel.clone(),
            uses_db: plan == ExportPlan::RunAgain,
            task: None,
        };
        match plan {
            ExportPlan::Unavailable(reason) => return Err(reason),
            ExportPlan::RunAgain => {
                if !matches!(self.activity, Activity::Idle) {
                    return Err(BUSY.into());
                }
                self.message = None;
                self.activity = Activity::Exporting { stopping: false };
                self.waiting_export = Some(ExportJob {
                    // What produced the result, not what the editor holds now.
                    sql: set.sql.clone(),
                    target,
                    format,
                });
                self.export = Some(export);
                match self.conn {
                    ConnState::Connected(_) => self.advance(cx),
                    ConnState::Connecting => {}
                    _ => self.start_connect(cx),
                }
            }
            ExportPlan::FromMemory => {
                // The report keeps the spool file while it is read.
                let save = cx.background_spawn(async move {
                    let Outcome::Rows(set) = &report.outcome else {
                        return Err(String::new());
                    };
                    let mut part = PartFile::create(&target).map_err(|e| e.to_string())?;
                    let written = write_result(set, &mut sink(format, &mut part, &rows, &cancel))
                        .map_err(|e| e.to_string())?;
                    part.commit().map_err(|e| e.to_string())?;
                    Ok(written)
                });
                export.task = Some(cx.spawn(async move |this, cx| {
                    let result = save.await;
                    this.update(cx, |s, cx| s.finish_export(result, cx)).ok();
                }));
                self.export = Some(export);
            }
        }
        cx.notify();
        Ok(())
    }

    pub fn stop_export(&mut self, cx: &mut Context<Self>) {
        let Some(export) = &self.export else {
            return;
        };
        export.cancel.store(true, Ordering::Relaxed);
        if self.waiting_export.take().is_some() {
            // Not sent yet.
            self.activity = Activity::Idle;
            self.finish_export(Err(CANCELLED.into()), cx);
            self.cancel_connect(cx);
        } else if let Activity::Exporting { stopping, .. } = &mut self.activity
            && !*stopping
        {
            *stopping = true;
            self.cancel_until_done("Disconnected to stop the download", cx);
        }
        cx.notify();
    }

    /// End the download at once: its connection is going away.
    pub fn abort_export(&mut self, cx: &mut Context<Self>) {
        if let Some(export) = &self.export {
            export.cancel.store(true, Ordering::Relaxed);
            self.waiting_export = None;
            self.finish_export(Err(CANCELLED.into()), cx);
        }
    }

    fn finish_export(&mut self, result: Result<u64, String>, cx: &mut Context<Self>) {
        let Some(export) = self.export.take() else {
            return;
        };
        let cancelled = export.cancel.load(Ordering::Relaxed);
        let result = result.map_err(|e| if cancelled { CANCELLED.into() } else { e });
        cx.emit(Exported {
            target: export.target,
            result,
        });
        cx.notify();
    }

    fn start_export(&mut self, job: ExportJob, cx: &mut Context<Self>) {
        let Some(export) = &self.export else {
            return;
        };
        let (rows, cancel) = (export.rows.clone(), export.cancel.clone());
        let Some(mut db) = self.db.take() else {
            return;
        };
        self.runs += 1;
        let generation = self.generation;
        let save = cx.background_spawn(async move {
            let result = save_again(&mut db, &job, &rows, &cancel).await;
            (db, result)
        });
        let task = cx.spawn(async move |this, cx| {
            let (db, result) = save.await;
            this.update(cx, |s, cx| {
                if s.generation != generation {
                    return;
                }
                s.activity = Activity::Idle;
                s.tx = db.tx_state();
                s.db = Some(db);
                let lost = matches!(&result, Err(e) if e.kind == ErrorKind::ConnectionLost);
                s.finish_export(result.map_err(|e| e.message), cx);
                if lost {
                    s.abandon(cx);
                } else {
                    s.advance(cx);
                }
            })
            .ok();
        });
        if let Some(export) = &mut self.export {
            export.task = Some(task);
        }
    }

    /// Another login for the next connect.
    pub fn use_login(&mut self, username: Option<String>, password: Option<Password>) {
        if let Target::Postgres(pg) = &mut self.config.target {
            pg.username = username;
            pg.password = password;
        }
    }

    /// Whether a query or download runs, or a transaction is open.
    pub fn is_busy(&self) -> bool {
        !matches!(self.activity, Activity::Idle)
            || self.tx != TxState::None
            || self.export.is_some()
    }

    /// Use another login, then connect.
    pub fn set_login(
        &mut self,
        username: Option<String>,
        password: Option<Password>,
        cx: &mut Context<Self>,
    ) {
        self.use_login(username, password);
        self.abandon(cx);
        self.start_connect(cx);
    }

    fn refuse(&mut self, why: impl Into<String>, cx: &mut Context<Self>) -> RunRequest {
        let why = why.into();
        self.message = Some(why.clone().into());
        cx.notify();
        RunRequest::Refused(why)
    }

    fn is_running(&self, run: u64) -> bool {
        self.runs == run && !matches!(self.activity, Activity::Idle)
    }

    /// Drop the connection and whatever it was doing.
    fn abandon(&mut self, cx: &mut Context<Self>) {
        self.cancel_running();
        self.generation += 1;
        self.query = None;
        self.waiting_export = None;
        // Saving what is in memory goes on; a query run again can't.
        if self.export.as_ref().is_some_and(|e| e.uses_db) {
            self.finish_export(Err("The connection was closed.".into()), cx);
        }
        self.db = None;
        self.canceller = None;
        self.waiting = None;
        self.schema_due = false;
        self.tx = TxState::None;
        self.conn = ConnState::Disconnected;
        self.activity = Activity::Idle;
        cx.notify();
    }

    /// A dropped task alone doesn't stop the database's own thread.
    fn cancel_running(&mut self) {
        if !matches!(self.activity, Activity::Idle)
            && self.db.is_none()
            && let Some(canceller) = self.canceller.clone()
        {
            smol::spawn(async move {
                let _ = canceller.cancel().await;
            })
            .detach();
        }
    }

    fn start_connect(&mut self, cx: &mut Context<Self>) {
        self.generation += 1;
        let generation = self.generation;
        self.db = None;
        self.canceller = None;
        self.conn = ConnState::Connecting;
        let (config, tmp) = (self.config.clone(), self.tmp_dir.clone());
        let connect = cx.background_spawn(async move { Database::connect(&config, tmp).await });
        cx.spawn(async move |this, cx| {
            let connected = connect.await;
            this.update(cx, |s, cx| {
                if s.generation != generation {
                    return;
                }
                match connected {
                    Ok((db, info)) => {
                        s.canceller = Some(db.canceller());
                        s.db = Some(db);
                        s.conn = ConnState::Connected(info);
                        s.schema_due = true;
                        s.advance(cx);
                    }
                    Err(e) => {
                        let why = e.message.clone();
                        s.conn = ConnState::Failed(e);
                        s.waiting = None;
                        s.activity = Activity::Idle;
                        if s.waiting_export.take().is_some() {
                            s.finish_export(Err(why), cx);
                        }
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Give a free database its next job. A query goes before the schema.
    fn advance(&mut self, cx: &mut Context<Self>) {
        if self.db.is_none() {
            return;
        }
        if let Some(query) = self.waiting.take() {
            self.start_query(query, cx);
        } else if let Some(job) = self.waiting_export.take() {
            self.start_export(job, cx);
        } else if self.schema_due {
            self.load_schema(cx);
        }
    }

    fn start_query(&mut self, query: Query, cx: &mut Context<Self>) {
        let Some(mut db) = self.db.take() else {
            return;
        };
        self.runs += 1;
        let generation = self.generation;
        let sql = query.sql.clone();
        let run = cx.background_spawn(async move {
            let result = db.run(&sql).await;
            (db, result)
        });
        self.query = Some(cx.spawn(async move |this, cx| {
            let (db, result) = run.await;
            this.update(cx, |s, cx| {
                if s.generation == generation {
                    s.finished(db, query, result, cx);
                }
            })
            .ok();
        }));
    }

    fn finished(
        &mut self,
        db: Database,
        query: Query,
        result: Result<RunReport, DbError>,
        cx: &mut Context<Self>,
    ) {
        let (since, stopping) = match self.activity {
            Activity::Running { since, stopping } => (since, stopping),
            _ => (Instant::now(), false),
        };
        self.activity = Activity::Idle;
        self.tx = db.tx_state();
        self.db = Some(db);
        let result = match result {
            Ok(report) => {
                self.schema_due |= report.changes_schema;
                if report.changes_schema {
                    cx.emit(SchemaChanged);
                }
                Ok(Arc::new(report))
            }
            // The previous result stays.
            Err(e) if stopping && e.kind == ErrorKind::Cancelled => {
                self.message = Some(stopped_after(since));
                self.advance(cx);
                cx.notify();
                return;
            }
            Err(e) => Err(e),
        };
        let lost = matches!(&result, Err(e) if e.kind == ErrorKind::ConnectionLost);
        self.message = None;
        self.last = Some(Ran {
            source: query.source,
            sql: query.sql,
            result,
        });
        if lost {
            // Never run again by itself: it may have taken effect.
            self.abandon(cx);
        } else {
            self.advance(cx);
        }
        cx.notify();
    }

    fn load_schema(&mut self, cx: &mut Context<Self>) {
        let Some(mut db) = self.db.take() else {
            return;
        };
        self.schema_due = false;
        let generation = self.generation;
        let load = cx.background_spawn(async move {
            let schema = db.load_schema().await;
            (db, schema)
        });
        cx.spawn(async move |this, cx| {
            let (db, schema) = load.await;
            this.update(cx, |s, cx| {
                if s.generation != generation {
                    return;
                }
                s.db = Some(db);
                match schema {
                    Ok(schema) => {
                        s.schema = Arc::new(schema);
                        s.schema_error = None;
                    }
                    Err(e) => s.schema_error = Some(e),
                }
                s.advance(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

impl Drop for DbSession {
    fn drop(&mut self) {
        self.cancel_running();
    }
}

/// Run the query again and write every row. A file left unfinished is removed.
async fn save_again(
    db: &mut Database,
    job: &ExportJob,
    rows: &AtomicU64,
    cancel: &AtomicBool,
) -> Result<u64, DbError> {
    let io = |e: std::io::Error| DbError::new(ErrorKind::Io, e.to_string());
    let mut part = PartFile::create(&job.target).map_err(io)?;
    // The driver counts too; the sink's count is the one shown.
    let ignored = AtomicU64::new(0);
    let written = db
        .export(&job.sql, &mut sink(job.format, &mut part, rows, cancel), &ignored)
        .await?;
    part.commit().map_err(io)?;
    Ok(written)
}

fn stopped_after(since: Instant) -> String {
    format!("Stopped after {}", elapsed_text(since.elapsed()))
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use chrono::Local;
    use gpui::{Entity, TestAppContext};
    use trlui_db::model::{Outcome, ResultSet, Rest};

    use super::*;
    use crate::database::run::{BETWEEN_TWO, DEFINITION, NO_QUERY};
    use crate::database::test_support::sqlite;

    const ENDLESS: &str = "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c) SELECT count(*) FROM c";

    fn session(cx: &mut TestAppContext, dir: &tempfile::TempDir, name: &str) -> Entity<DbSession> {
        // SQLite works on its own thread.
        cx.executor().allow_parking();
        let config = sqlite(name, dir.path().join(format!("{name}.db")));
        let tmp = dir.path().join("tmp");
        cx.new(|cx| DbSession::new(config, tmp, cx))
    }

    fn wait(cx: &mut TestAppContext, s: &Entity<DbSession>, done: impl Fn(&DbSession) -> bool) {
        let started = Instant::now();
        loop {
            cx.run_until_parked();
            if s.read_with(cx, |s, _| done(s)) {
                return;
            }
            assert!(started.elapsed() < Duration::from_secs(5), "timed out");
            std::thread::sleep(Duration::from_millis(2));
            cx.executor().advance_clock(Duration::from_millis(2));
        }
    }

    fn idle(s: &DbSession) -> bool {
        matches!(s.activity(), Activity::Idle) && s.db.is_some()
    }

    fn run(cx: &mut TestAppContext, s: &Entity<DbSession>, sql: &str) {
        s.update(cx, |s, cx| s.run_now(sql.into(), 0, cx));
        wait(cx, s, idle);
    }

    fn rows(cx: &mut TestAppContext, s: &Entity<DbSession>) -> usize {
        s.read_with(cx, |s, _| match &s.last().unwrap().result {
            Ok(report) => match &report.outcome {
                Outcome::Rows(set) => set.rows.len(),
                other => panic!("no rows: {other:?}"),
            },
            Err(e) => panic!("{e}"),
        })
    }

    #[gpui::test]
    fn run_connects_and_returns_rows(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let s = session(cx, &dir, "a");
        s.update(cx, |s, cx| {
            let text = "select 1;\nselect 2 union all select 3";
            assert_eq!(s.request_run(text, text.len(), cx), RunRequest::Started);
            assert!(matches!(s.activity(), Activity::Running { .. }));
            assert_eq!(
                s.request_run("select 1", 0, cx),
                RunRequest::Refused(BUSY.into())
            );
        });
        wait(cx, &s, idle);
        assert_eq!(rows(cx, &s), 2);
        s.read_with(cx, |s, _| {
            assert!(matches!(s.conn(), ConnState::Connected(_)));
            assert_eq!(s.last().unwrap().source.offset(0), 10);
        });
    }

    #[gpui::test]
    fn variables_are_filled_in(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let s = session(cx, &dir, "a");
        let text = "n := 2 -- rows\n\nselect 1 where 2 = {{n}}";
        assert_eq!(
            s.update(cx, |s, cx| s.request_run(text, text.len(), cx)),
            RunRequest::Started
        );
        wait(cx, &s, idle);
        assert_eq!(rows(cx, &s), 1);
        s.read_with(cx, |s, _| {
            assert_eq!(s.last().unwrap().sql, "select 1 where 2 = 2")
        });
    }

    #[gpui::test]
    fn a_missing_variable_runs_nothing(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let s = session(cx, &dir, "a");
        run(cx, &s, "select 1");
        for text in [
            "select {{x}}",
            "select 'a {{x}}'",
            "delete from t where id = {{x}}",
        ] {
            let why = "`x` is not defined above this query.";
            s.update(cx, |s, cx| {
                assert_eq!(s.request_run(text, 0, cx), RunRequest::Refused(why.into()));
                assert_eq!(s.message(), Some(why));
                assert!(matches!(s.activity(), Activity::Idle));
                assert_eq!(s.last().unwrap().sql, "select 1");
            });
        }
    }

    #[gpui::test]
    fn the_write_check_sees_the_values(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let s = session(cx, &dir, "a");
        let text = "w := delete from t\n\n{{w}}";
        let asked = s.update(cx, |s, cx| s.request_run(text, text.len(), cx));
        assert!(
            matches!(&asked, RunRequest::Confirm { sql, destructive: true, .. } if sql == "delete from t"),
            "{asked:?}"
        );
    }

    #[gpui::test]
    fn refusal_keeps_the_last_result(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let s = session(cx, &dir, "a");
        run(cx, &s, "select 1");
        s.update(cx, |s, cx| {
            let between = "select 1\n\nselect 2";
            assert_eq!(
                s.request_run("select 1\n \nselect 2", 9, cx),
                RunRequest::Refused(BETWEEN_TWO.into())
            );
            assert_eq!(s.message(), Some(BETWEEN_TWO));
            assert_eq!(s.request_run("", 0, cx), RunRequest::Refused(NO_QUERY.into()));
            assert_eq!(
                s.request_run("a := 1\nselect {{a}}", 0, cx),
                RunRequest::Refused(DEFINITION.into())
            );
            assert_eq!(s.message(), Some(DEFINITION));
            assert_eq!(s.last().unwrap().sql, "select 1");
            assert_eq!(s.request_run(between, 0, cx), RunRequest::Started);
            assert_eq!(s.message(), None);
        });
        wait(cx, &s, idle);
    }

    #[gpui::test]
    fn destructive_query_asks_first(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let s = session(cx, &dir, "a");
        run(cx, &s, "create table t (x)");
        run(cx, &s, "insert into t values (1)");
        let asked = s.update(cx, |s, cx| s.request_run("delete from t", 0, cx));
        let RunRequest::Confirm {
            sql,
            source,
            question,
            destructive: true,
        } = asked
        else {
            panic!("no question: {asked:?}");
        };
        assert_eq!(question, "This deletes every row in `t`. Run it?");
        cx.run_until_parked();
        run(cx, &s, "select x from t");
        assert_eq!(rows(cx, &s), 1);
        s.update(cx, |s, cx| s.run_now(sql, source, cx));
        wait(cx, &s, idle);
        run(cx, &s, "select x from t");
        assert_eq!(rows(cx, &s), 0);
    }

    #[gpui::test]
    fn every_write_asks_first(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let s = session(cx, &dir, "a");
        run(cx, &s, "create table t (x)");
        for sql in [
            "insert into t values (1)",
            "update t set x = 2 where x = 1",
            "delete from t where x = 2",
            "alter table t add y",
        ] {
            let asked = s.update(cx, |s, cx| s.request_run(sql, 0, cx));
            assert!(
                matches!(&asked, RunRequest::Confirm { question, destructive: false, .. }
                    if question == "This query changes the database. Run it?"),
                "{sql}: {asked:?}"
            );
        }
        let read = s.update(cx, |s, cx| s.request_run("select x from t", 0, cx));
        assert_eq!(read, RunRequest::Started);
        wait(cx, &s, idle);
    }

    #[gpui::test]
    fn stop_ends_an_endless_query(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let s = session(cx, &dir, "a");
        run(cx, &s, "select 1");
        s.update(cx, |s, cx| s.run_now(ENDLESS.into(), 0, cx));
        cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(100));
        s.update(cx, |s, cx| s.stop(cx));
        wait(cx, &s, idle);
        s.read_with(cx, |s, _| {
            assert!(s.message().unwrap().starts_with("Stopped after "));
            assert_eq!(s.last().unwrap().sql, "select 1");
            assert!(matches!(s.conn(), ConnState::Connected(_)));
        });
    }

    /// SQLite's wait for another program's lock can't be interrupted.
    #[gpui::test]
    fn stop_disconnects_from_a_query_that_waits_for_a_lock(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let holder = session(cx, &dir, "a");
        run(cx, &holder, "create table t (x)");
        let blocked = session(cx, &dir, "a");
        blocked.update(cx, |s, _| {
            if let Target::Sqlite(lite) = &mut s.config.target {
                lite.busy_timeout_secs = 20;
            }
        });
        run(cx, &blocked, "select 1");
        run(cx, &holder, "begin exclusive");
        blocked.update(cx, |s, cx| s.run_now("insert into t values (1)".into(), 0, cx));
        for _ in 0..50 {
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(2));
        }
        blocked.read_with(cx, |s, _| {
            assert!(s.db.is_none() && s.waiting.is_none(), "the query was sent");
        });
        blocked.update(cx, |s, cx| s.stop(cx));
        // Past the 5 s after which the connection is given up.
        for _ in 0..60 {
            cx.executor().advance_clock(Duration::from_millis(100));
            cx.run_until_parked();
        }
        blocked.read_with(cx, |s, _| {
            assert!(matches!(s.activity(), Activity::Idle));
            assert!(matches!(s.conn(), ConnState::Disconnected));
            assert_eq!(s.message(), Some("Disconnected to stop the query"));
        });
    }

    #[gpui::test]
    fn sessions_run_independently(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let slow = session(cx, &dir, "slow");
        let fast = session(cx, &dir, "fast");
        run(cx, &slow, "select 1");
        slow.update(cx, |s, cx| s.run_now(ENDLESS.into(), 0, cx));
        run(cx, &fast, "select 2");
        assert_eq!(rows(cx, &fast), 1);
        slow.read_with(cx, |s, _| {
            assert!(matches!(s.activity(), Activity::Running { .. }))
        });
        std::thread::sleep(Duration::from_millis(100));
        slow.update(cx, |s, cx| s.stop(cx));
        wait(cx, &slow, idle);
    }

    #[gpui::test]
    fn late_result_of_a_closed_session_is_ignored(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let s = session(cx, &dir, "a");
        run(cx, &s, "select 1");
        s.update(cx, |s, cx| {
            s.run_now("select 2".into(), 0, cx);
            s.disconnect(cx);
        });
        std::thread::sleep(Duration::from_millis(100));
        cx.run_until_parked();
        s.read_with(cx, |s, _| {
            assert!(matches!(s.conn(), ConnState::Disconnected));
            assert!(matches!(s.activity(), Activity::Idle));
            assert_eq!(s.last().unwrap().sql, "select 1");
        });
    }

    #[gpui::test]
    fn schema_reloads_after_create_table(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let s = session(cx, &dir, "a");
        run(cx, &s, "select 1");
        s.read_with(cx, |s, _| assert!(s.schema().tables.is_empty()));
        run(cx, &s, "create table t (x)");
        wait(cx, &s, |s| s.schema().tables.iter().any(|t| t.name == "t"));
        s.read_with(cx, |s, _| assert!(s.schema_error().is_none()));
    }

    #[gpui::test]
    fn failed_connect_runs_nothing(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let s = session(cx, &dir, "a");
        s.update(cx, |s, cx| {
            if let Target::Sqlite(lite) = &mut s.config.target {
                lite.create_if_missing = false;
            }
            s.run_now("select 1".into(), 0, cx);
        });
        wait(cx, &s, |s| matches!(s.conn(), ConnState::Failed(_)));
        s.read_with(cx, |s, _| {
            assert!(matches!(s.activity(), Activity::Idle));
            assert!(s.last().is_none() && s.waiting.is_none());
        });
    }

    #[test]
    fn plan_for_each_rest() {
        let set = |rest| ResultSet {
            columns: vec![],
            rows: vec![],
            rest,
            size_limited: false,
            sql: String::new(),
            replayable: true,
        };
        assert_eq!(export_plan(&set(Rest::None)), ExportPlan::FromMemory);
        assert_eq!(export_plan(&set(Rest::More)), ExportPlan::RunAgain);
        let lost = Rest::Lost {
            total: 9,
            reason: "disk full".into(),
        };
        assert_eq!(
            export_plan(&set(lost)),
            ExportPlan::Unavailable("disk full".into())
        );
        let dir = tempfile::tempdir().unwrap();
        let mut rows = trlui_db::collect::RowCollector::new(false, dir.path().into())
            .with_limits(1, usize::MAX);
        rows.push(vec![]);
        rows.push(vec![]);
        let (_, spooled, _) = rows.finish();
        assert!(matches!(spooled, Rest::Spooled { .. }));
        assert_eq!(export_plan(&set(spooled)), ExportPlan::FromMemory);
    }

    #[test]
    fn file_name_is_safe() {
        use chrono::TimeZone as _;
        let now = Local.with_ymd_and_hms(2026, 12, 25, 14, 30, 5).unwrap();
        assert_eq!(
            suggested_file_name("shop-dev", now, ExportFormat::Csv),
            "shop-dev-20261225-143005.csv"
        );
        assert_eq!(
            suggested_file_name("a/b: ç_1.x\\", now, ExportFormat::Json),
            "a-b--ç_1.x--20261225-143005.json"
        );
    }

    const ROWS: &str = "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c LIMIT 2000) SELECT x FROM c";

    type Done = std::rc::Rc<std::cell::RefCell<Vec<Result<u64, String>>>>;

    fn exports(cx: &mut TestAppContext, s: &Entity<DbSession>) -> Done {
        let done = Done::default();
        let seen = done.clone();
        cx.update(|cx| {
            cx.subscribe(s, move |_, event: &Exported, _| {
                seen.borrow_mut().push(event.result.clone());
            })
            .detach();
        });
        done
    }

    fn save(
        cx: &mut TestAppContext,
        s: &Entity<DbSession>,
        target: &std::path::Path,
        format: ExportFormat,
    ) {
        s.update(cx, |s, cx| s.export(target.into(), format, cx))
            .unwrap();
        wait(cx, s, |s| !s.export_in_flight() && idle(s));
    }

    #[gpui::test]
    fn big_select_saves_every_row(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let s = session(cx, &dir, "a");
        let done = exports(cx, &s);
        run(cx, &s, ROWS);
        assert_eq!(rows(cx, &s), 500);
        let csv = dir.path().join("out.csv");
        save(cx, &s, &csv, ExportFormat::Csv);
        let text = std::fs::read_to_string(&csv).unwrap();
        assert_eq!(text.lines().count(), 2001);
        assert!(text.ends_with("2000\r\n"));
        let json = dir.path().join("out.json");
        save(cx, &s, &json, ExportFormat::Json);
        let parsed: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&json).unwrap()).unwrap();
        assert_eq!(parsed.as_array().unwrap().len(), 2000);
        assert_eq!(*done.borrow(), [Ok(2000), Ok(2000)]);
    }

    #[gpui::test]
    fn returning_saves_every_row_and_inserts_once(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let s = session(cx, &dir, "a");
        run(cx, &s, "create table t (x)");
        run(cx, &s, &format!("insert into t {ROWS} returning x"));
        assert_eq!(rows(cx, &s), 500);
        for (name, format) in [("a.csv", ExportFormat::Csv), ("a.json", ExportFormat::Json)] {
            let target = dir.path().join(name);
            save(cx, &s, &target, format);
            let text = std::fs::read_to_string(&target).unwrap();
            assert!(text.contains("2000"), "{name}");
        }
        run(cx, &s, "select count(*) from t");
        s.read_with(cx, |s, _| {
            let Outcome::Rows(set) = &s.last().unwrap().result.as_ref().unwrap().outcome else {
                panic!("no rows");
            };
            assert_eq!(set.rows[0][0], trlui_db::model::Cell::Number("2000".into()));
        });
    }

    #[gpui::test]
    fn cancel_leaves_no_file(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let s = session(cx, &dir, "a");
        let done = exports(cx, &s);
        run(cx, &s, ROWS);
        let target = dir.path().join("out.csv");
        s.update(cx, |s, cx| {
            s.export(target.clone(), ExportFormat::Csv, cx).unwrap();
            assert!(s.export_in_flight());
            assert!(matches!(s.activity(), Activity::Exporting { .. }));
            s.stop_export(cx);
        });
        wait(cx, &s, |s| !s.export_in_flight() && idle(s));
        assert!(!target.exists() && !dir.path().join("out.csv.part").exists());
        assert_eq!(*done.borrow(), [Err("Download cancelled.".to_string())]);
    }

    #[gpui::test]
    fn cancel_keeps_an_existing_file(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let s = session(cx, &dir, "a");
        run(cx, &s, "select 1");
        let target = dir.path().join("out.csv");
        std::fs::write(&target, "old").unwrap();
        s.update(cx, |s, cx| {
            s.export(target.clone(), ExportFormat::Csv, cx).unwrap();
            s.stop_export(cx);
        });
        wait(cx, &s, |s| !s.export_in_flight());
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "old");
        assert!(!dir.path().join("out.csv.part").exists());
    }

    #[gpui::test]
    fn cannot_overwrite_the_open_database(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let s = session(cx, &dir, "a");
        run(cx, &s, "select 1");
        for name in ["a.db", "a.db-wal", "a.db-shm", "a.db-journal"] {
            let target = dir.path().join(name);
            let refused = s.update(cx, |s, cx| s.export(target, ExportFormat::Csv, cx));
            assert_eq!(
                refused,
                Err("That file is the open database. Choose another name.".to_string()),
                "{name}"
            );
        }
        run(cx, &s, "create table t (x)");
    }

    #[gpui::test]
    fn spool_outlives_a_new_result(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let s = session(cx, &dir, "a");
        let done = exports(cx, &s);
        run(cx, &s, "create table t (x)");
        run(cx, &s, &format!("insert into t {ROWS} returning x"));
        let target = dir.path().join("out.csv");
        s.update(cx, |s, cx| {
            s.export(target.clone(), ExportFormat::Csv, cx).unwrap();
            // Saving what is in memory doesn't hold up the next query.
            assert!(matches!(s.activity(), Activity::Idle));
            s.run_now("select 1".into(), 0, cx);
        });
        wait(cx, &s, |s| !s.export_in_flight() && idle(s));
        assert_eq!(*done.borrow(), [Ok(2000)]);
        assert_eq!(
            std::fs::read_to_string(&target).unwrap().lines().count(),
            2001
        );
    }

    #[gpui::test]
    fn the_result_asked_for_is_saved(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let s = session(cx, &dir, "a");
        run(cx, &s, "select 'first' as v");
        let asked = s.read_with(cx, |s, _| s.report().unwrap());
        run(cx, &s, "select 'second' as v");
        let target = dir.path().join("out.csv");
        let out = target.clone();
        s.update(cx, |s, cx| s.export_report(asked, out, ExportFormat::Csv, cx))
            .unwrap();
        wait(cx, &s, |s| !s.export_in_flight());
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "v\r\nfirst\r\n");
    }

    #[gpui::test]
    fn a_cut_select_reconnects_before_saving(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let s = session(cx, &dir, "a");
        run(cx, &s, ROWS);
        s.update(cx, |s, cx| s.disconnect(cx));
        let target = dir.path().join("out.csv");
        save(cx, &s, &target, ExportFormat::Csv);
        assert_eq!(
            std::fs::read_to_string(&target).unwrap().lines().count(),
            2001
        );
    }
}
