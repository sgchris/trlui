//! PostgreSQL tests. They need `TRLUI_TEST_POSTGRES_URL`, from
//! `scripts/test-postgres.sh`; without it each one says it was skipped.

use std::str::FromStr;
use std::time::{Duration, Instant};

use sqlx::postgres::{PgConnectOptions, PgRow, PgValueFormat};
use sqlx::{AssertSqlSafe, ConnectOptions, Executor, PgConnection, Row, TypeInfo, ValueRef};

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
