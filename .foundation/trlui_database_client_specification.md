# Technical Specification: Trlui Database Client

Spec revision 1 · 2026-12-25 · Status: **draft, awaiting approval**

This file specifies the Database tab. Everything else is in the [main specification](./trlui_technical_specification.md), written here as "Main §N". Where the two disagree about the Database tab, this file wins.

Items marked **[Default]** are proposals the owner has not confirmed yet. §16 lists them together.

## 1. Overview

### 1.1 Intent
Look at and query a project's databases without leaving Trlui. The window gets two tabs: **AI Sessions**, which is the app as it is today, and **Database**, a small SQL client for SQLite and PostgreSQL.

### 1.2 Goals
- Save connections and switch between them quickly.
- Write SQL with highlighting and suggestions that fit the caret position.
- Run the query under the caret and stop it when needed.
- Read, select, copy and export results.
- Never lose query text.

### 1.3 Non-goals for this version
- Databases other than SQLite and PostgreSQL.
- SSH tunnels. **[Default]**
- A tree of tables, or any schema browser. **[Default]**
- Editing data in the results grid or value panel. **[Default]**
- Several query tabs per connection. **[Default]**
- Running a whole script or a text selection; one run is one query.
- Query history, saved snippets, query parameters, charts, SQL formatting.
- Giving Claude sessions access to connections.

### 1.4 What would make it a failure
- Running a different query from the one the user meant.
- Losing query text.
- Writing a password to a file or log.
- Freezing the window during a slow query or a large result.

## 2. Architecture

### 2.1 Approaches considered
| Approach | For | Against |
| :--- | :--- | :--- |
| **A. `sqlx` in a new headless crate (chosen)** | One API for both databases. Runs on `smol`, with no `tokio` in the dependency tree. Has every TLS mode in §4.2. | Cancelling a PostgreSQL query needs a second connection (§6.5). |
| B. `rusqlite` + `postgres` | Mature, simple, blocking APIs. | Two APIs and value models. `postgres` runs `tokio` internally. |
| C. Run the `sqlite3` and `psql` programs | No driver dependencies. | Users must install both. Types, paging and errors would be parsed from text. |

### 2.2 Crates
New crate **`crates/trlui-db`**: headless, depends on `trlui-core`, and never on `gpui`, `gpui-component` or `tokio`. Only `trlui-app` depends on it, so `trlui-cli` stays small.

| Crate (version) | Used in | Purpose |
| :--- | :--- | :--- |
| `sqlx` **0.9.1**, `default-features = false`, features `runtime-smol`, `tls-rustls-ring-native-roots`, `sqlite`, `postgres` | `trlui-db` | Drivers. SQLite is bundled. |
| `futures-util` **0.3** | `trlui-db` | Reading row streams. |
| `keyring` **4.2.0** | `trlui-db` | Passwords in the OS credential store. |
| `url` **2** | `trlui-db` | Parsing a pasted `postgres://` URL. |
| `gpui-component` features `tree-sitter-sql`, `tree-sitter-json` | `trlui-app` | Highlighting. |

### 2.3 Modules
```text
crates/trlui-db/src/
├── model.rs         # ConnectionId, ConnectionConfig, Column, Cell, ResultSet, DbError
├── store.rs         # databases.json, query text files (§11)
├── secrets.rs       # SecretStore trait, OS implementation, in-memory one for tests
├── sql/lexer.rs     # tokens with byte ranges; dialect-aware
├── sql/statements.rs# splitting, query at caret (§6.1, §6.2)
├── sql/classify.rs  # read-only, destructive, schema-changing (§6.3)
├── sql/complete.rs  # suggestions (§7)
├── driver/{mod,sqlite,postgres}.rs  # connect, run, cancel, load schema
└── export.rs        # CSV, JSON, TSV writers
crates/trlui-app/src/
├── state/db_state.rs    # DbState: connections, selection, single writer of §11 files
├── state/db_session.rs  # DbSession: one per opened connection
└── ui/database/{mod,top_bar,connection_form,editor,results,grid,value_panel}.rs
```

### 2.4 Threading and ownership
- `DbState` is one GPUI entity. It is the only writer of the files in §11, as `AppState` is for `config.json`.
- `DbSession` is one entity per connection used since launch. It owns the connection state, schema, running query and last result. Switching connections keeps the others' results and running queries.
- All driver, keychain and file work runs on GPUI's background executor. The main thread never waits for it.
- Each session has **one** database connection, so `BEGIN`, temporary tables and `SET` behave as in any SQL console.

## 3. Window tabs
- The title bar shows **AI Sessions** and **Database** after the app name. The active tab has the selection background and accent text. Tabs don't start a window drag.
- `Cmd+1` / `Cmd+2` switch tabs (`Ctrl+1` / `Ctrl+2` off macOS). As in Main §7.6, off macOS these don't fire while a terminal has focus.
- The active tab is saved as `config.ui.active_tab` (`"sessions"` or `"database"`, default `"sessions"`).
- Switching tabs hides a view and doesn't destroy it. Sessions, terminals and queries keep running, and focus returns to where it was.
- On the Database tab, the sidebar, its toggle, the tool banners and the session shortcuts are absent.
- An `open_path` request (Main §3.5) switches to AI Sessions.

## 4. Connections

### 4.1 Layout
```text
┌ Trlui   [AI Sessions] [Database] ────────────────────────── ─ □ × ┐
├───────────────────────────────────────────────────────────────────┤
│ [● shop-dev ▾]  [refresh]                Ctrl+Enter  [▶ Run query] │
├───────────────────────────────────────────────────────────────────┤
│ 1  SELECT * FROM orders WHERE total > 100;                        │
│ 2                                                                 │
│ 3  SELECT id, name FROM customers                                 │
├═══════════════════════════════════════════════════════════════════┤
│ [Table|JSON]  1,000 rows · 42 ms  [Load more]          [Download] │
├───────────────────────────────────────────────┬───────────────────┤
│ id │ name      │ created_at                    ║ name          [×] │
│  1 │ Ada       │ 2026-01-02 10:00              ║ Ada               │
└───────────────────────────────────────────────┴───────────────────┘
```
The top bar is a fixed 44 px. It is the only region that doesn't resize.

**Connection selector:** shows a state dot and the connection name. The menu lists connections by name with their type and a short target (`localhost:5432/shop`, or the file path). Each row has **Edit**, **Duplicate** and **Delete** on hover or focus. Below a divider is **New connection…**.

| State | Dot | Top bar text |
| :--- | :--- | :--- |
| Disconnected | idle grey | — |
| Connecting | accent, pulsing | "Connecting…" with **Cancel** |
| Connected | accent | — |
| Failed | red | Short error; full text in the results area with **Retry** and **Edit connection** |

- Selecting a connection connects to it. At startup the last one is selected, but it connects only when the Database tab is first shown.
- A connection stays open until it is edited, deleted or the app quits. The selector menu also has **Disconnect**.
- With no saved connections, the tab shows an empty state with a **New connection** button.
- **Refresh** reloads the schema used for suggestions (§7.4). **[Default]**
- While a transaction is open, the bar shows an amber "Transaction open" label (§6.6).

### 4.2 Connection form **[Default]**
A centered dialog, 520 px wide, using the existing dialog components. A dialog keeps the query visible behind it and matches the rest of the app. The first field is a **PostgreSQL | SQLite** switch; changing it keeps what was typed for the other type. The type can't be changed when editing.

**PostgreSQL**
| Field | Default | Rules |
| :--- | :--- | :--- |
| Name | `<database>@<host>` until edited | Required, unique ignoring case |
| Host | `localhost` | Required |
| Port | `5432` | 1–65535 |
| Database | empty | Required |
| Username | empty | Required |
| Password | empty | Masked, with a show button. May be empty |
| Save password | on | Off: asked for once per app run |
| SSL mode | Prefer | See below |
| CA certificate | empty | File. Shown for Require, Verify CA and Verify full |
| Client certificate, Client key | empty | Files, both or neither. Shown for every mode but Disable |
| Connection timeout | 10 s | 1–300 |
| Read-only | off | §6.4 |

**Paste URL** fills the fields from `postgres://user:pass@host:port/db?sslmode=…`. It reads `sslmode`, `sslrootcert`, `sslcert` and `sslkey`, and names any parameter it ignores.

| SSL mode | Meaning, shown as help text |
| :--- | :--- |
| Disable | Never encrypt |
| Prefer | Encrypt if the server supports it |
| Require | Always encrypt; the certificate is checked only if a CA file is given |
| Verify CA | Encrypt and check who issued the certificate |
| Verify full | Verify CA, and check that the host name matches. The safest choice |

**SQLite**
| Field | Default | Rules |
| :--- | :--- | :--- |
| Name | File name until edited | Required, unique ignoring case |
| Database file | empty | Required. Text field plus **Browse…** |
| Create the file if it doesn't exist | off | Off: a missing file is an error. Disabled when Read-only is on |
| Read-only | off | §6.4 |
| Enforce foreign keys | on | `PRAGMA foreign_keys` |
| Busy timeout | 5 s | 0–300. How long to wait when another program has locked the file |

**Buttons:** **Test connection** on the left; **Cancel** and **Save** on the right.
- **Test** uses the form's current values, saves nothing, and shows "Connected · PostgreSQL 17.2 · 38 ms" or the error inline. It never creates a SQLite file: with "create" on and no file, it checks that the folder exists and is writable.
- **Save** validates, stores and closes. A new connection is then selected and connects. Saving doesn't require a passing test.
- `Enter` saves, `Escape` cancels, and the first empty required field gets focus.
- Editing an open connection reconnects it. If a query is running or a transaction is open, Trlui asks first.

### 4.3 Passwords **[Default]**
- Saved passwords go to the Windows Credential Manager, macOS Keychain or Linux Secret Service, with service `dev.trlui.Trlui.db` and the connection ID as the account.
- If the store fails, Trlui says so, keeps the password in memory for this run and never falls back to a file.
- The edit form shows a placeholder, "Saved", instead of loading the password. Leaving it untouched keeps the password.
- When a password is needed and missing, a small dialog asks for it. A rejected password asks again.
- Passwords and full connection URLs never appear in logs, errors, `Debug` output or `databases.json`. Query text and results are never logged.

### 4.4 Delete and duplicate
- **Delete** asks for confirmation and names what is removed: the connection, its saved password and its query text. The database is untouched.
- **Duplicate** opens the form with copied values and the name "`<name>` copy". The password must be typed again. Query text isn't copied.

## 5. Query editor
- `gpui-component`'s `Editor` in SQL mode: monospace 13 px, line numbers, undo and redo, find, no line wrapping, scroll bars on both axes when needed.
- Each connection has its own text. **[Default]** It is saved 500 ms after the last change, when switching connection and at quit. Running a query never changes it. The caret position is restored too.
- The editor works while disconnected and while a query runs.
- The query that would run (§6.2) has a thin accent bar beside its lines, so the user sees the target before running it. There is no bar when nothing would run.

### 5.1 Keys
| Key | Action |
| :--- | :--- |
| `Ctrl+Enter` (`Cmd+Enter` on macOS) | Run the query at the caret **[Default]** |
| `Enter` | New line, or accept the highlighted suggestion |
| `Ctrl+Space` | Show suggestions |
| `Escape` | Close suggestions |
| `Ctrl+.` (`Cmd+.`) | Stop the running query |

The request said "Enter". Plain `Enter` can't both run a query and start a new line, so running uses the usual modifier.

## 6. Running queries

### 6.1 Splitting text into queries
A query ends at a **semicolon** or a **blank line** (a line with only whitespace).
- A semicolon doesn't split inside a string, a quoted identifier, a comment, or a PostgreSQL dollar-quoted body (`$$…$$`, `$tag$…$tag$`).
- A semicolon doesn't split inside the body of `CREATE TRIGGER … BEGIN … END` (SQLite) or `BEGIN ATOMIC … END` (PostgreSQL). `CASE … END` nesting is counted.
- A blank line **always** splits, even inside a string or function body. This is the owner's rule, and it means an unclosed quote can't swallow the queries below it.
- Comments belong to the query that follows them. A block with only comments isn't a query.
- The text sent excludes the final semicolon and surrounding whitespace.

### 6.2 Which query runs
Rules, in order; the first match decides:
1. **Caret on a blank line.** Look only at the line directly above and the line directly below.
   - Exactly one has text: run the query nearest the caret on that side, meaning the last query of the line above or the first of the line below.
   - Both have text: run nothing. Message: "The caret is between two queries. Move it into the one you want to run."
   - Neither has text: run nothing. Message: "No query at the caret."
2. **Caret inside a query**, from its first character to just after its semicolon: run it.
3. **Caret elsewhere on a line with text**: run the nearest query before it on that line, otherwise the nearest after it on that line.
4. Otherwise run nothing: "No query at the caret."

If the chosen side holds only comments, the result is "No query at the caret."

`|` is the caret:
| Text | Runs |
| :--- | :--- |
| `SELECT 1; SEL\|ECT 2;` | `SELECT 2` |
| `SELECT 1;\| SELECT 2;` | `SELECT 1` |
| `SELECT 1;  \|  SELECT 2;` | `SELECT 1` |
| `SELECT 1` ⏎ `\|` ⏎ `SELECT 2` | Nothing (between two) |
| `SELECT 1` ⏎ `\|` ⏎ (blank) ⏎ `SELECT 2` | `SELECT 1` |
| (blank) ⏎ `\|` ⏎ `SELECT 2` | `SELECT 2` |
| `SELECT 1` ⏎ (blank) ⏎ `\|` ⏎ (blank) ⏎ `SELECT 2` | Nothing |
| `SELECT ';\|'` | `SELECT ';'` |

Messages appear in the results bar, not as dialogs. The previous result stays.

### 6.3 Query classes
Decided from tokens, ignoring strings, comments and quoted identifiers:
- **Replayable** (safe to run again for more rows): starts with `SELECT`, `VALUES`, `TABLE` or `WITH`, and contains none of `INSERT`, `UPDATE`, `DELETE`, `MERGE`, `INTO`. A match such as `FOR UPDATE` makes a query non-replayable, which is the safe side.
- **Destructive:** `DROP`, `TRUNCATE`, or a `DELETE` or `UPDATE` statement with no `WHERE` at its own nesting level, including inside a `WITH`.
- **Schema-changing:** starts with `CREATE`, `ALTER` or `DROP`.

A `SELECT` can call a function that writes. Trlui can't detect that, so **Load more** and a full download would call it again. Their tooltips say "Runs the query again".

### 6.4 Safety
- Destructive queries ask first: "This deletes every row in `orders`. Run it?", with **Run anyway** and **Cancel**. **[Default]**
- **Read-only connections** open SQLite in read-only mode, and set `default_transaction_read_only=on` for PostgreSQL. The database reports the error. This guards against accidents; it isn't a permission system, since a PostgreSQL user can turn the setting off with SQL.

### 6.5 Execution
**Run query** connects first if needed. While a query runs, the button becomes **Stop**, elapsed time is shown, and the connection accepts no second query. Other connections are unaffected.

**Common steps**
1. `prepare` the query to get column names and types. This is what lets an empty result still show its columns.
2. Run it with `sqlx::raw_sql`. Values arrive as they are stored (SQLite) or as PostgreSQL's own text, so every type can be displayed, including extensions and enums.
3. If `prepare` fails because the database can't prepare that kind of statement, run it directly and take columns from the first row. Any other error is the query's error.

**Row limit** **[Default]:** 1,000 rows are loaded at first.
- **SQLite:** read 1,001 rows and drop the stream.
- **PostgreSQL, replayable:** run `DECLARE trlui_cur NO SCROLL CURSOR FOR <query>`, `FETCH FORWARD 1001`, `CLOSE`, wrapped in `BEGIN … COMMIT` when no transaction is open. On any error in a transaction Trlui opened, `ROLLBACK`. In the user's own transaction, never `COMMIT` or `ROLLBACK`.
- **Not replayable, but returns rows** (such as `RETURNING`): read to the end so the statement completes. Keep the first 100,000 rows and count the rest.
- The extra row shows whether more exist and is not displayed.
- **Load more** runs a replayable query again with a limit of 10,000, then 100,000. Nothing stays open on the server between loads, so no locks are held. Rows may have changed in between. At 100,000 the bar suggests **Download**.
- Loading also stops at 200 MB of values, with a notice.

**Stop**
- **SQLite:** a progress handler, called every 1,000 steps, checks a cancel flag and interrupts the query.
- **PostgreSQL:** read `pg_backend_pid()` after connecting. To stop, open a second connection with the same settings and run `pg_cancel_backend(<pid>)`.
- If the query hasn't ended after 5 s, close the connection and show "Disconnected to stop the query".
- A stopped query shows "Stopped after 3.2 s" and keeps the previous result.

**Connection lost:** the state becomes Disconnected and the error is shown. Trlui never re-sends a query by itself, since it may already have taken effect. The next run reconnects first.

### 6.6 Transactions
- Each query commits on its own unless the user runs `BEGIN`.
- **PostgreSQL:** after each query, `SELECT now() <> statement_timestamp()` is true inside an open transaction. Error `25P02` means a failed one, and the label then reads "Transaction failed. Run ROLLBACK".
- **SQLite:** track `BEGIN`, `COMMIT`, `END` and `ROLLBACK` (but not `ROLLBACK TO`) that succeed.
- Disconnecting, editing the connection or quitting with an open transaction asks first and says that uncommitted changes will be lost.

### 6.7 Outcomes
| Outcome | Shown |
| :--- | :--- |
| Rows | Grid or JSON; "1,000 rows · 42 ms", plus "more available" when limited |
| No rows | Column headers and "No rows" |
| Data changed | "3 rows affected · 12 ms" |
| Other statement | "Done · 5 ms" |
| Error | Message, detail, hint and code. When PostgreSQL gives a position, the line and column in the editor, and clicking it moves the caret there |

An error replaces the previous result. A success after a schema-changing query also reloads the schema.

## 7. Suggestions

### 7.1 When they appear
- While typing a word; right after `.`; after the space following `FROM`, `JOIN`, `UPDATE`, `INTO` or `TABLE`; and on `Ctrl+Space`.
- Never inside a string or comment.
- The list hides when the only match is exactly what was typed, so `Enter` still makes a new line.

### 7.2 What is suggested
Only the current query's tokens are used, including those after the caret, so `SELECT | FROM orders` suggests the columns of `orders`. Half-written SQL is normal, so this is a token scan and not a full parser.

| Caret position | Suggestions, best first |
| :--- | :--- |
| Start of a query | Statement keywords: `SELECT`, `INSERT INTO`, `UPDATE`, `DELETE FROM`, `WITH`, `CREATE`… |
| After `FROM`, `JOIN`, `UPDATE`, `INTO`, `TABLE`, or a comma in the `FROM` list | Tables, views, names from `WITH`, schemas. **No columns** |
| After a complete table name | `WHERE`, `JOIN`, `LEFT JOIN`, `GROUP BY`, `ORDER BY`, `LIMIT`, `AS`; for `UPDATE`, `SET` |
| After `SELECT`, `WHERE`, `AND`, `OR`, `ON`, `HAVING`, `BY`, `SET`, an operator, or a comma in those lists | Columns of the query's tables, aliases, functions, then fitting keywords |
| After a complete expression | Keywords that can follow: `FROM` in a select list; `AND`, `OR`, `ORDER BY`… in `WHERE`; `ASC`, `DESC` in `ORDER BY` |
| After `alias.` or `table.` | Columns of that table only |
| After `schema.` | Tables and views of that schema |
| Inside `INSERT INTO t (` | Columns of `t` not listed yet |

- Aliases (`FROM orders o`, `orders AS o`) are resolved. Subqueries use their own tables first, then the outer query's.
- With no table in the query yet, `SELECT |` offers functions, `*`, `DISTINCT`, then all columns labelled with their table.
- `JOIN x ON |` puts foreign-key conditions such as `o.customer_id = c.id` first when the schema has them.

### 7.3 Matching and inserting
- Case-insensitive. Prefix matches come first, then matches at a word part (`cust` finds `is_customer`), then by the order above, then by name. At most 50 items.
- Each item shows its kind and detail: a column's type and table, a table's schema.
- Keywords are inserted in upper case, or lower case if the typed letters are all lower case.
- Names that need quotes get them: mixed case in PostgreSQL, spaces, or reserved words. A PostgreSQL table outside the `search_path` is inserted with its schema.

### 7.4 Schema loading
- Loaded in the background after connecting; the editor is usable at once, and keywords work without it. Queries take priority over a schema load on the shared connection.
- **SQLite:** `sqlite_schema`, `pragma_table_xinfo` and `pragma_foreign_key_list`, for the main and attached databases.
- **PostgreSQL:** `pg_catalog`, for tables, partitioned tables, views, materialized views, foreign tables, columns, foreign keys, functions and the `search_path`. System schemas are left out, except built-in function names.
- Limits: 5,000 tables and 100,000 columns, with a notice if reached.
- A failed load shows "Couldn't read the schema" with **Retry**, and queries still work.

## 8. Results

### 8.1 Results bar
From the left: a **Table | JSON** switch (Table is the default, and the choice is kept per connection for this run), the outcome text, **Load more** when available. On the right: **Download**.

### 8.2 Table view
- `gpui-component`'s `DataTable` with virtual rows and columns, a fixed header and a row-number column that isn't part of the data.
- **Rows:** 28 px, alternating white (`SURFACE`) and light grey (`CHROME`).
- **Header:** column name, with its type in a tooltip.
- **Cells** are one line; line breaks show as spaces, and long text ends in `…`. Numbers align right. `NULL` is muted italic, unlike the text "NULL" or an empty string. Binary shows as `0x` and up to 32 bytes, then the size.
- **Initial column width:** the widest of the header and the first 200 rows, measured in the cell font, plus 24 px padding, kept between **48 and 400 px**. An ID column with one-digit values is narrow, and a description column is wide.
- **Resizing** by dragging: 48 to 1,200 px. Double-clicking the border returns to the initial width. **Load more** keeps the user's widths.

### 8.3 Selecting and copying **[Default]**
| Action | Selects |
| :--- | :--- |
| Click | One cell |
| Drag, or `Shift`+click, or `Shift`+arrows | A block of cells |
| Click a row number; drag or `Shift`+click for more | Whole rows |
| `Ctrl+A` / `Cmd+A` | All loaded rows |

- `Ctrl+C` / `Cmd+C` copies. One cell copies its full value. Several cells copy as tab-separated lines that paste into Excel or Sheets, with values containing tabs, quotes or line breaks quoted. `NULL` copies as empty.
- The context menu has **Copy**, **Copy with headers** and **Copy as JSON**.
- `DataTable` selects only one cell, so the block selection lives in Trlui's table delegate, which draws it and handles the mouse and keys. Dragging past an edge scrolls.

### 8.4 JSON view
- A read-only editor with JSON highlighting, selection and copy, showing an array of objects, indented by two spaces.
- Values:
  - Numbers are written digit for digit, so big integers and decimals keep their precision. Values that aren't valid JSON numbers, such as `NaN`, are strings.
  - Booleans and `NULL` map to JSON. `json` and `jsonb` are embedded as JSON.
  - Binary is a `0x…` string. Everything else is a string.
- Repeated column names get `_2`, `_3`.
- The view shows at most 5 MB, with a notice. Download isn't affected.

### 8.5 Download
- **Table view saves CSV; JSON view saves JSON.** A save dialog suggests `<connection>-<YYYYMMDD-HHMMSS>.csv` or `.json`.
- If every row is loaded, the file is written from memory.
- If more rows exist and the query is replayable, Trlui **runs it again and saves the full result**, streaming to disk. The bar shows the row count and **Cancel**, and the connection is busy meanwhile. **[Default]**
- If more rows exist but the query isn't replayable, only the kept rows are saved, and the message says so.
- The query text is the one that produced the result, even if the editor changed since.
- Data goes to `<file>.part`, renamed when complete. Cancel or failure deletes the `.part` file and leaves any existing file alone.
- **CSV:** UTF-8 without a byte-order mark, header row, commas, CRLF, quoting per RFC 4180. `NULL` is an empty field and an empty string is `""`. Trlui has its own small writer, because the `csv` crate can't write those two differently.

## 9. Value panel
- Double-clicking a cell, or pressing `Enter` on it, opens the panel to the right of the grid or updates it. While it is open, selecting another single cell updates it.
- The header shows the column name, type, **Copy** and **Close**. `Escape` in the grid or panel closes it.
- The full value is shown read-only, selectable, wrapped and in monospace. JSON values are formatted and highlighted, with **Copy** giving the original. Binary is a hex dump of the first 64 KB. `NULL` is muted.
- A new result closes the panel. The JSON view doesn't have one.

## 10. Panel sizes
| Panel | Minimum | Default | Maximum |
| :--- | :--- | :--- | :--- |
| Query editor (height) | 120 px | 40% | All but the results minimum |
| Results (height) | 160 px | 60% | All but the editor minimum |
| Results grid (width) | 320 px | 75% | Full width |
| Value panel (width) | 240 px | 25% | 60% of the results width |

- Handles follow Main §7.2: 4 px to grab, 1 px visible.
- Sizes are saved as fractions, so they survive a window resize, and clamped to these limits.
- The editor, grid, JSON view and value panel show a scroll bar on an axis only when its content overflows.

## 11. Persistence
```text
~/.trlui/
├── databases.json       # connections and Database tab state
└── queries/<db_id>.sql  # one per connection
```
```json
{
  "version": 1,
  "selected": "db_01JG...",
  "ui": { "editor_fraction": 0.4, "value_panel_fraction": 0.25 },
  "connections": [
    {
      "id": "db_01JG...", "name": "shop-dev", "caret": 42,
      "kind": "postgres",
      "host": "localhost", "port": 5432, "database": "shop", "username": "gregory",
      "save_password": true, "ssl_mode": "prefer",
      "ssl_root_cert": null, "ssl_client_cert": null, "ssl_client_key": null,
      "connect_timeout_secs": 10, "read_only": false
    },
    {
      "id": "db_01JH...", "name": "app.sqlite", "caret": 0,
      "kind": "sqlite",
      "path": "/Users/gregory/dev/app/app.sqlite",
      "create_if_missing": false, "read_only": false,
      "foreign_keys": true, "busy_timeout_secs": 5
    }
  ]
}
```
- `ssl_mode` is `disable`, `prefer`, `require`, `verify-ca` or `verify-full`. IDs are `db_` plus a ULID.
- Connections are global, not tied to a project. **[Default]**
- Writes are atomic and debounced as in Main §10.3, and flushed at quit. A corrupt file is moved to `databases.json.corrupt-<timestamp>` with a toast; query files stay. For a **newer version**, the Database tab says to update Trlui and writes nothing, while AI Sessions keeps working.
- `queries/` files whose connection is unknown are left in place, so recovering from a corrupt file never deletes text.
- If a query file can't be saved, a toast that stays open says so and saving is retried on the next change.
- On Unix, both files are created with mode `0600`.

## 12. Quit
Main §11.2 gains:
1. The confirmation also counts running queries, exports and open transactions.
2. Stop queries and exports in parallel with the Claude processes, within the same 6 s, then close connections.
3. Flush `databases.json` and query files along with `config.json`.

## 13. Changes to the main spec and rules
Made in the same commits as the code:
- **Main §1, §2.2, §2.3:** mention the Database tab, the crates and `trlui-db`.
- **Main §7:** window tabs; the resizable panels in §10; the shortcuts in §3 and §5.1.
- **Main §10, §11.2:** the new files, `ui.active_tab`, and quit steps.
- **Main §14:** "No code editor" becomes "No code editor for project files". "No settings UI" stays; the connection form isn't app settings.
- **`.claude/rules/architecture.md`:** `trlui-db` is headless and has the same dependency bans; `DbState` is the only writer of the §11 files.
- **`.claude/rules/safety-and-mvp.md`:** the reworded non-goal; never log passwords, query text or results.
- **`CLAUDE.md`:** the new crate and this spec.

## 14. Testing

### 14.1 Automated
- **Splitting and caret:** every row in §6.2 and every rule in §6.1, for both dialects, plus empty text, CRLF, non-ASCII text, and the caret at both ends.
- **Classes:** each keyword in a string, comment and quoted name; `WITH … DELETE`; `UPDATE` with `WHERE` only in a subquery.
- **Suggestions:** a table of text, caret, expected first items and items that must be absent. It must include "after `FROM` there are no columns".
- **SQLite driver,** on temporary files: all storage types, empty results with columns, the row limit, stopping an endless query within 1 s, read-only, missing file, locked file.
- **PostgreSQL driver:** the same, plus every SSL mode that can be tested, enums, arrays, `numeric`, `jsonb`, cursors inside and outside a user transaction. These run when `TRLUI_TEST_POSTGRES_URL` is set and otherwise print that they were skipped.
- **Export:** quoting, `NULL` versus empty, big numbers, repeated names, and cancel leaving an existing file intact.
- **Store:** round trip, corrupt file, newer version untouched, and no password in the saved file or `Debug` output.
- **UI (`gpui` tests):** form keys and validation, Run and Stop states, tab switching keeps state, block selection and copy.

Tests use `TrluiPaths::from_base` and the in-memory `SecretStore`. They never touch `~/.trlui/` or the real keychain.

### 14.2 Checks to run before building on them
Checked on 2026-12-25 with `sqlx` 0.9.1:
| # | Assumption | Result |
| :--- | :--- | :--- |
| 1 | The chosen `sqlx` features, and `keyring`, bring in no `tokio` | Confirmed. `sqlx` on Windows; `keyring` for Windows, macOS and Linux |
| 2 | SQLite: a progress handler stops an endless query | Confirmed |
| 3 | SQLite: dropping a stream early leaves the connection usable | Confirmed |
| 4 | SQLite: `prepare` gives columns for an empty result; expressions have no declared type, so use the value's type | Confirmed |
| 5 | PostgreSQL: `raw_sql` returns text for every type | Read in the source, **not run** |
| 6 | PostgreSQL: the cursor steps in §6.5 work through `raw_sql` | **Not run** |
| 7 | PostgreSQL: `pg_cancel_backend` from a second connection stops the query and leaves the first usable | **Not run** |
| 8 | PostgreSQL: the transaction test in §6.6 | **Not run** |

`sqlx`'s own `is_in_transaction()` doesn't notice a `BEGIN` sent as SQL, so it must not be used.

Checks 5–8 need a PostgreSQL server and are the first work of milestone 3. If one fails, update this spec before continuing.

### 14.3 By hand
On Windows and macOS: compare a screenshot with the AI Sessions tab (`.claude/rules/ui-style.md`); scroll 100,000 rows by 50 columns; run a slow query while a Claude session works; restart and find the text, sizes and connection restored.

## 15. Milestones
Each one is a task in `.tasks/`, leaves the app working and has its own tests.
1. **SQL core** (`trlui-db`: lexer, splitting, caret, classes). No UI.
2. **Storage and SQLite driver:** §11, secrets, connect, run, stop, limit, schema.
3. **PostgreSQL driver:** checks 5–8 first, then the same features plus TLS and transactions.
4. **Tabs, top bar and connection form:** §3, §4.
5. **Editor and running:** §5, §6, with a plain result list.
6. **Results:** grid, selection, JSON view, value panel, download (§8–§10).
7. **Suggestions:** §7.
8. **Quit, docs and hand testing:** §12, §13, §14.3.

1 comes first, then 2. After 2, milestones 3 and 4 can run in parallel: the driver interface and stored types are settled in 2, so the PostgreSQL form is built against them and works live once 3 lands. 5 needs 4; 6 and 7 need 5 and can run in parallel; 8 is last. Milestone 3 needs a PostgreSQL server.

## 16. Defaults awaiting confirmation
| # | Topic | Default |
| :--- | :--- | :--- |
| 1 | Run key | `Ctrl+Enter` / `Cmd+Enter`; `Enter` is a new line (§5.1) |
| 2 | Passwords | OS credential store, with a "Save password" option (§4.3) |
| 3 | Destructive queries | Ask before `DROP`, `TRUNCATE`, and `DELETE` or `UPDATE` without `WHERE` (§6.4) |
| 4 | Large results | 1,000 rows, then **Load more**; download runs the query again for the full result (§6.5, §8.5) |
| 5 | Query text | One text per connection, no query tabs (§5) |
| 6 | Copying | Cells, blocks and rows, tab-separated (§8.3) |
| 7 | Connection form | Dialog, with the fields in §4.2 |
| 8 | SSH tunnel | Not in this version (§1.3) |
| 9 | Table list | None; a **Refresh** button for the schema (§1.3, §4.1) |
| 10 | Value panel | View and copy only (§9, §1.3) |
| 11 | Connections | Shared by all projects (§11) |
