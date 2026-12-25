//! SQLite driver tests on temporary files.

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use trlui_core::ids::ConnectionId;
use trlui_db::driver::Database;
use trlui_db::export::{CsvSink, write_result};
use trlui_db::model::{
    Cell, ConnectionConfig, DbError, ErrorKind, Outcome, Rest, ResultSet, RunReport, SqliteConfig,
    TableKind, Target, TxState,
};

const ENDLESS: &str =
    "with recursive x(n) as (select 1 union all select n+1 from x) select count(*) from x";

fn numbers(n: u32) -> String {
    format!(
        "with recursive x(n) as (select 1 union all select n+1 from x where n < {n}) select n from x"
    )
}

fn config(path: &Path, change: impl FnOnce(&mut SqliteConfig)) -> ConnectionConfig {
    let mut lite = SqliteConfig {
        path: path.to_path_buf(),
        create_if_missing: true,
        ..Default::default()
    };
    change(&mut lite);
    ConnectionConfig {
        id: ConnectionId::new(),
        name: "test".into(),
        caret: 0,
        scroll_line: 0,
        target: Target::Sqlite(lite),
    }
}

struct Fixture {
    dir: tempfile::TempDir,
    db: Database,
}

impl Fixture {
    fn file(&self) -> std::path::PathBuf {
        self.dir.path().join("test.sqlite")
    }

    async fn second(&self, change: impl FnOnce(&mut SqliteConfig)) -> Database {
        Database::connect(&config(&self.file(), change), self.dir.path().join("tmp"))
            .await
            .unwrap()
            .0
    }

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

    async fn rows(&mut self, sql: &str) -> ResultSet {
        match self.run(sql).await.outcome {
            Outcome::Rows(result) => result,
            other => panic!("{sql}: {other:?}"),
        }
    }

    async fn scalar(&mut self, sql: &str) -> Cell {
        self.rows(sql).await.rows.remove(0).remove(0)
    }

    /// Cancel whatever runs next after 100 ms.
    fn cancel_soon(&self) -> smol::Task<()> {
        let canceller = self.db.canceller();
        smol::spawn(async move {
            smol::Timer::after(Duration::from_millis(100)).await;
            canceller.cancel().await.unwrap();
        })
    }
}

async fn open() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("test.sqlite");
    let (db, info) = Database::connect(&config(&file, |_| {}), dir.path().join("tmp"))
        .await
        .unwrap();
    assert!(info.version.starts_with("SQLite 3."), "{}", info.version);
    Fixture { dir, db }
}

fn number(n: &str) -> Cell {
    Cell::Number(n.into())
}

#[test]
fn all_value_types() {
    smol::block_on(async {
        let mut f = open().await;
        f.run("create table t(i integer, r real, s text, b blob, n text)")
            .await;
        f.run("insert into t values (-9223372036854775808, 2.0, 'שלום', x'00ff', null)")
            .await;
        let result = f.rows("select *, 1+1, null from t").await;
        assert_eq!(
            result.rows,
            [vec![
                number("-9223372036854775808"),
                number("2.0"),
                Cell::Text("שלום".into()),
                Cell::Binary(vec![0, 255]),
                Cell::Null,
                number("2"),
                Cell::Null,
            ]]
        );
        let types: Vec<_> = result
            .columns
            .iter()
            .map(|c| (c.type_name.as_deref(), c.numeric))
            .collect();
        assert_eq!(
            types,
            [
                (Some("INTEGER"), true),
                (Some("REAL"), true),
                (Some("TEXT"), false),
                (Some("BLOB"), false),
                (Some("TEXT"), false),
                (Some("INTEGER"), true),
                (None, false),
            ]
        );
        assert_eq!(result.sql, "select *, 1+1, null from t");
        assert!(result.replayable);
    });
}

#[test]
fn empty_result_has_columns() {
    smol::block_on(async {
        let mut f = open().await;
        f.run("create table t(id integer, a text)").await;
        let result = f.rows("select id, a from t where 0").await;
        let names: Vec<_> = result.columns.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["id", "a"]);
        assert!(result.rows.is_empty());
        assert_eq!(result.rest, Rest::None);
    });
}

#[test]
fn columns_follow_a_schema_change() {
    smol::block_on(async {
        let mut f = open().await;
        f.run("create table t(a)").await;
        assert_eq!(f.rows("select * from t").await.columns.len(), 1);
        f.run("alter table t add b").await;
        f.run("insert into t values (1, 2)").await;
        let result = f.rows("select * from t").await;
        assert_eq!(result.columns.len(), 2);
        assert_eq!(result.rows, [vec![number("1"), number("2")]]);
    });
}

#[test]
fn limit_is_500() {
    smol::block_on(async {
        let mut f = open().await;
        let result = f.rows(&numbers(501)).await;
        assert_eq!((result.rows.len(), result.rest), (500, Rest::More));
        let result = f.rows(&numbers(500)).await;
        assert_eq!((result.rows.len(), result.rest), (500, Rest::None));
        // Stopping early leaves the connection usable.
        assert_eq!(f.scalar("select 1").await, number("1"));
    });
}

#[test]
fn returning_runs_once_and_keeps_all() {
    smol::block_on(async {
        let mut f = open().await;
        f.run("create table t(id integer primary key, a)").await;
        let result = f
            .rows(&format!("insert into t(a) {} returning id", numbers(2000)))
            .await;
        assert!(!result.replayable);
        assert_eq!(result.rows.len(), 500);
        assert!(matches!(result.rest, Rest::Spooled { total: 2000, .. }));
        let mut out = Vec::new();
        assert_eq!(
            write_result(&result, &mut CsvSink::new(&mut out)).unwrap(),
            2000
        );
        assert_eq!(f.scalar("select count(*) from t").await, number("2000"));
        drop(result);
        assert_eq!(f.dir.path().join("tmp").read_dir().unwrap().count(), 0);
    });
}

#[test]
fn export_reads_everything() {
    smol::block_on(async {
        let mut f = open().await;
        let mut out = Vec::new();
        let progress = AtomicU64::new(0);
        let written =
            f.db.export(&numbers(2000), &mut CsvSink::new(&mut out), &progress)
                .await
                .unwrap();
        assert_eq!((written, progress.load(Ordering::Relaxed)), (2000, 2000));
        assert_eq!(String::from_utf8(out).unwrap().lines().count(), 2001);
    });
}

#[test]
fn export_never_repeats_a_change() {
    smol::block_on(async {
        let mut f = open().await;
        f.run("create table t(a)").await;
        let mut out = Vec::new();
        let sql = "insert into t values (1) returning a";
        let result =
            f.db.export(sql, &mut CsvSink::new(&mut out), &AtomicU64::new(0))
                .await;
        assert_eq!(result.unwrap_err().kind, ErrorKind::Query);
        assert_eq!(f.scalar("select count(*) from t").await, number("0"));
    });
}

#[test]
fn export_can_be_cancelled() {
    smol::block_on(async {
        let mut f = open().await;
        let cancel = f.cancel_soon();
        let endless =
            "with recursive x(n) as (select 1 union all select n+1 from x) select n from x";
        let error =
            f.db.export(
                endless,
                &mut CsvSink::new(std::io::sink()),
                &AtomicU64::new(0),
            )
            .await
            .unwrap_err();
        cancel.await;
        assert_eq!(error.kind, ErrorKind::Cancelled);
        assert_eq!(f.scalar("select 1").await, number("1"));
    });
}

#[test]
fn cancel_stops_an_endless_query() {
    smol::block_on(async {
        let mut f = open().await;
        let started = Instant::now();
        let cancel = f.cancel_soon();
        let error = f.fail(ENDLESS).await;
        cancel.await;
        assert_eq!(error.kind, ErrorKind::Cancelled);
        assert!(started.elapsed() < Duration::from_millis(1100));
        assert_eq!(f.scalar("select 1").await, number("1"));
    });
}

#[test]
fn late_cancel_does_not_hit_the_next_query() {
    smol::block_on(async {
        let mut f = open().await;
        f.db.canceller().cancel().await.unwrap();
        let count = format!("select count(*) from ({})", numbers(100_000));
        assert_eq!(f.scalar(&count).await, number("100000"));
    });
}

#[test]
fn affected_and_done() {
    smol::block_on(async {
        let mut f = open().await;
        let report = f.run("create table t(a)").await;
        assert_eq!(report.outcome, Outcome::Done);
        assert!(report.changes_schema);
        let report = f.run("insert into t values (1), (2), (3)").await;
        assert_eq!(report.outcome, Outcome::Affected(3));
        let report = f.run("update t set a = a + 1").await;
        assert_eq!(report.outcome, Outcome::Affected(3));
        assert!(!report.changes_schema);
        assert_eq!(
            f.run("delete from t where 0").await.outcome,
            Outcome::Affected(0)
        );
    });
}

#[test]
fn errors_carry_message_and_code() {
    smol::block_on(async {
        let mut f = open().await;
        let error = f.fail("select * from nope").await;
        assert_eq!(error.kind, ErrorKind::Query);
        assert_eq!(error.message, "no such table: nope");
        assert_eq!(error.code.as_deref(), Some("1"));
        assert_eq!(error.position, None);
    });
}

#[test]
fn transactions() {
    smol::block_on(async {
        let mut f = open().await;
        assert_eq!(f.run("select 1").await.tx, TxState::None);
        assert_eq!(f.run("begin").await.tx, TxState::Open);
        f.fail("begin").await;
        assert_eq!(f.db.tx_state(), TxState::Open);
        assert_eq!(f.run("select 1").await.tx, TxState::Open);
        assert_eq!(f.run("rollback").await.tx, TxState::None);
        f.fail("commit").await;
        assert_eq!(f.db.tx_state(), TxState::None);
    });
}

#[test]
fn an_error_that_ends_the_transaction_is_noticed() {
    smol::block_on(async {
        let mut f = open().await;
        f.run("create table t(a unique on conflict rollback)").await;
        f.run("begin").await;
        f.run("insert into t values (1)").await;
        f.fail("insert into t values (1)").await;
        assert_eq!(f.db.tx_state(), TxState::None);

        // Interrupting a write rolls the whole transaction back.
        f.run("begin").await;
        let cancel = f.cancel_soon();
        let endless = "insert into t with recursive x(n) as (select 1 union all select n+1 from x) select n from x";
        assert_eq!(f.fail(endless).await.kind, ErrorKind::Cancelled);
        cancel.await;
        assert_eq!(f.db.tx_state(), TxState::None);
    });
}

#[test]
fn read_only_refuses_writes() {
    smol::block_on(async {
        let mut f = open().await;
        f.run("create table t(a)").await;
        let mut reader = f.second(|c| c.read_only = true).await;
        let error = reader.run("insert into t values (1)").await.unwrap_err();
        assert_eq!(error.kind, ErrorKind::Query);
        assert!(error.message.contains("readonly"), "{error}");
        reader.close().await;
    });
}

#[test]
fn missing_file_is_an_error() {
    smol::block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("absent.sqlite");
        let config = config(&file, |c| c.create_if_missing = false);
        let error = Database::connect(&config, dir.path().to_path_buf())
            .await
            .map(|_| ())
            .unwrap_err();
        assert_eq!(error.kind, ErrorKind::Connect);
        assert!(
            error.message.starts_with("The file doesn't exist: "),
            "{error}"
        );
        assert!(!file.exists());
    });
}

#[test]
fn not_a_database_is_an_error() {
    smol::block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("notes.txt");
        std::fs::write(
            &file,
            "just some text, long enough to not look like a database ".repeat(20),
        )
        .unwrap();
        let error = Database::connect(&config(&file, |_| {}), dir.path().to_path_buf())
            .await
            .map(|_| ())
            .unwrap_err();
        assert_eq!(error.kind, ErrorKind::Connect);
    });
}

#[test]
fn locked_file_times_out() {
    smol::block_on(async {
        let mut f = open().await;
        f.run("create table t(a)").await;
        let mut other = f.second(|c| c.busy_timeout_secs = 1).await;
        f.run("begin exclusive").await;
        let started = Instant::now();
        let error = other.run("select * from t").await.unwrap_err();
        assert_eq!(error.kind, ErrorKind::Query);
        assert!(error.message.contains("locked"), "{error}");
        assert!(started.elapsed() < Duration::from_secs(3));
    });
}

#[test]
fn test_never_creates_a_file() {
    smol::block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("new.sqlite");
        let info = Database::test(&config(&file, |_| {})).await.unwrap();
        assert!(info.version.starts_with("SQLite 3."));
        assert_eq!(dir.path().read_dir().unwrap().count(), 0);

        let off = config(&file, |c| c.create_if_missing = false);
        assert!(Database::test(&off).await.is_err());
        let no_folder = config(&dir.path().join("no/new.sqlite"), |_| {});
        assert!(Database::test(&no_folder).await.is_err());
        assert_eq!(dir.path().read_dir().unwrap().count(), 0);

        std::fs::write(&file, "").unwrap();
        Database::test(&off).await.unwrap();
    });
}

#[test]
fn invalid_utf8_text_becomes_binary() {
    smol::block_on(async {
        let mut f = open().await;
        assert_eq!(
            f.scalar("select cast(x'ff' as text)").await,
            Cell::Binary(vec![0xff])
        );
    });
}

#[test]
fn schema_lists_tables_views_columns_and_keys() {
    smol::block_on(async {
        let mut f = open().await;
        for sql in [
            "create table customers(id integer primary key, name text)",
            "create table orders(id integer, customer_id integer references customers, total real,
                double real generated always as (total * 2))",
            "create table \"we\"\"ird\"(x)",
            "create view v as select name from customers",
            "create table gone(a)",
            "create view broken as select a from gone",
            "drop table gone",
            "create temp table scratch(y)",
            "attach database ':memory:' as \"x\"\"y\"",
            "create table \"x\"\"y\".extra(z)",
        ] {
            f.run(sql).await;
        }
        let schema = f.db.load_schema().await.unwrap();
        assert!(!schema.truncated);
        assert_eq!(schema.schemas, ["main", "temp", "x\"y"]);
        let find = |name: &str| schema.tables.iter().find(|t| t.name == name).unwrap();
        let columns = |name: &str| {
            find(name)
                .columns
                .iter()
                .map(|c| format!("{} {}", c.name, c.type_name))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            columns("orders"),
            [
                "id INTEGER",
                "customer_id INTEGER",
                "total REAL",
                "double REAL"
            ]
        );
        assert_eq!(columns("we\"ird"), ["x "]);
        assert_eq!(columns("v"), ["name TEXT"]);
        assert!(columns("broken").is_empty());
        assert_eq!(find("v").kind, TableKind::View);
        assert_eq!(find("orders").kind, TableKind::Table);
        assert!(find("orders").visible && find("scratch").visible);
        assert!(!find("extra").visible);
        assert_eq!(find("extra").schema.as_deref(), Some("x\"y"));
        let key = &find("orders").foreign_keys[0];
        assert_eq!(key.columns, ["customer_id"]);
        assert_eq!(key.ref_table, "customers");
        assert_eq!(key.ref_columns, ["id"]);
        assert_eq!(key.ref_schema.as_deref(), Some("main"));
    });
}

#[test]
fn postgres_is_not_available_yet() {
    smol::block_on(async {
        let mut config = config(Path::new("x"), |_| {});
        config.target = Target::Postgres(Default::default());
        let error = Database::test(&config).await.unwrap_err();
        assert_eq!(error.kind, ErrorKind::Connect);
        assert_eq!(
            error.message,
            "PostgreSQL support isn't available in this build"
        );
    });
}

#[test]
fn a_nul_character_is_refused_not_hung_on() {
    smol::block_on(async {
        let mut f = open().await;
        let timeout = async {
            smol::Timer::after(Duration::from_secs(5)).await;
            panic!("the query never ended");
        };
        smol::future::or(
            async {
                let error = f.fail("select 1\0").await;
                assert_eq!(error.kind, ErrorKind::Query);
                let mut out = CsvSink::new(std::io::sink());
                let export =
                    f.db.export("select 1\0", &mut out, &AtomicU64::new(0))
                        .await;
                assert_eq!(export.unwrap_err().kind, ErrorKind::Query);
                assert_eq!(f.scalar("select 1").await, number("1"));
            },
            timeout,
        )
        .await;
    });
}
