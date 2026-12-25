//! PostgreSQL tests. They need `TRLUI_TEST_POSTGRES_URL`, from
//! `scripts/test-postgres.sh`; without it each one says it was skipped.

use std::path::PathBuf;
use std::str::FromStr;
use std::time::{Duration, Instant};

use sqlx::postgres::{PgConnectOptions, PgRow, PgValueFormat};
use sqlx::{AssertSqlSafe, ConnectOptions, Executor, PgConnection, Row, TypeInfo, ValueRef};
use trlui_core::ids::ConnectionId;
use trlui_db::driver::Database;
use trlui_db::model::{
    ConnectionConfig, DbError, ErrorKind, Password, PostgresConfig, ServerInfo, SslMode, Target,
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
            "1", "1.10", "NaN", "t", r#"{"a": 1}"#, "{1,2}", r"\x00ff", "sad",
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
        assert_eq!(e.message, format!("No answer from 127.0.0.1:{port} after 1 s"));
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
