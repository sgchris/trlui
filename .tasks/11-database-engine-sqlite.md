# Task 11: Database Engine and SQLite Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan step by step. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A headless, tested crate `trlui-db` that splits SQL text, picks the query at the caret, stores connections, and connects to, runs, stops and exports from SQLite.

**Architecture:** SQL text handling is pure functions over byte ranges: text → blocks (blank lines) → tokens → statements. Drivers sit behind one `Database` type with an enum inside, so the UI never knows which database it talks to. Row limits, spooling and export are shared by all drivers.

**Tech Stack:** Rust 1.100 / edition 2024, `sqlx` 0.9.1 on `smol`, `serde`, `ulid` (through `trlui-core`).

**Spec:** [`trlui_database_client_specification.md`](../.foundation/trlui_database_client_specification.md) §2, §4.3, §6, §7.4, §8.4, §8.5, §11, §14. "Spec §N" below means this file.

**Depends on:** nothing. **Unblocks:** 12 and 13 (which can run in parallel), then 14.

## Global Constraints

- `trlui-db` depends on `trlui-core` and never on `gpui`, `gpui-component`, `alacritty_terminal` or `tokio`. `trlui-core` and `trlui-cli` don't depend on `trlui-db`.
- `sqlx = { version = "0.9.1", default-features = false, features = ["runtime-smol", "tls-rustls-ring-native-roots", "sqlite", "postgres"] }`, `futures-util = "0.3"`, `url = "2"` in `[workspace.dependencies]`. No `keyring`, no `csv`.
- Display limit `ROW_LIMIT = 500`. Memory limit `MEMORY_LIMIT = 200 * 1024 * 1024` bytes of values.
- A blank line (only whitespace) **always** ends a query, even inside a string, comment or function body.
- Passwords are plain text in `databases.json` and appear nowhere else: not in logs, errors or `Debug`. Query text and results are never logged. Every `sqlx` connection uses `.disable_statement_logging()`, because `sqlx` logs statements by default.
- Files under `~/.trlui/` are found only through `TrluiPaths`; tests use `TrluiPaths::from_base(tempdir)`.
- All ranges are **byte** ranges into the original text and always on `char` boundaries.
- No `unsafe`. Errors use `thiserror`.
- One commit per task below, on the current branch, Conventional Commits. This plan has no user-visible feature, so **no version bump and no reinstall**.

## Files

| File | Responsibility |
| :--- | :--- |
| `Cargo.toml`, `crates/trlui-db/Cargo.toml` | Workspace member, dependencies |
| `crates/trlui-core/src/ids.rs` | `ConnectionId` (`db_` prefix), using the existing `prefixed_id!` macro |
| `crates/trlui-core/src/paths.rs` | `databases_path`, `queries_dir`, `query_path`, `db_tmp_dir` |
| `crates/trlui-db/src/sql/lexer.rs` | Blocks and tokens |
| `crates/trlui-db/src/sql/keywords.rs` | Keyword and built-in function lists per dialect |
| `crates/trlui-db/src/sql/statements.rs` | Splitting, query at caret |
| `crates/trlui-db/src/sql/classify.rs` | Replayable, destructive, schema-changing |
| `crates/trlui-db/src/sql/highlight.rs` | Colour kinds |
| `crates/trlui-db/src/model.rs` | Connection, cell, result, schema and error types |
| `crates/trlui-db/src/store.rs` | `databases.json`, query files |
| `crates/trlui-db/src/collect.rs`, `spool.rs` | Row limit and overflow file |
| `crates/trlui-db/src/export.rs`, `json.rs` | CSV and JSON writers, `.part` files |
| `crates/trlui-db/src/driver/mod.rs`, `sqlite.rs` | `Database`, SQLite |
| `crates/trlui-db/tests/sqlite_tests.rs` | Driver tests on temporary files |

## Facts verified on 2026-12-25 (don't re-derive)

- The `sqlx` features above bring in no `tokio`.
- `sqlx::raw_sql(sql).fetch(&mut conn)` gives a stream; dropping it after N rows leaves the connection usable at once.
- `raw_sql` needs a `SqlSafeStr`. For run-time text, wrap it: `sqlx::raw_sql(sqlx::AssertSqlSafe(text))`.
- `conn.prepare(sql).await?.columns()` (traits `Executor`, `Statement`) names the columns even when there are no rows. An expression's declared type is `NULL`; use the type of the first non-null value, from `row.try_get_raw(i)?.type_info().name()`: `INTEGER`, `REAL`, `TEXT`, `BLOB`, `NULL`.
- `conn.lock_handle().await?.set_progress_handler(1000, move || !flag.load(Relaxed))` stops an endless query. The error has SQLite code `9` ("interrupted").
- `is_in_transaction()` stays `false` after a `BEGIN` sent as SQL. Don't use it.

## Review Focus

1. **Text that isn't ASCII** (Hebrew, emoji, CRLF line ends) before the caret: ranges stay on character boundaries and the right query runs. Test: `non_ascii_and_crlf` (Task 3).
2. **SQLite text that isn't valid UTF-8:** shown as binary, and the query doesn't fail. Test: `invalid_utf8_text_becomes_binary` (Task 9).
3. **A query edited into something destructive by a comment** (`DELETE FROM t -- WHERE id = 1`): still destructive. Test: `where_in_comment_does_not_count` (Task 4).
4. **Disk full or folder not writable while spooling:** the statement completes, and the result says the download would be incomplete. Test: `spool_failure_is_reported_not_fatal` (Task 7).
5. **Export over an existing file, then failure:** the old file is untouched. Test: `dropped_part_file_keeps_existing` (Task 8).

---

### Task 1: Crate, IDs and paths

**Files:** Create `crates/trlui-db/{Cargo.toml,src/lib.rs}`. Modify root `Cargo.toml`, `crates/trlui-core/src/ids.rs`, `crates/trlui-core/src/paths.rs`.

**Interfaces — Produces:**
```rust
// trlui-core
prefixed_id!(ConnectionId, "db_");
impl TrluiPaths {
    pub fn databases_path(&self) -> PathBuf;              // <base>/databases.json
    pub fn queries_dir(&self) -> PathBuf;                 // <base>/queries
    pub fn query_path(&self, id: &ConnectionId) -> PathBuf; // <base>/queries/<id>.sql
    pub fn db_tmp_dir(&self) -> PathBuf;                  // <base>/tmp
}
// trlui-db/src/lib.rs
pub mod sql;   // more modules are added by their tasks
#[derive(Debug, Clone, Copy, PartialEq, Eq)] pub enum Dialect { Postgres, Sqlite }
```

- [x] **Step 1: Failing tests** in `ids.rs` and `paths.rs`:
```rust
#[test] fn connection_id_round_trips() {
    let id = ConnectionId::new();
    assert!(id.as_str().starts_with("db_"));
    assert_eq!(id.as_str().parse::<ConnectionId>().unwrap(), id);
}
#[test] fn database_paths() {
    let p = TrluiPaths::from_base("/x/.trlui".into());
    let id = ConnectionId::new();
    assert_eq!(p.databases_path(), Path::new("/x/.trlui/databases.json"));
    assert_eq!(p.query_path(&id), Path::new("/x/.trlui/queries").join(format!("{id}.sql")));
    assert_eq!(p.db_tmp_dir(), Path::new("/x/.trlui/tmp"));
}
```
- [x] **Step 2:** `cargo test -p trlui-core` fails to compile.
- [x] **Step 3:** Implement. Add the crate to `members`, the three new dependencies and `trlui-db = { path = "crates/trlui-db" }` to `[workspace.dependencies]`. `trlui-db` also uses `smol`, `serde`, `serde_json`, `thiserror`, `tracing`, `ulid`, `chrono`, and `tempfile` for tests.
- [x] **Step 4:** `cargo test -p trlui-core` passes. `cargo tree -p trlui-db -e normal | grep -i tokio` prints nothing.
- [x] **Step 5:** Commit `feat(db): add the trlui-db crate, connection ids and paths`.

### Task 2: Lexer

**Files:** Create `sql/mod.rs`, `sql/lexer.rs`, `sql/keywords.rs`.

**Interfaces — Produces:**
```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenKind { Word, QuotedIdent, Str, Number, Param, LineComment, BlockComment, Op, Comma, Dot, LParen, RParen, Semicolon }
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token { pub kind: TokenKind, pub range: Range<usize> }
/// Runs of non-blank lines. Excludes the blank lines and the final line break.
pub fn blocks(text: &str) -> Vec<Range<usize>>;
/// Tokens of one block; whitespace is skipped. Ranges are absolute.
pub fn lex_block(text: &str, block: Range<usize>, dialect: Dialect) -> Vec<Token>;
impl Token { pub fn text<'a>(&self, src: &'a str) -> &'a str; pub fn is_word(&self, src: &str, upper: &str) -> bool; }
// keywords.rs — upper case, sorted, searched with binary_search
pub fn is_keyword(word: &str, d: Dialect) -> bool;   // any letter case
pub fn is_reserved(word: &str, d: Dialect) -> bool;  // must be quoted when used as a name
pub fn functions(d: Dialect) -> &'static [&'static str];
```
Lexing rules:
- `'…'` with `''` as an escape. PostgreSQL also: `E'…'` with backslash escapes, `$$…$$`, `$tag$…$tag$` (all `Str`), and `U&'…'`.
- `"…"` with `""` is `QuotedIdent`. SQLite also: `` `…` `` and `[…]`.
- `--` to end of line. `/* … */`, nesting in PostgreSQL only.
- `Param`: `$1` (PostgreSQL); `?`, `?1`, `:name`, `@name`, `$name` (SQLite). `::` in PostgreSQL is an `Op`.
- Words start with a letter, `_` or any non-ASCII character.
- An unclosed string, name or comment runs to the end of the block, never past it.

- [x] **Step 1: Failing tests**
```rust
fn kinds(s: &str, d: Dialect) -> Vec<(TokenKind, String)> { /* lex every block; collect (kind, text) */ }
#[test] fn blocks_split_on_blank_lines_only() {
    let t = "a\n-- note\nb\n  \t\nc\r\n\r\nd";
    let got: Vec<&str> = blocks(t).into_iter().map(|r| &t[r]).collect();
    assert_eq!(got, ["a\n-- note\nb", "c", "d"]);
    assert!(blocks("\n \n").is_empty());
}
#[test] fn comments_hide_quotes_and_semicolons() {
    assert_eq!(kinds("-- don't; stop\nx", Dialect::Sqlite),
        [(LineComment, "-- don't; stop".into()), (Word, "x".into())]);
}
#[test] fn strings_and_dollar_quotes() {
    assert_eq!(kinds("'it''s; ok'", Dialect::Sqlite), [(Str, "'it''s; ok'".into())]);
    assert_eq!(kinds(r"E'a\'b'", Dialect::Postgres), [(Str, r"E'a\'b'".into())]);
    assert_eq!(kinds("$f$ a; $$ b $f$", Dialect::Postgres), [(Str, "$f$ a; $$ b $f$".into())]);
}
#[test] fn block_comments_nest_only_in_postgres() {
    assert_eq!(kinds("/* a /* b */ c */", Dialect::Postgres).len(), 1);
    assert_eq!(kinds("/* a /* b */ c", Dialect::Sqlite)[1], (Word, "c".into()));
}
#[test] fn unclosed_quote_stops_at_the_blank_line() {
    let k = kinds("select 'oops\n\nselect 1", Dialect::Sqlite);
    assert_eq!(k.last().unwrap(), &(Number, "1".into()));
}
#[test] fn casts_and_params() {
    assert_eq!(kinds("a::int", Dialect::Postgres)[1], (Op, "::".into()));
    assert_eq!(kinds("$1", Dialect::Postgres), [(Param, "$1".into())]);
    assert_eq!(kinds(":id ?", Dialect::Sqlite), [(Param, ":id".into()), (Param, "?".into())]);
}
```
- [x] **Step 2:** `cargo test -p trlui-db lexer` fails.
- [x] **Step 3:** Implement. Keyword lists: the [SQLite keyword list](https://www.sqlite.org/lang_keywords.html) and the reserved and non-reserved PostgreSQL 17 keywords. Function lists: about 60 common ones per dialect (aggregates, string, date, math, JSON, window).
- [x] **Step 4:** Tests pass. Also add a test that both lists are sorted and upper case.
- [x] **Step 5:** Commit `feat(db): add the SQL lexer`.

### Task 3: Statements and the query at the caret

**Files:** Create `sql/statements.rs`.

**Interfaces — Consumes:** `blocks`, `lex_block`. **Produces:**
```rust
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Statement {
    pub span: Range<usize>, // with its comments and semicolon
    pub sql: Range<usize>,  // sent to the database: no final semicolon, no trailing comment after it
}
pub fn split(text: &str, d: Dialect) -> Vec<Statement>;
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AtCaret { Run(Statement), BetweenTwo, Nothing }
pub fn at_caret(text: &str, caret: usize, d: Dialect) -> AtCaret;
```
Rules are Spec §6.1 and §6.2, exactly. Points that are easy to miss:
- Semicolons don't split inside `CREATE [TEMP|TEMPORARY] TRIGGER … BEGIN … END` (SQLite) or `BEGIN ATOMIC … END` (PostgreSQL). Count nested `CASE … END`.
- A comment starting on the line where a statement ended belongs to that statement's `span`. Other comments belong to the next statement in the block. A block or tail with only comments produces no statement.
- Lone semicolons produce no statement.

- [x] **Step 1: Failing tests.** `run` places the caret at `|`, removes it, and returns the SQL text or `None`:
```rust
#[test] fn caret_table() {
    let cases: &[(&str, Option<&str>)] = &[
        ("SELECT 1; SEL|ECT 2;", Some("SELECT 2")),
        ("SELECT 1;| SELECT 2;", Some("SELECT 1")),
        ("SELECT 1;  |  SELECT 2;", Some("SELECT 1")),
        ("  | SELECT 1", Some("SELECT 1")),
        ("SELECT 1\n|\nSELECT 2", None),
        ("SELECT 1\n|\n\nSELECT 2", Some("SELECT 1")),
        ("\n|\nSELECT 2", Some("SELECT 2")),
        ("SELECT 1\n\n|\n\nSELECT 2", None),
        ("SELECT ';|'", Some("SELECT ';'")),
        ("-- newest| first\nSELECT 1", Some("-- newest first\nSELECT 1")),
        ("SELECT 1; -- no|te\nSELECT 2", Some("SELECT 1")),
        ("SELECT a,\n  b|\nFROM t\n\nSELECT 2", Some("SELECT a,\n  b\nFROM t")),
        ("-- only a comment|", None),
        ("-- only a comment\n|", None),
        ("|", None),
        ("|SELECT 1", Some("SELECT 1")),
        ("SELECT 1|", Some("SELECT 1")),
    ];
    for (t, want) in cases { assert_eq!(run(t).as_deref(), *want, "{t}"); }
}
#[test] fn between_two_is_reported() {
    assert_eq!(at_caret("SELECT 1\n\nSELECT 2", 9, Dialect::Sqlite), AtCaret::BetweenTwo);
}
#[test] fn last_query_on_the_line_above_first_on_the_line_below() {
    assert_eq!(run("SELECT 1; SELECT 2;\n|").as_deref(), Some("SELECT 2"));
    assert_eq!(run("|\nSELECT 1; SELECT 2;").as_deref(), Some("SELECT 1"));
}
#[test] fn trigger_bodies_stay_whole() {
    let t = "CREATE TRIGGER x AFTER INSERT ON t BEGIN UPDATE t SET a = CASE WHEN 1 THEN 2 END; DELETE FROM u; END; SELECT 1";
    assert_eq!(split(t, Dialect::Sqlite).len(), 2);
}
#[test] fn transaction_begin_is_not_a_body() {
    assert_eq!(split("BEGIN; SELECT 1; END;", Dialect::Sqlite).len(), 3);
}
#[test] fn non_ascii_and_crlf() {
    assert_eq!(run("SELECT 'שלום 🎉';\r\n\r\nSELECT |2").as_deref(), Some("SELECT 2"));
}
```
- [x] **Step 2:** Fails. **Step 3:** Implement. **Step 4:** `cargo test -p trlui-db statements` passes.
- [x] **Step 5:** Commit `feat(db): split text into queries and find the one at the caret`.

### Task 4: Classification and highlighting

**Files:** Create `sql/classify.rs`, `sql/highlight.rs`.

**Interfaces — Produces:**
```rust
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Destructive { Drop(String), Truncate(String), DeleteAll(String), UpdateAll(String) } // object name as typed
impl Destructive { pub fn question(&self) -> String; }
#[derive(Debug, Clone, Copy, PartialEq, Eq)] pub enum TxCommand { Begin, End }
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Class {
    pub replayable: bool, pub changes_data: bool, pub changes_schema: bool,
    pub destructive: Option<Destructive>, pub tx: Option<TxCommand>,
}
pub fn classify(sql: &str, d: Dialect) -> Class;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Highlight { Plain, Keyword, Function, Str, Number, Comment, QuotedIdent, Param, Operator }
/// Ordered, non-overlapping, covering `range` completely (gaps are Plain).
pub fn highlight(text: &str, range: Range<usize>, d: Dialect) -> Vec<(Range<usize>, Highlight)>;
```
- `replayable`: Spec §6.3. `changes_data`: the main verb is `INSERT`, `UPDATE`, `DELETE`, `MERGE` or `REPLACE`, including after `WITH`.
- `question()` texts, exactly: "This drops `orders`. Run it?", "This empties `orders`. Run it?", "This deletes every row in `orders`. Run it?", "This changes every row in `orders`. Run it?"
- `TxCommand::Begin`: `BEGIN`, `START TRANSACTION`. `End`: `COMMIT`, `END`, `ABORT`, `ROLLBACK`, but not `ROLLBACK TO`.
- A `Word` followed by `(` is a `Function` unless it is a keyword such as `IN` or `VALUES`; names in `functions(d)` count even without the parenthesis only if they aren't after a dot.

- [x] **Step 1: Failing tests**
```rust
#[test] fn replayable_table() {
    for (sql, want) in [("select 1", true), ("-- c\nSELECT 1", true), ("with a as (select 1) select * from a", true),
        ("values (1)", true), ("select 'delete'", true), ("select \"update\" from t", true),
        ("select * into x from t", false), ("select 1 for update", false),
        ("with d as (delete from t returning *) select * from d", false),
        ("insert into t select 1", false), ("explain select 1", false), ("pragma table_info(t)", false)] {
        assert_eq!(classify(sql, Dialect::Postgres).replayable, want, "{sql}");
    }
}
#[test] fn destructive_table() {
    let q = |s: &str| classify(s, Dialect::Postgres).destructive;
    assert_eq!(q("delete from orders"), Some(Destructive::DeleteAll("orders".into())));
    assert_eq!(q("delete from orders where id = 1"), None);
    assert_eq!(q("update public.t set a = (select b from c where c.id = 1)"), Some(Destructive::UpdateAll("public.t".into())));
    assert_eq!(q("drop table if exists \"My T\""), Some(Destructive::Drop("\"My T\"".into())));
    assert_eq!(q("truncate table t"), Some(Destructive::Truncate("t".into())));
    assert_eq!(q("with d as (delete from t returning *) select * from d where 1=1"), Some(Destructive::DeleteAll("t".into())));
    assert_eq!(q("alter table t drop column c"), Some(Destructive::Drop("c".into())));
    assert_eq!(q("insert into t values (1) on conflict (id) do update set a = 1"), None);
    assert_eq!(q("select 'drop table t'"), None);
}
#[test] fn where_in_comment_does_not_count() {
    assert!(classify("DELETE FROM t -- WHERE id = 1", Dialect::Sqlite).destructive.is_some());
}
#[test] fn transactions() {
    assert_eq!(classify("rollback to savepoint a", Dialect::Postgres).tx, None);
    assert_eq!(classify("rollback", Dialect::Postgres).tx, Some(TxCommand::End));
}
#[test] fn unfinished_query_does_not_affect_the_next() {
    let t = "select * from \n\nupdate my_table set x = '10'";
    let h = highlight(t, 0..t.len(), Dialect::Sqlite);
    let kind = |w: &str| { let i = t.find(w).unwrap(); h.iter().find(|(r, _)| r.contains(&i)).unwrap().1 };
    assert_eq!((kind("update"), kind("my_table"), kind("set"), kind("'10'")),
        (Highlight::Keyword, Highlight::Plain, Highlight::Keyword, Highlight::Str));
}
#[test] fn highlight_covers_the_range_without_overlap() {
    for t in ["select 'open\n\nselect 1", "/* open\n\nselect 1", "-- don't; x\nselect (", "שלום select 1"] {
        let h = highlight(t, 0..t.len(), Dialect::Postgres);
        let mut at = 0;
        for (r, _) in &h { assert_eq!(r.start, at); at = r.end; }
        assert_eq!(at, t.len());
    }
}
```
- [x] **Step 2:** Fails. **Step 3:** Implement. **Step 4:** `cargo test -p trlui-db` passes.
- [x] **Step 5:** Commit `feat(db): classify and highlight SQL`.

### Task 5: Model types

**Files:** Create `model.rs`.

**Interfaces — Produces** (all `Clone + PartialEq`, serialised as in Spec §11):
```rust
#[derive(Serialize, Deserialize, Clone, PartialEq, Default)] #[serde(transparent)] pub struct Password(String);
impl Password { pub fn new(s: impl Into<String>) -> Self; pub fn expose(&self) -> &str; } // Debug prints Password(***)

pub struct ConnectionConfig { pub id: ConnectionId, pub name: String, pub caret: usize, pub scroll_line: usize,
    #[serde(flatten)] pub target: Target }
#[serde(tag = "kind", rename_all = "lowercase")] pub enum Target { Postgres(PostgresConfig), Sqlite(SqliteConfig) }
pub struct PostgresConfig { pub host: String, pub port: u16, pub database: String,
    pub username: Option<String>, pub password: Option<Password>, pub save_password: bool, pub ssl_mode: SslMode,
    pub ssl_root_cert: Option<PathBuf>, pub ssl_client_cert: Option<PathBuf>, pub ssl_client_key: Option<PathBuf>,
    pub connect_timeout_secs: u16, pub read_only: bool }
#[serde(rename_all = "kebab-case")] pub enum SslMode { Disable, #[default] Prefer, Require, VerifyCa, VerifyFull }
pub struct SqliteConfig { pub path: PathBuf, pub create_if_missing: bool, pub read_only: bool, pub foreign_keys: bool, pub busy_timeout_secs: u16 }
impl ConnectionConfig { pub fn dialect(&self) -> Dialect; pub fn short_target(&self) -> String; } // "localhost:5432/shop" or the path

pub enum Cell { Null, Text(String), Number(String), Bool(bool), Json(String), Binary(Vec<u8>) } // Serialize + Deserialize, for the spool
impl Cell { pub fn size(&self) -> usize; }
pub struct Column { pub name: String, pub type_name: Option<String>, pub numeric: bool }
pub enum Rest { None, More, Spooled { total: u64, file: Arc<SpoolFile> }, Lost { total: u64, reason: String } }
pub struct ResultSet { pub columns: Vec<Column>, pub rows: Vec<Vec<Cell>>, pub rest: Rest, pub size_limited: bool,
    pub sql: String, pub replayable: bool }
pub enum Outcome { Rows(ResultSet), Affected(u64), Done }
pub enum TxState { None, Open, Failed }
pub struct RunReport { pub outcome: Outcome, pub elapsed: Duration, pub tx: TxState, pub changes_schema: bool }

pub enum ErrorKind { Query, Auth, Connect, ConnectionLost, Cancelled, Io }
#[derive(thiserror::Error)] #[error("{message}")]
pub struct DbError { pub kind: ErrorKind, pub message: String, pub detail: Option<String>, pub hint: Option<String>,
    pub code: Option<String>, pub position: Option<usize> } // byte offset inside the SQL that was run
impl DbError { pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self; }

pub struct Schema { pub tables: Vec<Table>, pub schemas: Vec<String>, pub functions: Vec<String>, pub truncated: bool } // Default
pub enum TableKind { Table, View }
pub struct Table { pub schema: Option<String>, pub name: String, pub kind: TableKind, pub visible: bool, // visible: needs no schema prefix
    pub columns: Vec<TableColumn>, pub foreign_keys: Vec<ForeignKey> }
pub struct TableColumn { pub name: String, pub type_name: String }
pub struct ForeignKey { pub columns: Vec<String>, pub ref_schema: Option<String>, pub ref_table: String, pub ref_columns: Vec<String> }
pub struct ServerInfo { pub version: String, pub elapsed: Duration } // "PostgreSQL 17.2", "SQLite 3.50.4"
```
`SpoolFile` is defined in Task 7; until then declare it here as an opaque struct and move it.

- [x] **Step 1: Failing tests:** the two connections in the Spec §11 JSON sample deserialise, and serialising gives the same `serde_json::Value`; `format!("{:?}", config)` for a password `s3cret` doesn't contain `s3cret`; a PostgreSQL entry with only `id`, `name`, `kind`, `host`, `database` loads with port 5432, `Prefer`, 10 s, `save_password: true`.
- [x] **Step 2–4:** Fails; implement with `#[serde(default)]` on the config structs; passes.
- [x] **Step 5:** Commit `feat(db): add connection, result and schema types`.

### Task 6: Store

**Files:** Create `store.rs`.

**Interfaces — Produces:**
```rust
pub const DATABASES_VERSION: u32 = 1;
pub struct DatabasesFile { pub version: u32, pub selected: Option<ConnectionId>, pub ui: DbUi, pub connections: Vec<ConnectionConfig> }
pub struct DbUi { pub editor_fraction: f32 /*0.4*/, pub value_panel_fraction: f32 /*0.25*/ }
pub enum DbLoad { Loaded(DatabasesFile), Recovered { file: DatabasesFile, backup: PathBuf } }
pub enum DbStoreError { UnsupportedVersion { found: u32 }, Io { path: PathBuf, source: io::Error }, Serialize(serde_json::Error) }
pub fn load(paths: &TrluiPaths) -> Result<DbLoad, DbStoreError>;     // a missing file is an empty DatabasesFile
pub fn save(paths: &TrluiPaths, file: &DatabasesFile) -> Result<(), DbStoreError>;
pub fn load_query(paths: &TrluiPaths, id: &ConnectionId) -> io::Result<String>; // missing file is ""
pub fn save_query(paths: &TrluiPaths, id: &ConnectionId, text: &str) -> io::Result<()>;
pub fn delete_query(paths: &TrluiPaths, id: &ConnectionId) -> io::Result<()>;
pub fn clean_tmp(paths: &TrluiPaths);                                 // delete leftover *.rows
pub(crate) fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()>;
```
- Follow `trlui-core/src/config/store.rs`: peek the version first, back up a corrupt file as `databases.json.corrupt-<%Y%m%dT%H%M%SZ>`, write `.tmp`, `fsync`, rename.
- `write_private` creates the temporary file with mode `0600` on Unix (`OpenOptionsExt::mode`), so the password is never readable by others, even briefly.
- `save` writes `password: null` for a connection whose `save_password` is false, without changing the caller's value.

- [x] **Step 1: Failing tests:** `round_trip`; `corrupt_file_is_moved_aside` (backup exists, query files untouched); `newer_version_is_refused_and_untouched` (bytes identical afterwards, and `save` with version 2 refuses); `unsaved_password_is_not_written` (raw file text lacks it, the in-memory value keeps it); `query_text_round_trips` with `"שלום\r\n\n"` byte for byte; `#[cfg(unix)] files_are_private` (mode & 0o777 == 0o600 for both files); `clean_tmp_removes_only_rows_files`.
- [x] **Step 2–4:** Fails; implement; passes.
- [x] **Step 5:** Commit `feat(db): store connections and query text`.

### Task 7: Row collector and spool file

**Files:** Create `collect.rs`, `spool.rs`.

**Interfaces — Produces:**
```rust
pub struct SpoolFile { /* path; deletes the file on Drop */ }
impl SpoolFile { pub fn read(&self) -> io::Result<impl Iterator<Item = io::Result<Vec<Cell>>>>; }
pub struct RowCollector { /* … */ }
pub enum Flow { Continue, Stop }
impl RowCollector {
    /// `replayable`: stop once cut. Otherwise read to the end and spool the rest into `tmp_dir`.
    pub fn new(replayable: bool, tmp_dir: PathBuf) -> Self;
    pub fn with_limits(self, rows: usize, bytes: usize) -> Self;  // tests; defaults 500 and 200 MB
    pub fn push(&mut self, row: Vec<Cell>) -> Flow;               // never fails
    pub fn finish(self) -> (Vec<Vec<Cell>>, Rest, bool /*size_limited*/);
}
```
- The first `rows` rows are kept. For a replayable query, the next one is dropped and `push` returns `Stop` (`Rest::More`).
- Not replayable: later rows go to `<tmp_dir>/<ulid>.rows`, created on first need with mode `0600`, one JSON array of cells per line, through a `BufWriter`. `total` counts all rows.
- When kept values would pass the byte limit, keep no more rows from then on, set `size_limited`, and treat it as reaching the row limit. The first row is always kept.
- If creating or writing the spool fails, keep counting and finish with `Rest::Lost`; delete the partial file.

- [x] **Step 1: Failing tests:** `replayable_stops_after_limit` (limit 3: the 4th push returns `Stop`, 3 rows, `More`); `exact_limit_is_not_cut` (3 rows, `None`); `other_queries_spool_the_rest` (10 rows, limit 3: `total == 10`, `read()` gives rows 4–10 equal to the input, including `Null`, `Binary` and text with line breaks); `size_limit_cuts_early`; `spool_failure_is_reported_not_fatal` (`tmp_dir` is a path to an existing file: all pushes return `Continue`, `Rest::Lost { total: 10, .. }`); `spool_is_deleted_on_drop`.
- [x] **Step 2–4:** Fails; implement; passes.
- [x] **Step 5:** Commit `feat(db): limit displayed rows and spool the rest`.

### Task 8: JSON and CSV writers

**Files:** Create `json.rs`, `export.rs`.

**Interfaces — Produces:**
```rust
// json.rs
pub fn json_keys(columns: &[Column]) -> Vec<String>;               // repeated names get _2, _3
pub fn is_json_container(text: &str) -> bool;                       // parses, and is an object or array
pub fn pretty(raw: &str, indent: usize) -> Option<String>;          // None if not valid JSON
pub fn record(keys: &[String], row: &[Cell], indent: usize) -> String; // one object, 2-space steps
// export.rs
pub trait RowSink: Send { fn begin(&mut self, c: &[Column]) -> io::Result<()>; fn row(&mut self, r: &[Cell]) -> io::Result<()>; fn end(&mut self) -> io::Result<()>; }
pub struct CsvSink<W>(/*…*/); pub struct JsonSink<W>(/*…*/);        // new(w: W)
pub struct PartFile { /*…*/ }                                       // impl Write
impl PartFile { pub fn create(target: &Path) -> io::Result<Self>; pub fn commit(self) -> io::Result<()>; } // Drop without commit deletes <target>.part
pub fn write_result(result: &ResultSet, sink: &mut dyn RowSink) -> io::Result<u64>; // memory + spool; error for Rest::More and Rest::Lost
pub fn tsv(columns: Option<&[Column]>, rows: &[&[Cell]]) -> String; // for the clipboard
pub fn plain(cell: &Cell) -> String;                                // Null "", Binary 0x…, Bool true/false
```
- `pretty` works on the raw text (validate with `serde_json::from_str::<IgnoredAny>`, then re-indent token by token), so digits, key order and escapes are unchanged. An array with only scalars that fits in 80 characters stays on one line: `["home", "billing"]`.
- `record`: `Json` cells and `Text` cells that are containers are nested. `Number` text is written as is if it matches the JSON number grammar, otherwise as a string.
- `CsvSink`: header, CRLF, quotes only when needed (`,` `"` CR LF, or leading/trailing space). `Null` writes nothing; an empty string writes `""`. `JsonSink`: `[`, records separated by `,`, `]`; no rows gives `[]`.
- `tsv`: LF line ends; values with a tab, quote or line break are quoted.

- [x] **Step 1: Failing tests**
```rust
#[test] fn record_nests_json_and_keeps_digits() {
    let keys = ["id", "name", "address", "big", "nan", "note"].map(String::from);
    let row = [Cell::Number("1".into()), Cell::Text("Ada".into()),
        Cell::Text(r#"{"city":"London","tags":["home","billing"]}"#.into()),
        Cell::Number("12345678901234567890.10".into()), Cell::Number("NaN".into()), Cell::Text("123".into())];
    assert_eq!(record(&keys, &row, 0), r#"{
  "id": 1,
  "name": "Ada",
  "address": {
    "city": "London",
    "tags": ["home", "billing"]
  },
  "big": 12345678901234567890.10,
  "nan": "NaN",
  "note": "123"
}"#);
}
#[test] fn broken_json_text_stays_text() { assert!(!is_json_container("{oops")); assert!(!is_json_container("true")); }
#[test] fn repeated_names() { /* id, id, id_2 → id, id_2, id_2_2 : all unique */ }
#[test] fn csv_null_versus_empty() {
    // columns a,b,c; row Null, "", "x,\"y\"\n"
    assert_eq!(csv, "a,b,c\r\n,\"\",\"x,\"\"y\"\"\n\"\r\n");
}
#[test] fn json_file_is_valid() { /* two rows parse as an array of 2; no rows gives [] */ }
#[test] fn dropped_part_file_keeps_existing() { /* target has "old"; create, write, drop → "old", no .part */ }
#[test] fn cut_results_cannot_be_written_from_memory() { /* Rest::More and Rest::Lost → Err */ }
```
- [x] **Step 2–4:** Fails; implement; passes.
- [x] **Step 5:** Commit `feat(db): add CSV, JSON and clipboard writers`.

### Task 9: SQLite driver

**Files:** Create `driver/mod.rs`, `driver/sqlite.rs`, `tests/sqlite_tests.rs`.

**Interfaces — Produces** (what Tasks 12–14 call; Plan 13 adds the second variant):
```rust
pub struct Database { /* enum Inner { Sqlite(SqliteDb) } */ }
impl Database {
    pub async fn connect(config: &ConnectionConfig, tmp_dir: PathBuf) -> Result<(Self, ServerInfo), DbError>;
    /// Form's "Test connection": never creates a file.
    pub async fn test(config: &ConnectionConfig) -> Result<ServerInfo, DbError>;
    pub fn canceller(&self) -> Canceller;
    pub async fn run(&mut self, sql: &str) -> Result<RunReport, DbError>;
    pub async fn export(&mut self, sql: &str, sink: &mut dyn RowSink, progress: &AtomicU64) -> Result<u64, DbError>;
    pub async fn load_schema(&mut self) -> Result<Schema, DbError>;
    pub async fn close(self);
}
#[derive(Clone)] pub struct Canceller { /* … */ }
impl Canceller { pub async fn cancel(&self) -> Result<(), DbError>; }
```
For a PostgreSQL config, `connect` and `test` return `DbError::new(ErrorKind::Connect, "PostgreSQL support isn't available in this build")` until Plan 13.

Decisions:
- **Connect:** `SqliteConnectOptions::new().filename(..).read_only(..).create_if_missing(..).foreign_keys(..).busy_timeout(..).disable_statement_logging()`. Before connecting, if the file is missing and "create" is off: `Connect` error "The file doesn't exist: <path>". Run `SELECT sqlite_version()` and `PRAGMA schema_version`; the second makes a file that isn't a database fail now, not at the first query.
- **Test** with "create" on and no file: succeed if the parent folder exists and a temporary file can be created in it.
- **Run:** clear the cancel flag → `classify` → `prepare` for columns → stream rows through `RowCollector` → report. No columns: `Affected(rows_affected)` if `changes_data`, otherwise `Done`. A column's `numeric` is true when its first non-null value is a number; `type_name` is the declared type, or that value's type.
- **Values:** `INTEGER` → `Number`; `REAL` → `Number` using `{:?}` (so `2.0` stays `2.0`); `TEXT` → `Text`, or `Binary` if it isn't UTF-8; `BLOB` → `Binary`.
- **Transactions:** set from `Class::tx` after a successful run. `TxState::Failed` never occurs for SQLite.
- **Errors:** code 9 → `Cancelled`; I/O and worker errors → `ConnectionLost`; the rest → `Query` with SQLite's message and code. `position` is `None`.
- **Schema:** `pragma_database_list`; per database `sqlite_schema` (tables and views, names not starting with `sqlite_`), `pragma_table_xinfo` (skip `hidden = 1`), `pragma_foreign_key_list` grouped by `id`. `visible` is true for `main` and `temp`. Limits 5,000 tables and 100,000 columns set `truncated`. Quote names as `"…"` with doubled quotes; never paste them raw.

- [x] **Step 1: Failing tests** in `tests/sqlite_tests.rs`, each with a temporary file and `smol::block_on`:
  - `all_value_types`: one row with integer, real `2.0`, text, blob `x'00ff'`, null → `Number("…")`, `Number("2.0")`, `Text`, `Binary`, `Null`.
  - `empty_result_has_columns`: `select id, a from t where 0` → 2 columns, 0 rows, `Rest::None`.
  - `limit_is_500`: 501 rows → 500 rows and `Rest::More`; exactly 500 → `Rest::None`.
  - `returning_runs_once_and_keeps_all`: `insert into t(a) select … returning id` of 2,000 rows → 500 rows, `Spooled { total: 2000 }`, `write_result` yields 2,000, and `count(*)` is 2,000.
  - `export_reads_everything`: 2,000-row `select` through `export` into `CsvSink` → returns 2,000 and 2,001 lines; `progress` ends at 2,000.
  - `cancel_stops_an_endless_query`: `with recursive x(n) as (select 1 union all select n+1 from x) select count(*) from x`; cancel after 100 ms → `Cancelled` within 1 s, then `select 1` works.
  - `late_cancel_does_not_hit_the_next_query`: `cancel()` while idle, then `select 1` succeeds.
  - `affected_and_done`: `update` of 3 rows → `Affected(3)`; `create table` → `Done` and `changes_schema`.
  - `transactions`: `begin` → `Open`; `rollback` → `None`; a failing `begin` keeps the old state.
  - `read_only_refuses_writes`, `missing_file_is_an_error`, `not_a_database_is_an_error`, `locked_file_times_out` (busy timeout 1 s, second connection holds `begin exclusive`; error within 3 s).
  - `test_never_creates_a_file`.
  - `invalid_utf8_text_becomes_binary`: `select cast(x'ff' as text)` → `Binary([0xff])`.
  - `schema_lists_tables_views_columns_and_keys`: includes a table named `we"ird`.
- [x] **Step 2:** Fails. **Step 3:** Implement. **Step 4:** `cargo test -p trlui-db` passes.
- [x] **Step 5:** Commit `feat(db): add the SQLite driver`.

### Task 10: Rules and docs

- [x] **Step 1:** `.claude/rules/architecture.md`: add `trlui-db` to the crates that never depend on `gpui`, `gpui-component`, `alacritty_terminal` or `tokio`; add "Only `DbState` writes `databases.json` and `queries/`". `.claude/rules/safety-and-mvp.md`: add "Never log database passwords, query text or results", and change "no editor" to "no editor for project files". `CLAUDE.md`: the crate in the layout, the database spec under "Source of truth". Main spec §2.2, §2.3, §10.1, §14: as in Spec §13.
- [x] **Step 2:** `cargo test --workspace` and `cargo clippy --workspace --all-targets` pass.
- [x] **Step 3:** Mark this task `Done` in `INDEX.md`. Commit `docs: record the database crate and rules`.

## Definition of Done
- [x] Every test named above exists and passes; clippy is clean.
- [x] `cargo tree -p trlui-db -e normal` has no `tokio`; `cargo tree -p trlui-cli` has no `sqlx`.
- [x] No password, query text or result can reach the log (`rg "tracing::" crates/trlui-db` reviewed).
- [x] Rules and specs updated; index updated; committed.
