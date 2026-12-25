# Task 13: PostgreSQL Driver Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan step by step. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Connect to PostgreSQL with every SSL mode, and run, stop, limit, export and read the schema exactly as for SQLite.

**Architecture:** `PostgresDb` becomes the second variant inside `Database`. Statements go through `sqlx::raw_sql`, whose simple protocol returns every value as PostgreSQL's own text. Row limits use a server-side cursor; stopping uses a second connection.

**Tech Stack:** `sqlx` 0.9.1 (`postgres`, `runtime-smol`, `tls-rustls-ring-native-roots`), PostgreSQL 14 or newer.

**Spec:** [`trlui_database_client_specification.md`](../.foundation/trlui_database_client_specification.md) §4.2, §4.3, §6.4–§6.7, §7.4, §14.2.

**Depends on:** 11. **Parallel with:** 12. **Unblocks:** 14.

## Before you start: a test server

**PostgreSQL is needed and isn't on the development machine** (checked 2026-12-25). Look for a server first. If there is none, **ask the user** before installing one, for example with `scoop install postgresql`. `scripts/test-postgres.sh` (Task 1) then runs a throwaway cluster that doesn't touch any existing one. Don't do this task without a server: Task 2 can change the design.

## Global Constraints

- Own only `crates/trlui-db/src/driver/postgres.rs`, the new variant in `driver/mod.rs`, `crates/trlui-db/tests/postgres_tests.rs` and `scripts/test-postgres.sh`. Task 12 owns `trlui-app`.
- Public API of `Database` and `Canceller` stays as in [Task 11](./11-database-engine-sqlite.md), Task 9.
- Start options from `PgConnectOptions::new_without_pgpass()`, then set host, port, database, username and password **explicitly**, with password `""` when there is none, so `PGUSER`, `PGPASSWORD` and `~/.pgpass` have no effect. Always `.disable_statement_logging()` and `.application_name("Trlui")`.
- An empty username means the computer's username (`USER`, or `USERNAME` on Windows).
- Never `COMMIT` or `ROLLBACK` a transaction the user opened.
- No `tokio`. No password, URL, query text or result in logs or errors.
- Tests read `TRLUI_TEST_POSTGRES_URL`. When it isn't set, each prints `skipped: TRLUI_TEST_POSTGRES_URL is not set` and passes. **Skipped tests don't count for the Definition of Done.**

## Facts read in the `sqlx` 0.9.1 source

- `raw_sql` rows have `PgValueFormat::Text`; `row.try_get_raw(i)?.as_str()` gives the text and `type_info().name()` the type (`INT4`, `NUMERIC`, `JSONB`, …).
- Dropping a stream early doesn't stop the server; the next statement waits until the remaining rows are read. That is why the limit uses a cursor.
- `SslMode::Require` also verifies the certificate when a root certificate is set, which is what Spec §4.2 wants.
- Errors: `err.as_database_error()?.downcast_ref::<PgDatabaseError>()` has `code`, `message`, `detail`, `hint` and `position() -> Option<PgErrorPosition::Original(usize)>`, counted in **characters**, from 1.
- `sqlx` has no connect timeout; race it with `smol::Timer` using `smol::future::or`.
- `is_in_transaction()` ignores a `BEGIN` sent as SQL.

## Review Focus

1. **A replayable-looking query that fails halfway** (`select 1/(500-n) …`): the error is shown, Trlui's own transaction is rolled back, and the next query works. Test: `error_inside_cursor_leaves_connection_clean` (Task 4).
2. **Error position with non-ASCII text before it:** points at the right byte. Test: `error_position_is_a_byte_offset` (Task 4).
3. **The server closes the connection** (restart, idle timeout, `pg_terminate_backend`): `ConnectionLost`, nothing re-sent. Test: `terminated_backend_is_connection_lost` (Task 5).
4. **Stop arriving just after the query finished:** the next query isn't cancelled. Test: `late_cancel_does_not_hit_the_next_query` (Task 5).
5. **Mixed-case names, several schemas with the same table name, partitions:** all correct in the schema. Test: `schema_names_and_visibility` (Task 6).

---

### Task 1: Throwaway server script

**Files:** Create `scripts/test-postgres.sh` (Bash; must run in Git Bash on Windows, macOS and Linux).

Behaviour:
- `scripts/test-postgres.sh start`: find `initdb` and `pg_ctl` on `PATH` or in `$PG_BIN`; exit 1 with a clear message if missing. Create a cluster in `${TMPDIR:-/tmp}/trlui-pg-test`, superuser `trlui`, port `54329`, listening on localhost only. Make a CA, a server certificate for `localhost` and a client certificate for user `trlui_cert` with `openssl`. Set `ssl = on`.
- `pg_hba.conf`: database `trlui_trust` → `trust`; user `trlui_cert` → `hostssl … cert`; everything else → `scram-sha-256`. Create user `trlui_pw` with password `s3cret p@ss`, and the databases `trlui_trust` and `trlui_test`.
- Print `export TRLUI_TEST_POSTGRES_URL=…` and `export TRLUI_TEST_POSTGRES_CERTS=<dir>`.
- `stop`: stop the server and delete **only** that folder, after checking that it contains the marker file `trlui-test-cluster` that `start` wrote.

- [x] **Step 1:** Write it. **Step 2:** `start`, then `psql "$TRLUI_TEST_POSTGRES_URL" -c 'select 1'` works; `stop` removes the folder; `stop` with no marker refuses.
- [x] **Step 3:** Commit `test(db): add a throwaway PostgreSQL server script`.

### Task 2: Prove the open assumptions (Spec §14.2, checks 5–8)

**Files:** Create `crates/trlui-db/tests/postgres_tests.rs` with a raw `sqlx` connection helper.

- [x] **Step 1:** Write and run these four tests. They use `sqlx` directly, not the driver:
  - `check5_raw_sql_returns_text`: `select 1::int4, 1.10::numeric, 'NaN'::float8, true, '{"a":1}'::jsonb, '{1,2}'::int[], '\x00ff'::bytea, now(), 'sad'::mood`, where `mood` is an enum the test creates. Every value is `PgValueFormat::Text` and `as_str` equals `psql`'s output.
  - `check6_cursor_through_raw_sql`: `BEGIN`; `DECLARE trlui_cur NO SCROLL CURSOR FOR select generate_series(1, 1000)`; `FETCH FORWARD 501 FROM trlui_cur` → 501 rows; `CLOSE trlui_cur`; `COMMIT`, each a separate `raw_sql`.
  - `check7_cancel_from_second_connection`: run `select pg_sleep(30)`; after 200 ms, `select pg_cancel_backend($pid)` from another connection → error code `57014` within 1 s, and the first connection still runs `select 1`.
  - `check8_transaction_probe`: `select now() <> statement_timestamp()` is `false` when idle, `true` after `begin`, and fails with `25P02` after an error inside the transaction.
- [x] **Step 2:** If all pass, update the results in Spec §14.2. If one fails, use its fallback, **update Spec §6.5 or §6.6 first**, and say so in the commit:

| Check | Fallback |
| :--- | :--- |
| 5 | Decode the failing types from binary with `sqlx`'s own decoders, and format them as PostgreSQL does; list any type that can't be shown |
| 6 | Read 501 rows from a plain stream, cancel as in check 7, then read the stream to its end |
| 7 | Close the connection to stop a query; the message is "Disconnected to stop the query" |
| 8 | Track `TxCommand` as SQLite does; code `25P02` sets `Failed` |

- [x] **Step 3:** Commit `test(db): verify PostgreSQL behaviour the driver relies on`.

### Task 3: Connect and test

**Files:** Create `driver/postgres.rs`. Modify `driver/mod.rs`.

**Interfaces — Produces:**
```rust
pub(super) struct PostgresDb { conn: PgConnection, pid: i32, options: PgConnectOptions, timeout: Duration, tx: TxState, tmp_dir: PathBuf }
pub(super) fn connect_options(c: &PostgresConfig, os_user: &str) -> PgConnectOptions;
pub(super) fn map_error(e: sqlx::Error, sql: &str, offset: usize) -> DbError; // offset: characters added before the user's SQL
impl PostgresDb { pub async fn connect(c: &PostgresConfig, tmp_dir: PathBuf) -> Result<(Self, ServerInfo), DbError>; }
```
- After connecting: `select pg_backend_pid(), current_setting('server_version')`. The version text is "PostgreSQL 17.2" (cut at the first space).
- `read_only`: `.options([("default_transaction_read_only", "on")])`.
- Error kinds: `28P01`, `28000` → `Auth`; timeout → `Connect`, "No answer from db.example.com:5432 after 10 s"; `Error::Io` while connecting → `Connect`, naming host and port; `Error::Tls` → `Connect`, with the reason; `57014` → `Cancelled`; `57P01`, class `08`, `Error::Io` or `Error::Protocol` while running → `ConnectionLost`; the rest → `Query`.
- A missing certificate file gives "The CA certificate wasn't found: <path>" before connecting.
- `Database::test` is `connect` followed by `close`.

- [x] **Step 1: Failing tests:** unit tests `os_user_when_username_is_empty`, `every_ssl_mode_is_mapped`; server tests `trust_without_password`, `password_login`, `wrong_password_is_auth` (and the error text lacks the password), `missing_password_is_auth`, `environment_password_is_ignored` (run in a child process: re-run the test binary with `PGPASSWORD` set, because changing the environment in-process isn't safe), `unknown_host_names_the_host`, `connect_times_out` (a local `TcpListener` that never answers, timeout 1 s, done within 3 s), `ssl_modes` (Disable; Prefer; Require; Verify CA with the right and the wrong CA; Verify full with `localhost` and with `127.0.0.1`, which must fail; client certificate login), `read_only_refuses_writes` (code `25006`).
- [x] **Step 2–4:** Fails; implement; `cargo test -p trlui-db` passes with the server running.
- [x] **Step 5:** Commit `feat(db): connect to PostgreSQL`.

### Task 4: Run, limit and export

**Interfaces — Produces:** `PostgresDb::run`, `PostgresDb::export` with the `Database` signatures, and
```rust
pub(super) fn to_cell(text: Option<&str>, type_name: &str) -> Cell;
```
- `to_cell`: `INT2/4/8`, `OID`, `FLOAT4/8`, `NUMERIC` → `Number`; `BOOL` (`t`/`f`) → `Bool`; `JSON`, `JSONB` → `Json`; `BYTEA` (`\x…`) → `Binary`; the rest, including `MONEY`, arrays and enums → `Text`. `numeric` columns are those with a `Number` type.
- **Run:**
  1. `classify`, then `prepare(sql)` for names and types. An error with code `0A000` means "can't be prepared": go on without columns and take them from the first row. Any other error is the result, with its position relative to the user's SQL.
  2. Replayable and `tx` is not `Failed`: use the cursor. When `tx` is `None`, wrap it in `BEGIN`/`COMMIT`, and `ROLLBACK` on any error. When `tx` is `Open`, only `DECLARE`, `FETCH`, `CLOSE`.
  3. Otherwise run the SQL directly and read to the end through `RowCollector`.
  4. After every run, successful or not, refresh `tx` with the check from Task 2. Skip it after `ConnectionLost`.
- The position from an error in `DECLARE` counts from the start of `DECLARE … FOR `; `map_error`'s `offset` removes that. Convert characters to bytes. A position inside the prefix, or an internal position, becomes `None`.
- **Export** (replayable only): the same cursor, `FETCH FORWARD 1000` until fewer rows come, writing each batch to the sink and updating `progress`. Any error, including one from the sink, rolls back Trlui's own transaction.

- [x] **Step 1: Failing tests:** `to_cell_table`; `values_of_many_types`; `limit_500_and_exact_500`; `empty_result_has_columns_and_types`; `returning_runs_once_and_keeps_all` (2,000 rows); `export_reads_everything` (2,500 rows); `cursor_inside_user_transaction` (`begin`, insert, a select over 500 rows sees it, `tx` stays `Open`, `rollback` removes it); `error_inside_cursor_leaves_connection_clean`; `error_position_is_a_byte_offset` (`select 'שלום', nope` → the byte index of `nope`); `failed_transaction_state` (`Open` → error → `Failed` → `rollback` → `None`); `statements_without_rows` (`create table` → `Done`, `update` → `Affected(n)`, `explain` and `show` → rows); `drop_database_like_statements_run_outside_a_transaction` (`vacuum` succeeds).
- [x] **Step 2–4:** Fails; implement; passes.
- [x] **Step 5:** Commit `feat(db): run PostgreSQL queries with a row limit`.

### Task 5: Stop

- `Canceller` for PostgreSQL holds the options, the timeout, the PID and an `Arc<AtomicU64>` with the number of the run in progress (0 when idle). `cancel()` returns at once when idle. Otherwise it connects, checks that the same run is still in progress, and only then sends `pg_cancel_backend`.
- One narrow race remains: the query may end between the check and the signal. So after a run with a cancel in flight, `run` waits for that cancel to finish and discards one `57014` from a `select 1`, before the connection is given back.

- [x] **Step 1: Failing tests:** `cancel_stops_pg_sleep` (`Cancelled` within 1 s; then `select 1` works; the same for an endless `generate_series` export); `late_cancel_does_not_hit_the_next_query` (loop 20 times: run `select 1`, `cancel()`, run `select 2`, all succeed); `cancel_in_user_transaction_marks_it_failed`; `terminated_backend_is_connection_lost`.
- [x] **Step 2–4:** Fails; implement; passes.
- [x] **Step 5:** Commit `feat(db): stop PostgreSQL queries`.

### Task 6: Schema

`load_schema` runs these through `raw_sql`, then builds `Schema`. The system-schema filter `S` is `n.nspname not in ('pg_catalog','information_schema') and n.nspname not like 'pg\_toast%' and n.nspname not like 'pg\_temp%'`.
```sql
-- tables and columns; relkind r,p,f = Table and v,m = View
select n.nspname, c.relname, c.relkind, pg_table_is_visible(c.oid), a.attname, format_type(a.atttypid, a.atttypmod)
from pg_class c join pg_namespace n on n.oid = c.relnamespace
left join pg_attribute a on a.attrelid = c.oid and a.attnum > 0 and not a.attisdropped
where c.relkind in ('r','p','v','m','f') and not c.relispartition and <S>
order by n.nspname, c.relname, a.attnum limit 100001;
-- foreign keys, columns in key order
select n.nspname, c.relname, rn.nspname, rc.relname,
  (select json_agg(a.attname order by k.ord) from unnest(f.conkey) with ordinality k(num, ord) join pg_attribute a on a.attrelid = f.conrelid and a.attnum = k.num),
  (select json_agg(a.attname order by k.ord) from unnest(f.confkey) with ordinality k(num, ord) join pg_attribute a on a.attrelid = f.confrelid and a.attnum = k.num)
from pg_constraint f join pg_class c on c.oid = f.conrelid join pg_namespace n on n.oid = c.relnamespace
join pg_class rc on rc.oid = f.confrelid join pg_namespace rn on rn.oid = rc.relnamespace
where f.contype = 'f' and <S>;
-- the user's functions; built-in ones come from sql::keywords
select distinct p.proname from pg_proc p join pg_namespace n on n.oid = p.pronamespace where p.prokind in ('f','a','w') and <S> limit 5000;
select n.nspname from pg_namespace n where <S> order by 1;
```
- More than 5,000 tables or 100,000 columns: keep that many and set `truncated`.
- Don't load while `tx` is `Failed`; the queries would fail. Return the error, which `DbSession` shows as a schema error.

- [x] **Step 1: Failing tests:** `schema_names_and_visibility` (schemas `a` and `public` both with `orders`; a table `"MixedCase"`; a partitioned table listed once without its partitions; a view and a materialized view as `View`; `a.orders` not visible, `public.orders` visible); `composite_foreign_key_order`; `table_without_columns`.
- [x] **Step 2–4:** Fails; implement; passes.
- [x] **Step 5:** Commit `feat(db): read the PostgreSQL schema`.

### Task 7: Finish

- [x] **Step 1:** With the server running: `cargo test -p trlui-db -- --nocapture` shows no "skipped" line. `cargo test --workspace` and `cargo clippy --workspace --all-targets` pass.
- [ ] **Step 2:** If Task 12 is done, by hand in the app: connect with and without a password; a wrong password opens the login dialog; run, stop, `begin` and `rollback`; an error link moves the caret to the right place. If it isn't done, add this check to Task 14's list.
- [x] **Step 3:** Record in Spec §14.2 the server version the checks ran on. Bump `Y` in the root `Cargo.toml` from its current value, `cargo check`, reinstall, mark `Done` in `INDEX.md`, commit `feat: add PostgreSQL to the Database tab`.

## Definition of Done
- [x] All tests above ran against a real server and passed.
- [x] Spec §14.2 has results for checks 5–8, and §6.5 and §6.6 match what was built.
- [x] `cargo tree -p trlui-db -e normal` has no `tokio`.
- [x] The test cluster is stopped and removed.
- [x] Version and index updated; app reinstalled; committed.

## Carried over from Task 11's review

The splitter disagrees with PostgreSQL in two cases; fix both here:
- `CREATE RULE … DO ALSO (INSERT …; DELETE FROM u; …)` is split inside the parentheses, so one of its statements could run alone.
- A continued string, `E'a'` then `'b\'; …'` on the next line, keeps its backslash escapes, and is split inside it.

## Notes from doing it

- Checks 5–8 passed on PostgreSQL 18.2 (scoop). Task 7, step 2 (the hand check in the app) was not done; it is on Task 14's list.
- `sqlx` 0.9.1 doesn't check the certificate for `Require`, even with a CA file, so the driver uses `VerifyCa` then.
- `PGHOSTADDR`, `PGOPTIONS` and `PGSSL*` are still read by `sqlx`'s options where the connection sets no value of its own.
