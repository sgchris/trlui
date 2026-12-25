//! PostgreSQL tests. They need `TRLUI_TEST_POSTGRES_URL`, from
//! `scripts/test-postgres.sh`; without it each one says it was skipped.

use std::path::PathBuf;
use std::str::FromStr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use sqlx::postgres::{PgConnectOptions, PgRow, PgValueFormat};
use sqlx::{AssertSqlSafe, ConnectOptions, Executor, PgConnection, Row, TypeInfo, ValueRef};
use trlui_core::ids::ConnectionId;
use trlui_db::driver::Database;
use trlui_db::export::CsvSink;
use trlui_db::model::{
    Cell, ConnectionConfig, DbError, ErrorKind, Outcome, Password, PostgresConfig, Rest, ResultSet,
    RunReport, ServerInfo, SslMode, Target, TxState,
};

const URL: &str = "TRLUI_TEST_POSTGRES_URL";

fn server_url() -> Option<String> {
    let url = std::env::var(URL).ok();
    if url.is_none() {
        println!("skipped: {URL} is not set");
    }
    url
}

macro_rules! server {
    () => {
        match server_url() {
            Some(url) => url,
            None => return,
        }
    };
}

/// A plain `sqlx` connection, without the driver.
async fn raw_connection(url: &str) -> PgConnection {
    PgConnectOptions::from_str(url)
        .unwrap()
        .disable_statement_logging()
        .connect()
        .await
        .unwrap()
}

fn raw(sql: &str) -> sqlx::RawSql {
    sqlx::raw_sql(AssertSqlSafe(sql.to_string()))
}

async fn rows(conn: &mut PgConnection, sql: &str) -> Vec<PgRow> {
    conn.fetch_all(raw(sql))
        .await
        .unwrap_or_else(|e| panic!("{sql}: {e}"))
}

fn text(row: &PgRow, i: usize) -> String {
    let value = row.try_get_raw(i).unwrap();
    assert_eq!(value.format(), PgValueFormat::Text);
    value.as_str().unwrap().to_string()
}

fn sql_state(e: &sqlx::Error) -> String {
    e.as_database_error()
        .and_then(|e| e.code())
        .unwrap_or_else(|| panic!("no code: {e}"))
        .into_owned()
}

#[test]
fn check5_raw_sql_returns_text() {
    let url = server!();
    smol::block_on(async {
        let mut conn = raw_connection(&url).await;
        rows(&mut conn, "begin").await;
        rows(&mut conn, "create type mood as enum ('sad', 'ok')").await;
        let row = rows(
            &mut conn,
            r#"select 1::int4, 1.10::numeric, 'NaN'::float8, true, '{"a":1}'::jsonb,
                      '{1,2}'::int[], '\x00ff'::bytea, 'sad'::mood, now(), now()::text"#,
        )
        .await
        .remove(0);
        // What `psql` prints for the same query.
        let want = [
            "1",
            "1.10",
            "NaN",
            "t",
            r#"{"a": 1}"#,
            "{1,2}",
            r"\x00ff",
            "sad",
        ];
        for (i, want) in want.iter().enumerate() {
            assert_eq!(text(&row, i), *want, "column {i}");
        }
        assert_eq!(text(&row, 8), text(&row, 9));
        let types: Vec<String> = (0..9)
            .map(|i| row.try_get_raw(i).unwrap().type_info().name().to_string())
            .collect();
        assert_eq!(
            types,
            [
                "INT4",
                "NUMERIC",
                "FLOAT8",
                "BOOL",
                "JSONB",
                "INT4[]",
                "BYTEA",
                // `raw_sql` doesn't look custom types up; `prepare` does.
                "?",
                "TIMESTAMPTZ"
            ]
        );
    });
}

#[test]
fn check6_cursor_through_raw_sql() {
    let url = server!();
    smol::block_on(async {
        let mut conn = raw_connection(&url).await;
        rows(&mut conn, "BEGIN").await;
        rows(
            &mut conn,
            "DECLARE trlui_cur NO SCROLL CURSOR FOR select generate_series(1, 1000)",
        )
        .await;
        let got = rows(&mut conn, "FETCH FORWARD 501 FROM trlui_cur").await;
        assert_eq!(got.len(), 501);
        assert_eq!(text(&got[500], 0), "501");
        rows(&mut conn, "CLOSE trlui_cur").await;
        rows(&mut conn, "COMMIT").await;
    });
}

#[test]
fn check7_cancel_from_second_connection() {
    let url = server!();
    smol::block_on(async {
        let mut conn = raw_connection(&url).await;
        let mut other = raw_connection(&url).await;
        let pid = text(&rows(&mut conn, "select pg_backend_pid()").await[0], 0);
        let cancel = async {
            smol::Timer::after(Duration::from_millis(200)).await;
            rows(&mut other, &format!("select pg_cancel_backend({pid})")).await;
            Instant::now()
        };
        let (result, sent) =
            smol::future::zip(conn.fetch_all(raw("select pg_sleep(30)")), cancel).await;
        assert!(sent.elapsed() < Duration::from_secs(1));
        assert_eq!(sql_state(&result.unwrap_err()), "57014");
        assert_eq!(text(&rows(&mut conn, "select 1").await[0], 0), "1");
    });
}

#[test]
fn check8_transaction_probe() {
    let url = server!();
    smol::block_on(async {
        let probe = "select now() <> statement_timestamp()";
        let mut conn = raw_connection(&url).await;
        assert_eq!(text(&rows(&mut conn, probe).await[0], 0), "f");
        rows(&mut conn, "begin").await;
        assert_eq!(text(&rows(&mut conn, probe).await[0], 0), "t");
        conn.execute(raw("select 1/0")).await.unwrap_err();
        let failed = conn.fetch_all(raw(probe)).await.unwrap_err();
        assert_eq!(sql_state(&failed), "25P02");
        rows(&mut conn, "rollback").await;
        assert_eq!(text(&rows(&mut conn, probe).await[0], 0), "f");
    });
}

const PASSWORD: &str = "s3cret p@ss";

/// The trust database of the test server, without TLS.
fn config(url: &str, change: impl FnOnce(&mut PostgresConfig)) -> ConnectionConfig {
    let url = url::Url::parse(url).unwrap();
    let mut pg = PostgresConfig {
        host: url.host_str().unwrap().into(),
        port: url.port().unwrap(),
        database: "trlui_trust".into(),
        username: Some("trlui".into()),
        ssl_mode: SslMode::Disable,
        ..Default::default()
    };
    change(&mut pg);
    ConnectionConfig {
        id: ConnectionId::new(),
        name: "test".into(),
        caret: 0,
        scroll_line: 0,
        target: Target::Postgres(pg),
    }
}

fn password_login(pg: &mut PostgresConfig) {
    pg.database = "trlui_test".into();
    pg.username = Some("trlui_pw".into());
    pg.password = Some(Password::new(PASSWORD));
}

fn cert(name: &str) -> Option<PathBuf> {
    let dir = std::env::var("TRLUI_TEST_POSTGRES_CERTS").expect("TRLUI_TEST_POSTGRES_CERTS");
    Some(PathBuf::from(dir).join(name))
}

async fn test_connection(
    url: &str,
    change: impl FnOnce(&mut PostgresConfig),
) -> Result<ServerInfo, DbError> {
    Database::test(&config(url, change)).await
}

#[test]
fn trust_without_password() {
    let url = server!();
    smol::block_on(async {
        let info = test_connection(&url, |_| {}).await.unwrap();
        let version = info.version.strip_prefix("PostgreSQL ").unwrap();
        assert!(
            version.chars().all(|c| c.is_ascii_digit() || c == '.'),
            "{version}"
        );
    });
}

#[test]
fn password_login_works() {
    let url = server!();
    smol::block_on(async {
        test_connection(&url, password_login).await.unwrap();
    });
}

#[test]
fn wrong_password_is_auth() {
    let url = server!();
    smol::block_on(async {
        let e = test_connection(&url, |pg| {
            password_login(pg);
            pg.password = Some(Password::new("not-the-password"));
        })
        .await
        .unwrap_err();
        assert_eq!(e.kind, ErrorKind::Auth, "{e:?}");
        assert!(!format!("{e:?}").contains("not-the-password"), "{e:?}");
    });
}

#[test]
fn missing_password_is_auth() {
    let url = server!();
    smol::block_on(async {
        let e = test_connection(&url, |pg| {
            password_login(pg);
            pg.password = None;
        })
        .await
        .unwrap_err();
        assert_eq!(e.kind, ErrorKind::Auth, "{e:?}");
    });
}

#[test]
fn environment_password_is_ignored() {
    let url = server!();
    // Changing this process's environment isn't safe, so a child has it.
    if std::env::var_os("PGPASSWORD").is_none() {
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "environment_password_is_ignored", "--nocapture"])
            .env("PGPASSWORD", PASSWORD)
            .env("PGUSER", "trlui_pw")
            .output()
            .unwrap();
        let out = String::from_utf8_lossy(&child.stdout);
        assert!(child.status.success(), "{out}");
        assert!(out.contains("1 passed"), "{out}");
        return;
    }
    smol::block_on(async {
        let e = test_connection(&url, |pg| {
            password_login(pg);
            pg.password = None;
        })
        .await
        .unwrap_err();
        assert_eq!(e.kind, ErrorKind::Auth, "{e:?}");
    });
}

#[test]
fn unknown_host_names_the_host() {
    let url = server!();
    smol::block_on(async {
        let e = test_connection(&url, |pg| pg.host = "nowhere.invalid".into())
            .await
            .unwrap_err();
        assert_eq!(e.kind, ErrorKind::Connect, "{e:?}");
        assert!(e.message.contains("nowhere.invalid:54329"), "{e:?}");
    });
}

#[test]
fn connect_times_out() {
    let url = server!();
    // It accepts, by the backlog, and never answers.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    smol::block_on(async {
        let started = Instant::now();
        let e = test_connection(&url, |pg| {
            pg.host = "127.0.0.1".into();
            pg.port = port;
            pg.connect_timeout_secs = 1;
        })
        .await
        .unwrap_err();
        assert!(started.elapsed() < Duration::from_secs(3));
        assert_eq!(e.kind, ErrorKind::Connect, "{e:?}");
        assert_eq!(
            e.message,
            format!("No answer from 127.0.0.1:{port} after 1 s")
        );
    });
}

#[test]
fn ssl_modes() {
    let url = server!();
    smol::block_on(async {
        for mode in [SslMode::Disable, SslMode::Prefer, SslMode::Require] {
            test_connection(&url, |pg| pg.ssl_mode = mode)
                .await
                .unwrap_or_else(|e| panic!("{mode:?}: {e}"));
        }
        let with_ca = |mode, ca: &str, host: &str| {
            let ca = cert(ca);
            let host = host.to_string();
            let url = url.clone();
            async move {
                test_connection(&url, |pg| {
                    pg.ssl_mode = mode;
                    pg.ssl_root_cert = ca;
                    pg.host = host;
                })
                .await
            }
        };
        // A CA file makes every encrypting mode check the certificate.
        for mode in [SslMode::Require, SslMode::VerifyCa, SslMode::VerifyFull] {
            with_ca(mode, "ca.crt", "localhost")
                .await
                .unwrap_or_else(|e| panic!("{mode:?}: {e}"));
            let e = with_ca(mode, "other-ca.crt", "localhost")
                .await
                .unwrap_err();
            assert_eq!(e.kind, ErrorKind::Connect, "{mode:?}: {e:?}");
        }
        // The server certificate names only `localhost`.
        with_ca(SslMode::VerifyCa, "ca.crt", "127.0.0.1")
            .await
            .unwrap();
        let e = with_ca(SslMode::VerifyFull, "ca.crt", "127.0.0.1")
            .await
            .unwrap_err();
        assert_eq!(e.kind, ErrorKind::Connect, "{e:?}");
    });
}

#[test]
fn client_certificate_login() {
    let url = server!();
    smol::block_on(async {
        let login = |pg: &mut PostgresConfig| {
            pg.username = Some("trlui_cert".into());
            pg.ssl_mode = SslMode::Require;
        };
        test_connection(&url, |pg| {
            login(pg);
            pg.ssl_client_cert = cert("client.crt");
            pg.ssl_client_key = cert("client.key");
        })
        .await
        .unwrap();
        test_connection(&url, login).await.unwrap_err();
    });
}

#[test]
fn a_missing_certificate_is_named() {
    let url = server!();
    smol::block_on(async {
        let e = test_connection(&url, |pg| {
            pg.ssl_mode = SslMode::VerifyFull;
            pg.ssl_root_cert = Some("no-such-ca.crt".into());
        })
        .await
        .unwrap_err();
        assert_eq!(e.kind, ErrorKind::Connect, "{e:?}");
        assert_eq!(e.message, "The CA certificate wasn't found: no-such-ca.crt");
    });
}

struct Fixture {
    tmp: tempfile::TempDir,
    db: Database,
}

async fn open(url: &str) -> Fixture {
    open_with(url, |_| {}).await
}

async fn open_with(url: &str, change: impl FnOnce(&mut PostgresConfig)) -> Fixture {
    let tmp = tempfile::tempdir().unwrap();
    let (db, _) = Database::connect(&config(url, change), tmp.path().to_path_buf())
        .await
        .unwrap();
    Fixture { tmp, db }
}

impl Fixture {
    async fn run(&mut self, sql: &str) -> RunReport {
        self.db
            .run(sql)
            .await
            .unwrap_or_else(|e| panic!("{sql}: {e}"))
    }

    async fn fail(&mut self, sql: &str) -> DbError {
        match self.db.run(sql).await {
            Ok(report) => panic!("{sql}: {report:?}"),
            Err(e) => e,
        }
    }

    async fn result(&mut self, sql: &str) -> ResultSet {
        match self.run(sql).await.outcome {
            Outcome::Rows(result) => result,
            other => panic!("{sql}: {other:?}"),
        }
    }

    async fn scalar(&mut self, sql: &str) -> Cell {
        self.result(sql).await.rows.remove(0).remove(0)
    }

    /// The lines of the CSV file.
    async fn export(&mut self, sql: &str) -> Result<Vec<String>, DbError> {
        let mut out = Vec::new();
        let progress = AtomicU64::new(0);
        let written = self
            .db
            .export(sql, &mut CsvSink::new(&mut out), &progress)
            .await?;
        assert_eq!(progress.load(Ordering::Relaxed), written);
        let lines: Vec<String> = String::from_utf8(out)
            .unwrap()
            .lines()
            .map(str::to_string)
            .collect();
        assert_eq!(lines.len() as u64, written + 1);
        Ok(lines)
    }
}

fn number(n: u64) -> Cell {
    Cell::Number(n.to_string())
}

#[test]
fn values_of_many_types() {
    let url = server!();
    smol::block_on(async {
        let mut f = open(&url).await;
        f.run("create type pg_temp.feeling as enum ('sad', 'ok')")
            .await;
        let result = f
            .result(
                r#"select 1::int2, 2::int4, 3::int8, 4::oid, 1.5::float4, 'NaN'::float8,
                          1.10::numeric, true, false, '{"a":1}'::json, '{"a":1}'::jsonb,
                          '\x00ff'::bytea, ''::bytea, 1::money, '{1,2}'::int[],
                          'sad'::pg_temp.feeling, 'שלום'::text, null::int4,
                          '2026-01-02 10:00:00'::timestamp, ''::text"#,
            )
            .await;
        let text = |s: &str| Cell::Text(s.into());
        let numeric = |s: &str| Cell::Number(s.into());
        assert_eq!(
            result.rows,
            [vec![
                number(1),
                number(2),
                number(3),
                number(4),
                numeric("1.5"),
                numeric("NaN"),
                numeric("1.10"),
                Cell::Bool(true),
                Cell::Bool(false),
                Cell::Json(r#"{"a":1}"#.into()),
                Cell::Json(r#"{"a": 1}"#.into()),
                Cell::Binary(vec![0, 255]),
                Cell::Binary(vec![]),
                text("$1.00"),
                text("{1,2}"),
                text("sad"),
                text("שלום"),
                Cell::Null,
                text("2026-01-02 10:00:00"),
                text(""),
            ]]
        );
        let numbers: Vec<bool> = result.columns.iter().map(|c| c.numeric).collect();
        // The type decides, so also `null::int4`, column 17.
        let want: Vec<bool> = (0..20).map(|i| i < 7 || i == 17).collect();
        assert_eq!(numbers, want);
        assert_eq!(result.columns[15].type_name.as_deref(), Some("feeling"));
        // The same names when the statement isn't run through a cursor.
        f.run("create temp table moods (m pg_temp.feeling)").await;
        let result = f
            .result("insert into moods values ('ok') returning m")
            .await;
        assert_eq!(result.rows, [vec![text("ok")]]);
        assert_eq!(result.columns[0].type_name.as_deref(), Some("feeling"));
    });
}

#[test]
fn limit_500_and_exact_500() {
    let url = server!();
    smol::block_on(async {
        let mut f = open(&url).await;
        for (n, rest) in [(499, Rest::None), (500, Rest::None), (501, Rest::More)] {
            let result = f.result(&format!("select generate_series(1, {n})")).await;
            assert_eq!(result.rows.len(), n.min(500), "{n}");
            assert_eq!(result.rest, rest, "{n}");
            assert!(result.replayable);
        }
        let result = f.result("select generate_series(1, 100000000000)").await;
        assert_eq!((result.rows.len(), result.rest), (500, Rest::More));
        assert_eq!(f.db.tx_state(), TxState::None);
        assert_eq!(f.scalar("select 1").await, number(1));
    });
}

#[test]
fn empty_result_has_columns_and_types() {
    let url = server!();
    smol::block_on(async {
        let mut f = open(&url).await;
        let result = f.result("select 1::int4 as a, ''::text as b limit 0").await;
        assert!(result.rows.is_empty());
        let columns: Vec<_> = result
            .columns
            .iter()
            .map(|c| (c.name.as_str(), c.type_name.as_deref().unwrap(), c.numeric))
            .collect();
        assert_eq!(columns, [("a", "INT4", true), ("b", "TEXT", false)]);
    });
}

#[test]
fn returning_runs_once_and_keeps_all() {
    let url = server!();
    smol::block_on(async {
        let mut f = open(&url).await;
        f.run("create temp table t (n int)").await;
        let result = f
            .result("insert into t select generate_series(1, 2000) returning n")
            .await;
        assert!(!result.replayable);
        assert_eq!(result.rows.len(), 500);
        let Rest::Spooled { total, ref file } = result.rest else {
            panic!("{:?}", result.rest);
        };
        assert_eq!(total, 2000);
        assert_eq!(file.read().unwrap().count(), 1500);
        assert_eq!(f.scalar("select count(*) from t").await, number(2000));
        assert_eq!(f.tmp.path().read_dir().unwrap().count(), 1);
    });
}

#[test]
fn export_reads_everything() {
    let url = server!();
    smol::block_on(async {
        let mut f = open(&url).await;
        let lines = f.export("select generate_series(1, 2500) n").await.unwrap();
        assert_eq!((lines.len(), lines[0].as_str()), (2501, "n"));
        assert_eq!(lines[2500], "2500");
        assert_eq!(f.db.tx_state(), TxState::None);
        let e = f
            .export("select 1/(1500 - n) from generate_series(1, 2000) n")
            .await
            .unwrap_err();
        assert_eq!(e.code.as_deref(), Some("22012"), "{e:?}");
        assert_eq!(f.db.tx_state(), TxState::None);
        assert_eq!(f.scalar("select 1").await, number(1));
        let e = f.export("create temp table x (a int)").await.unwrap_err();
        assert_eq!(e.message, "This query can't be run again");
    });
}

struct FullDisk;

impl std::io::Write for FullDisk {
    fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
        Err(std::io::Error::other("the disk is full"))
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn a_failing_sink_leaves_no_cursor() {
    let url = server!();
    smol::block_on(async {
        let mut f = open(&url).await;
        for begin in [false, true] {
            if begin {
                f.run("begin").await;
            }
            let e =
                f.db.export(
                    "select generate_series(1, 10)",
                    &mut CsvSink::new(FullDisk),
                    &AtomicU64::new(0),
                )
                .await
                .unwrap_err();
            assert_eq!(e.kind, ErrorKind::Io, "{e:?}");
            assert_eq!(f.scalar("select 1").await, number(1));
        }
        assert_eq!(f.db.tx_state(), TxState::Open);
    });
}

#[test]
fn cursor_inside_user_transaction() {
    let url = server!();
    smol::block_on(async {
        let mut f = open(&url).await;
        f.run("create temp table t (n int)").await;
        assert_eq!(f.run("begin").await.tx, TxState::Open);
        f.run("insert into t select generate_series(1, 600)").await;
        let report = f.run("select n from t").await;
        assert_eq!(report.tx, TxState::Open);
        let Outcome::Rows(result) = report.outcome else {
            panic!("no rows");
        };
        assert_eq!((result.rows.len(), result.rest), (500, Rest::More));
        assert_eq!(f.export("select n from t").await.unwrap().len(), 601);
        assert_eq!(f.db.tx_state(), TxState::Open);
        assert_eq!(f.run("rollback").await.tx, TxState::None);
        assert_eq!(f.scalar("select count(*) from t").await, number(0));
    });
}

#[test]
fn error_inside_cursor_leaves_connection_clean() {
    let url = server!();
    smol::block_on(async {
        let mut f = open(&url).await;
        let e = f
            .fail("select 1/(300 - n) from generate_series(1, 1000) n")
            .await;
        assert_eq!(e.kind, ErrorKind::Query, "{e:?}");
        assert_eq!(e.code.as_deref(), Some("22012"));
        assert_eq!(f.db.tx_state(), TxState::None);
        assert_eq!(f.scalar("select 1").await, number(1));
    });
}

#[test]
fn error_position_is_a_byte_offset() {
    let url = server!();
    smol::block_on(async {
        let mut f = open(&url).await;
        for sql in [
            "select 'שלום', nope",
            "select '🎉' as a, nope from pg_class",
            "insert into nope values (1)",
        ] {
            let e = f.fail(sql).await;
            assert_eq!(e.position, sql.find("nope"), "{sql}: {e:?}");
        }
        assert_eq!(f.fail("select (").await.position, Some("select (".len()));
    });
}

#[test]
fn failed_transaction_state() {
    let url = server!();
    smol::block_on(async {
        let mut f = open(&url).await;
        f.run("begin").await;
        assert_eq!(f.db.tx_state(), TxState::Open);
        f.fail("select nope").await;
        assert_eq!(f.db.tx_state(), TxState::Failed);
        assert_eq!(f.fail("select 1").await.code.as_deref(), Some("25P02"));
        assert_eq!(f.db.tx_state(), TxState::Failed);
        assert_eq!(f.run("rollback").await.tx, TxState::None);
        assert_eq!(f.scalar("select 1").await, number(1));
    });
}

#[test]
fn a_prepare_error_in_a_transaction_is_not_hidden() {
    let url = server!();
    smol::block_on(async {
        let mut f = open(&url).await;
        f.run("begin").await;
        // Code 0A000, the same as for a statement that can't be prepared.
        let e = f.fail("select count(*) from pg_class for update").await;
        assert_eq!(e.code.as_deref(), Some("0A000"), "{e:?}");
        assert_eq!(f.db.tx_state(), TxState::Failed);
    });
}

#[test]
fn statements_without_rows() {
    let url = server!();
    smol::block_on(async {
        let mut f = open(&url).await;
        let report = f.run("create temp table t (n int)").await;
        assert_eq!(report.outcome, Outcome::Done);
        assert!(report.changes_schema);
        f.run("insert into t values (1), (2)").await;
        assert_eq!(
            f.run("update t set n = 3").await.outcome,
            Outcome::Affected(2)
        );
        assert_eq!(f.run("delete from t").await.outcome, Outcome::Affected(2));
        assert_eq!(
            f.result("explain select 1").await.columns[0].name,
            "QUERY PLAN"
        );
        assert_eq!(f.result("show server_version").await.rows.len(), 1);
    });
}

#[test]
fn drop_database_like_statements_run_outside_a_transaction() {
    let url = server!();
    smol::block_on(async {
        let mut f = open(&url).await;
        f.run("create temp table t (n int)").await;
        assert_eq!(f.run("vacuum t").await.outcome, Outcome::Done);
    });
}

#[test]
fn read_only_refuses_writes() {
    let url = server!();
    smol::block_on(async {
        let mut f = open_with(&url, |pg| pg.read_only = true).await;
        let e = f.fail("create table trlui_never (n int)").await;
        assert_eq!(e.code.as_deref(), Some("25006"), "{e:?}");
        assert_eq!(f.scalar("select 1").await, number(1));
    });
}

#[test]
fn a_nul_character_is_refused() {
    let url = server!();
    smol::block_on(async {
        let mut f = open(&url).await;
        let e = f.fail("select 1\0").await;
        assert_eq!(e.message, "The query contains a NUL character");
        assert_eq!(f.scalar("select 1").await, number(1));
    });
}

#[test]
fn copy_through_the_client_does_not_hang() {
    let url = server!();
    smol::block_on(async {
        for sql in ["copy t from stdin", "copy t to stdout"] {
            let mut f = open(&url).await;
            f.run("create temp table t (n int)").await;
            f.run("insert into t values (1)").await;
            let copy = async { Some(f.db.run(sql).await) };
            let timeout = async {
                smol::Timer::after(Duration::from_secs(5)).await;
                None
            };
            let result = smol::future::or(copy, timeout)
                .await
                .unwrap_or_else(|| panic!("{sql} hangs"));
            let e = result.unwrap_err();
            assert_eq!(
                e.message, "COPY with STDIN or STDOUT isn't supported",
                "{sql}"
            );
            assert_eq!(f.scalar("select 1").await, number(1));
        }
    });
}

/// Cancel 200 ms after `query` starts; how long it then took to end.
async fn cancel_after<T>(
    canceller: trlui_db::driver::Canceller,
    query: impl Future<Output = T>,
) -> (T, Duration) {
    let cancel = async {
        smol::Timer::after(Duration::from_millis(200)).await;
        let sent = Instant::now();
        canceller.cancel().await.unwrap();
        sent
    };
    let timeout = async {
        smol::Timer::after(Duration::from_secs(10)).await;
        panic!("the query never ended")
    };
    let (result, sent) = smol::future::or(smol::future::zip(query, cancel), timeout).await;
    (result, sent.elapsed())
}

#[test]
fn cancel_stops_pg_sleep() {
    let url = server!();
    smol::block_on(async {
        let mut f = open(&url).await;
        for sql in [
            "select pg_sleep(30)",
            "do $$ begin perform pg_sleep(30); end $$",
        ] {
            let canceller = f.db.canceller();
            let (result, took) = cancel_after(canceller, f.db.run(sql)).await;
            assert_eq!(result.unwrap_err().kind, ErrorKind::Cancelled, "{sql}");
            assert!(took < Duration::from_secs(1), "{sql}: {took:?}");
            assert_eq!(f.db.tx_state(), TxState::None);
            assert_eq!(f.scalar("select 1").await, number(1));
        }
    });
}

#[test]
fn cancel_stops_an_endless_export() {
    let url = server!();
    smol::block_on(async {
        let mut f = open(&url).await;
        let canceller = f.db.canceller();
        let mut sink = CsvSink::new(std::io::sink());
        let progress = AtomicU64::new(0);
        let export = f.db.export(
            "select generate_series(1, 100000000000)",
            &mut sink,
            &progress,
        );
        let (result, took) = cancel_after(canceller, export).await;
        assert_eq!(result.unwrap_err().kind, ErrorKind::Cancelled);
        assert!(took < Duration::from_secs(1), "{took:?}");
        assert_eq!(f.db.tx_state(), TxState::None);
        assert_eq!(f.scalar("select 1").await, number(1));
    });
}

#[test]
fn late_cancel_does_not_hit_the_next_query() {
    let url = server!();
    smol::block_on(async {
        let mut f = open(&url).await;
        let canceller = f.db.canceller();
        for _ in 0..20 {
            f.run("select 1").await;
            canceller.cancel().await.unwrap();
            assert_eq!(f.scalar("select 2").await, number(2));
        }
        // A cancel that is on its way while the query finishes.
        for wait in 0..20 {
            let cancel = async {
                smol::Timer::after(Duration::from_millis(wait)).await;
                canceller.cancel().await.unwrap();
            };
            let query = f.db.run("select pg_sleep(0.01)");
            let (result, ()) = smol::future::zip(query, cancel).await;
            if let Err(e) = result {
                assert_eq!(e.kind, ErrorKind::Cancelled, "{e:?}");
            }
            assert_eq!(f.scalar("select 2").await, number(2), "after {wait} ms");
        }
    });
}

#[test]
fn cancel_in_user_transaction_marks_it_failed() {
    let url = server!();
    smol::block_on(async {
        let mut f = open(&url).await;
        f.run("begin").await;
        let canceller = f.db.canceller();
        let (result, _) = cancel_after(canceller, f.db.run("select pg_sleep(30)")).await;
        assert_eq!(result.unwrap_err().kind, ErrorKind::Cancelled);
        assert_eq!(f.db.tx_state(), TxState::Failed);
        assert_eq!(f.run("rollback").await.tx, TxState::None);
    });
}

#[test]
fn terminated_backend_is_connection_lost() {
    let url = server!();
    smol::block_on(async {
        for during in [false, true] {
            let mut f = open(&url).await;
            let mut other = raw_connection(&url).await;
            let Cell::Number(pid) = f.scalar("select pg_backend_pid()").await else {
                panic!("no PID");
            };
            let kill = format!("select pg_terminate_backend({pid}, 5000)");
            let e = if during {
                let terminate = async {
                    smol::Timer::after(Duration::from_millis(200)).await;
                    rows(&mut other, &kill).await;
                };
                let query = f.db.run("select pg_sleep(30)");
                let (result, ()) = smol::future::zip(query, terminate).await;
                result.unwrap_err()
            } else {
                rows(&mut other, &kill).await;
                f.fail("select 1").await
            };
            assert_eq!(e.kind, ErrorKind::ConnectionLost, "{during}: {e:?}");
        }
    });
}
