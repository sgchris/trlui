//! One connection used since launch: it connects, runs one query at a time and
//! keeps the last result.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicU64;
use std::time::{Duration, Instant};

use gpui::{AppContext as _, Context, Task};
use trlui_db::driver::{Canceller, Database};
use trlui_db::model::{
    ConnectionConfig, DbError, ErrorKind, Password, RunReport, Schema, ServerInfo, Target, TxState,
};
use trlui_db::sql::classify::classify;
use trlui_db::sql::statements::{AtCaret, at_caret};

use super::run::{BETWEEN_TWO, NO_QUERY, elapsed_text};

const BUSY: &str = "A query is already running.";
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
    /// Saving a download (task 14).
    #[allow(dead_code)]
    Exporting {
        rows: Arc<AtomicU64>,
        stopping: bool,
    },
}

/// The last query that finished.
#[derive(Debug, Clone)]
pub struct Ran {
    /// Where `sql` began in the editor's text.
    pub sql_start: usize,
    pub sql: String,
    pub result: Result<Arc<RunReport>, DbError>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunRequest {
    Started,
    Confirm {
        sql: String,
        start: usize,
        question: String,
    },
    Refused(&'static str),
}

struct Query {
    sql: String,
    start: usize,
}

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
    /// Results of an older connection are discarded.
    generation: u64,
    /// Counts the queries started.
    runs: u64,
    query: Option<Task<()>>,
}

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
            generation: 0,
            runs: 0,
            query: None,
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

    #[allow(dead_code)]
    pub fn schema_error(&self) -> Option<&DbError> {
        self.schema_error.as_ref()
    }

    pub fn connect(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.conn, ConnState::Connecting | ConnState::Connected(_)) {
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

    /// Run the query at the caret, asking first about one that destroys data.
    pub fn request_run(&mut self, text: &str, caret: usize, cx: &mut Context<Self>) -> RunRequest {
        self.message = None;
        if !matches!(self.activity, Activity::Idle) {
            return self.refuse(BUSY, cx);
        }
        let statement = match at_caret(text, caret, self.config.dialect()) {
            AtCaret::Run(statement) => statement,
            AtCaret::BetweenTwo => return self.refuse(BETWEEN_TWO, cx),
            AtCaret::Nothing => return self.refuse(NO_QUERY, cx),
        };
        let start = statement.sql.start;
        let sql = text[statement.sql].to_string();
        if let Some(destructive) = classify(&sql, self.config.dialect()).destructive {
            cx.notify();
            return RunRequest::Confirm {
                sql,
                start,
                question: destructive.question(),
            };
        }
        self.run_now(sql, start, cx);
        RunRequest::Started
    }

    /// Run `sql`, connecting first if needed.
    pub fn run_now(&mut self, sql: String, start: usize, cx: &mut Context<Self>) {
        if !matches!(self.activity, Activity::Idle) {
            return;
        }
        self.message = None;
        self.activity = Activity::Running {
            since: Instant::now(),
            stopping: false,
        };
        self.waiting = Some(Query { sql, start });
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
                s.message = Some("Disconnected to stop the query".into());
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    pub fn reload_schema(&mut self, cx: &mut Context<Self>) {
        self.schema_due = true;
        self.advance(cx);
    }

    /// Use another login, then connect.
    pub fn set_login(
        &mut self,
        username: Option<String>,
        password: Option<Password>,
        cx: &mut Context<Self>,
    ) {
        if let Target::Postgres(pg) = &mut self.config.target {
            pg.username = username;
            pg.password = password;
        }
        self.abandon(cx);
        self.start_connect(cx);
    }

    fn refuse(&mut self, why: &'static str, cx: &mut Context<Self>) -> RunRequest {
        self.message = Some(why.into());
        cx.notify();
        RunRequest::Refused(why)
    }

    fn is_running(&self, run: u64) -> bool {
        self.runs == run && matches!(self.activity, Activity::Running { .. })
    }

    /// Drop the connection and whatever it was doing.
    fn abandon(&mut self, cx: &mut Context<Self>) {
        self.cancel_running();
        self.generation += 1;
        self.query = None;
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
        if matches!(self.activity, Activity::Running { .. })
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
                        s.conn = ConnState::Failed(e);
                        s.waiting = None;
                        s.activity = Activity::Idle;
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
            sql_start: query.start,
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

fn stopped_after(since: Instant) -> String {
    format!("Stopped after {}", elapsed_text(since.elapsed()))
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use gpui::{Entity, TestAppContext};
    use trlui_db::model::Outcome;

    use super::*;
    use crate::database::run::{BETWEEN_TWO, NO_QUERY};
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
                RunRequest::Refused("A query is already running.")
            );
        });
        wait(cx, &s, idle);
        assert_eq!(rows(cx, &s), 2);
        s.read_with(cx, |s, _| {
            assert!(matches!(s.conn(), ConnState::Connected(_)));
            assert_eq!(s.last().unwrap().sql_start, 10);
        });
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
                RunRequest::Refused(BETWEEN_TWO)
            );
            assert_eq!(s.message(), Some(BETWEEN_TWO));
            assert_eq!(s.request_run("", 0, cx), RunRequest::Refused(NO_QUERY));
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
            start,
            question,
        } = asked
        else {
            panic!("no question: {asked:?}");
        };
        assert_eq!(question, "This deletes every row in `t`. Run it?");
        cx.run_until_parked();
        run(cx, &s, "select x from t");
        assert_eq!(rows(cx, &s), 1);
        s.update(cx, |s, cx| s.run_now(sql, start, cx));
        wait(cx, &s, idle);
        run(cx, &s, "select x from t");
        assert_eq!(rows(cx, &s), 0);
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
}
