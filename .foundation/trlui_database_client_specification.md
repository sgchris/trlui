# Technical Specification: Trlui Database Client

Spec revision 7 · 2026-12-27 · Status: **implemented**

This file specifies the Database tab. Everything else is in the [main specification](./trlui_technical_specification.md), written here as "Main §N". Where the two disagree about the Database tab, this file wins.

Items marked **[Default]** are proposals the owner has seen and not objected to, but not explicitly confirmed. §16 lists all decisions.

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
- SSH tunnels.
- A tree of tables, or any schema browser. **[Default]**
- Editing data in the results grid or value panel. **[Default]**
- Reordering query tabs, moving them between connections, reopening a closed one, or a limit on their number.
- Running a whole script or a text selection; one run is one query.
- Encrypting saved passwords (§4.3).
- Query history, saved snippets, bound parameters, charts, SQL formatting.
- Giving Claude access to connections: the AI chat (§17) sees the schema and the query text, and runs nothing.

### 1.4 What would make it a failure
- Running a different query from the one the user meant.
- Losing query text.
- A download that silently misses rows.
- Showing a password in a log or error, or storing it anywhere but `databases.json`.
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
| `url` **2** | `trlui-db` | Parsing a pasted `postgres://` URL. |
| `gpui-component` feature `tree-sitter` | `trlui-app` | JSON highlighting. SQL uses Trlui's own lexer (§5.2). |
| `lsp-types` **0.97** | `trlui-app` | The editor's completion items. |

### 2.3 Modules
```text
crates/trlui-db/src/
├── model.rs         # ConnectionId, ConnectionConfig, Column, Cell, ResultSet, DbError
├── store.rs         # databases.json, query text files (§11)
├── sql/lexer.rs     # tokens with byte ranges; dialect-aware
├── sql/statements.rs# splitting, query at caret (§6.1, §6.2)
├── sql/highlight.rs # token kinds for colouring (§5.2)
├── sql/classify.rs  # read-only, destructive, schema-changing (§6.3)
├── sql/complete.rs  # suggestions (§7)
├── driver/{mod,sqlite,postgres}.rs  # connect, run, cancel, load schema
├── spool.rs         # temporary file for rows past the display limit (§6.5)
└── export.rs        # CSV, JSON, TSV writers
crates/trlui-app/src/
├── shell/      # window frame, tabs, quitting, the Screen trait (§3)
├── database/   # the whole Database screen: state, sessions, views, shortcuts
└── state/, ui/ # the AI Sessions screen, as today
```

### 2.4 Threading and ownership
- `DbState` is one GPUI entity. It is the only writer of the files in §11, as `AppState` is for `config.json`.
- `DbSession` is one entity per query tab used since launch. It owns the tab's database link, connection state, schema, running query and last result. Switching tabs or connections keeps the others' results and running queries.
- All driver and file work runs on GPUI's background executor. The main thread never waits for it.
- Each tab has **one** database connection of its own, so `BEGIN`, temporary tables and `SET` behave as in any SQL console.

## 3. Window tabs

### 3.1 Independent screens
Each tab is a **screen** that stands on its own, so more can be added later without touching the others.
- **The window frame** (`Shell`) owns the title bar, the tabs, the window position and the order of quitting. It knows a screen only through the `Screen` trait: id, title, icon, view, focus, unfinished work, shutdown, kill and flush.
- **A screen owns everything else it needs:** its state, its files, sidebar, banners, shortcuts, notifications and running work. It keeps running while hidden.
- **Screens never refer to each other**, and the frame never refers to a screen's types. Only `main.rs` lists the screens. An automated test checks this.
- A problem in one screen, such as an unreadable `databases.json` or a query that won't stop, doesn't keep the others from working, saving or quitting.
- `config.json` still has one writer, `AppState`. The frame stores the active tab and window position through a small interface.
- **Adding a tab:** write its module, implement `Screen`, and add one line to the list.

This is a structure inside the app, not a plugin system. Tabs can't be added, removed or reordered by the user.

### 3.2 Behaviour
- The title bar shows **AI Sessions** and **Database** after the app name. The active tab has the selection background and accent text. Tabs don't start a window drag.
- `Cmd+1` / `Cmd+2` switch tabs (`Ctrl+1` / `Ctrl+2` off macOS), and so on up to 9, in the order shown. As in Main §7.6, off macOS these don't fire while a terminal has focus.
- The active tab's id is saved as `config.ui.active_tab` (`"sessions"` or `"database"`, default `"sessions"`). An unknown id opens the first tab.
- Switching tabs hides a view and doesn't destroy it. Sessions, terminals and queries keep running, and focus returns to where it was.
- The sidebar, its toggle, the tool banners and the session shortcuts belong to AI Sessions and appear only there.
- An `open_path` request (Main §3.5) switches to AI Sessions.

## 4. Connections

### 4.1 Layout
```text
┌ Trlui   [AI Sessions] [Database] ────────────────────────── ─ □ × ┐
├───────────────────────────────────────────────────────────────────┤
│ [● shop-dev ▾]  [refresh]                Ctrl+Enter  [▶ Run query] │
├───────────────────────────────────────────────────────────────────┤
│ [Tab 1 ×] [● orders] [Tab 3] [+]                                  │
├───────────────────────────────────────────────────────────────────┤
│ 1  SELECT * FROM orders WHERE total > 100;                        │
│ 2                                                                 │
│ 3  SELECT id, name FROM customers                                 │
├═══════════════════════════════════════════════════════════════════┤
│ [Table|JSON]  First 500 rows · 42 ms                      [⧉] [⤓] │
├───────────────────────────────────────────────┬───────────────────┤
│ id │ name      │ created_at                    ║ name          [×] │
│  1 │ Ada       │ 2026-01-02 10:00              ║ Ada               │
└───────────────────────────────────────────────┴───────────────────┘
```
The top bar is a fixed 44 px and the tab row below it a fixed 36 px. They are the only regions that don't resize.

**Connection selector:** shows a state dot and the connection name. The menu lists connections by name with their type and a short target (`localhost:5432/shop`, or the file path). Each row has **Edit**, **Duplicate** and **Delete** on hover or focus. Below a divider is **New connection…**.

| State | Dot | Top bar text |
| :--- | :--- | :--- |
| Disconnected | idle grey | — |
| Connecting | accent, pulsing | "Connecting…" with **Cancel** |
| Connected | accent | — |
| Failed | red | Short error; full text in the results area with **Retry** and **Edit connection** |

- Selecting a connection connects its active tab. At startup the last one is selected, but it connects only when the Database tab is first shown.
- A tab's link stays open until the tab is closed, the connection is edited or deleted, or the app quits. The selector menu also has **Disconnect**.
- Any number of connections can exist, including several of the same type, such as two PostgreSQL and two SQLite. Each has its own query tabs, tied to its ID and not its type, name or address.
- With no saved connections, the tab shows an empty state with a **New connection** button.
- **Refresh** reloads the schema used for suggestions in every connected tab (§7.4). **[Default]**
- While the active tab has a transaction open, the bar shows an amber "Transaction open" label (§6.6).
- **Disconnect**, **Edit** and **Delete** act on all of the connection's tabs, and their warnings count work in any of them. A login typed after a rejection is used by every tab of the connection that isn't connected.
- In the connection list, the dot is the best state of the tabs: connected, then connecting, then failed, then disconnected. The selector's own dot and the top bar show the active tab.

**Query tabs**
- Each connection has its own row of tabs, always shown, even with one tab, ending with **+**. Changing the connection shows its own tabs.
- Each tab has its own text, caret, scroll position, result, Table/JSON choice, database link and transaction. Tabs run queries at the same time.
- Tabs, names, order, texts and each connection's active tab are restored after a restart. Results are not.
- A new tab is named `Tab N`, one more than the highest `Tab N` among the connection's open tabs.
- **Rename** by double-click or the right-click menu. `Enter` or clicking away saves, `Escape` cancels, and a blank name keeps the old one. Two tabs may share a name.
- A click selects, `×` or a middle-click asks to close, and **+** adds a tab at the end and puts the caret in it. A tab opens its link when it is first shown.
- **Closing always asks**, even for an empty tab. The dialog says the tab and its query text are deleted for good, and names a running query, a download and uncommitted changes. It starts on **Close tab**, so `Enter` closes.
- The tab to the right becomes active, or the one to the left when there is none. Closing the last tab leaves a new, empty `Tab 1`.
- An 8 px dot before the name is accent while the tab's query runs or its download runs the query again, and amber while its transaction is open; accent wins.
- Tabs are 28 px high and at most 180 px wide, with the full name in a tooltip. When they don't fit they scroll sideways, **+** stays at the right edge and the active tab is scrolled into view.

### 4.2 Connection form **[Default]**
A centered dialog, 520 px wide, using the existing dialog components. A dialog keeps the query visible behind it and matches the rest of the app. The first field is a **PostgreSQL | SQLite** switch; changing it keeps what was typed for the other type. The type can't be changed when editing.

**PostgreSQL**
| Field | Default | Rules |
| :--- | :--- | :--- |
| Name | `<database>@<host>` until edited | Required, unique ignoring case |
| Host | `localhost` | Required |
| Port | `5432` | 1–65535 |
| Database | empty | Required |
| Username | empty | Optional. Empty: the name of the user logged in to this computer is sent, as `psql` does, and is shown as the field's hint |
| Password | empty | Optional. Masked, with a show button |
| Save password | on | Off: kept in memory only, until the app quits |
| SSL mode | Prefer | See below |
| CA certificate | empty | File. Shown for Require, Verify CA and Verify full |
| Client certificate, Client key | empty | Files, both or neither. Shown for every mode but Disable |
| Connection timeout | 10 s | 1–300 |
| Read-only | on | §6.4 |

**Paste URL** fills the fields from `postgres://user:pass@host:port/db?sslmode=…`; the user and password parts are optional. It reads `sslmode`, `sslrootcert`, `sslcert` and `sslkey`, and names any parameter it ignores.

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
| Read-only | on | §6.4 |
| Enforce foreign keys | on | `PRAGMA foreign_keys` |
| Busy timeout | 5 s | 0–300. How long to wait when another program has locked the file |

**Buttons:** **Test connection** on the left; **Cancel** and **Save** on the right.
- **Test** uses the form's current values, saves nothing, and shows "Connected · PostgreSQL 17.2 · 38 ms" or the error inline. It never creates a SQLite file: with "create" on and no file, it checks that the folder exists and is writable.
- **Save** validates, stores and closes. A new connection is then selected and connects. Saving doesn't require a passing test.
- `Enter` saves, `Escape` cancels, and the first empty required field gets focus.
- Editing an open connection reconnects it. If a query is running or a transaction is open, Trlui asks first.

### 4.3 Usernames and passwords
- **Passwords are stored as plain text** in `~/.trlui/databases.json`, with the rest of the connection. This is the owner's decision for this version, made after considering encryption. Anyone who can read that file, or a copy or backup of it, can read the passwords. On Unix only the user can read the file (§11).
- **Possible later step, not in this version:** encrypt the `password` value inside `databases.json`, with the key held by the operating system (DPAPI on Windows, Keychain on macOS, Secret Service on Linux). It would change only this section and §11, and could encrypt saved passwords automatically on first start.
- **Both are optional.** Trlui connects with what it has and never asks beforehand. This suits servers that trust local connections or use client certificates. SQLite has no login.
- PostgreSQL's protocol always carries a username, so an empty one means the computer's username (§4.2).
- If the server rejects the login, a small dialog shows the error and asks for a username and password, with **Save password**. **Cancel** leaves the connection in the Failed state. This is also how an unsaved password is asked for after a restart.
- Only the connection's own settings decide the login. Username and password are always set explicitly on the driver, as empty text when there is no password, so `PGUSER`, `PGPASSWORD` and `~/.pgpass` have no effect.
- `PGHOSTADDR`, `PGOPTIONS`, `PGSSLROOTCERT`, `PGSSLCERT` and `PGSSLKEY` can't be overridden. While one of them would apply to a connection, it is refused with a message that names the variable.
- Passwords and full connection URLs never appear in logs, errors or `Debug` output. Query text and results are never logged.

### 4.4 Delete and duplicate
- **Delete** asks for confirmation and names what is removed: the connection, its saved password and the query texts of its tabs. The database is untouched.
- **Duplicate** opens the form with copied values and the name "`<name>` copy". A saved password is copied too. Tabs and query texts aren't.

## 5. Query editor
- `gpui-component`'s `Editor` in SQL mode: monospace 13 px, line numbers, undo and redo, find, no line wrapping, scroll bars on both axes when needed.
- **Each query tab has its own text**, holding any number of queries. Changing the tab or connection saves the current text and shows the other text exactly as it was left, with its caret and scroll position. Its last result comes back too, for as long as the app runs.
- Text is saved 500 ms after the last change, when switching tab or connection and at quit. Running a query never changes it.
- The editor works while disconnected and while a query runs.
- The query that would run (§6.2) has a thin accent bar beside its lines, so the user sees the target before running it. There is no bar when nothing would run.

### 5.1 Keys
| Key | Action |
| :--- | :--- |
| `Ctrl+Enter` (`Cmd+Enter` on macOS) | Run the query at the caret |
| `Enter` | Accept the highlighted suggestion. With no suggestions open, new line |
| `Tab` | Accept the highlighted suggestion. With no suggestions open, indent |
| `Up` / `Down` | Move through suggestions while they are open |
| `Ctrl+Space` | Show suggestions |
| `Ctrl+D` (`Cmd+D`) | Duplicate the line, or the selected lines |
| `Escape` | Close suggestions |
| Deleting inside a word | The suggestions follow, opening if they were closed |
| `Ctrl+.` (`Cmd+.`) | Stop the running query |
| `Ctrl+T` (`Cmd+T`) | New query tab |
| `Ctrl+W` (`Cmd+W`) | Close the query tab. On macOS it replaces closing the window while the Database screen has focus |
| `Ctrl+Tab`, `Ctrl+Shift+Tab` | Next, previous query tab, wrapping |

The component accepts a suggestion on `Enter` and indents on `Tab`. Trlui binds both keys in a deeper key context for this editor: each passes the component's accept action to `route_overlay_action`; if that reports nothing open, `Tab` indents and `Enter` inserts a line.

### 5.2 Syntax highlighting
- **Each query is coloured on its own.** An unfinished or invalid query never affects the ones around it. Here both lines are coloured correctly:
  ```sql
  select * from

  update my_table set x = '10'
  ```
- Highlighting uses the lexer from §6.1, installed with the editor's `set_highlighter_factory`. It doesn't use a SQL grammar, because a grammar parses the whole text and lets one broken query spoil the next. The lexer needs no valid SQL, and it starts fresh after every blank line, so an unclosed quote is contained as well.
- Token kinds: keyword, function, string, number, comment, quoted identifier, parameter, operator, plain name. Variable names and placeholders (§6.8) have the parameter colour, inside strings too. Keywords are coloured in any letter case, using the connection's dialect.
- Colours come from the theme (`theme.rs`), with comments muted. Only the text between the blank lines around an edit is lexed again, so typing stays fast in long texts.

## 6. Running queries

### 6.1 Splitting text into queries
A query ends at a **semicolon** or a **blank line** (a line with only whitespace).
- A semicolon doesn't split inside a string, a quoted identifier, a comment, or a PostgreSQL dollar-quoted body (`$$…$$`, `$tag$…$tag$`).
- A semicolon doesn't split inside the body of `CREATE TRIGGER … BEGIN … END` (SQLite) or `BEGIN ATOMIC … END` (PostgreSQL). `CASE … END` nesting is counted.
- A blank line **always** splits, even inside a string, block comment or function body. This is the owner's rule, and it means an unclosed quote can't swallow the queries below it.
- **Comments** are supported: `--` to the end of the line, and `/* … */` (which can nest in PostgreSQL). Quotes and semicolons inside a comment mean nothing, so `-- don't; stop` is safe.
- A line with only a comment is not a blank line, so it doesn't split a query.
- A comment belongs to the query that follows it, or to the query before it when it starts on the same line as that query's end (`SELECT 1; -- note`). A block with only comments isn't a query.
- A variable definition (§6.8) is not a query. It ends at its optional `;` or at the end of its line.
- The text sent excludes the final semicolon and surrounding whitespace.

### 6.2 Which query runs
Rules, in order; the first match decides:
1. **Caret on a blank line.** Look only at the line directly above and the line directly below.
   - Exactly one has text: run the query nearest the caret on that side, meaning the last query of the line above or the first of the line below.
   - Both have text: run nothing. Message: "The caret is between two queries. Move it into the one you want to run."
   - Neither has text: run nothing. Message: "No query at the caret."
2. **Caret inside a query**, from its first character to just after its semicolon, or in a comment that belongs to it: run it.
3. **Caret elsewhere on a line with text**: run the nearest query before it on that line, otherwise the nearest after it on that line.
4. Otherwise run nothing: "No query at the caret."

With the caret on a definition (§6.8), nothing runs: "This line defines a variable. Move the caret into a query." On a blank line, a definition doesn't count as a neighbour: with a query on the other side, the query runs.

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
| `-- newest\| first` ⏎ `SELECT 1` | `SELECT 1` |
| `SELECT 1; -- no\|te` ⏎ `SELECT 2` | `SELECT 1` |

Messages appear in the results bar, not as dialogs. The previous result stays.

### 6.3 Query classes
Decided from tokens, ignoring strings, comments and quoted identifiers:
- **Replayable** (safe to run again for a download): starts with `SELECT`, `VALUES`, `TABLE` or `WITH`, and contains none of `INSERT`, `UPDATE`, `DELETE`, `MERGE`, `INTO`. A match such as `FOR UPDATE` makes a query non-replayable, which is the safe side.
- **Destructive:** `DROP`, `TRUNCATE`, or a `DELETE` or `UPDATE` statement with no `WHERE` at its own nesting level, including inside a `WITH`.
- **Schema-changing:** starts with `CREATE`, `ALTER` or `DROP`.

A `SELECT` can call a function that writes. Trlui can't detect that, so downloading a cut result would call it again. The button's tooltip then says "Runs the query again to save every row".

### 6.4 Safety
- Every query that writes asks first, showing the query. A long one is cut with `...`, and a tooltip shows all of it. **Cancel** has the focus.
  - A destructive one says what it does, "This deletes every row in `orders`. Run it?", with **Run anyway**.
  - Any other says "This query changes the database. Run it?", with **Run query**.
  - A statement not known to only read counts as writing. Reads, transaction commands, `SET` and reading `PRAGMA`s don't ask. A `SELECT` that calls a writing function can't be detected.
- **Read-only connections** open SQLite in read-only mode, and set `default_transaction_read_only=on` for PostgreSQL. The database reports the error. This guards against accidents; it isn't a permission system, since a PostgreSQL user can turn the setting off with SQL.

### 6.5 Execution
**Run query** connects first if needed. While a query runs, the button becomes **Stop**, elapsed time is shown, and the tab accepts no second query. Other tabs are unaffected; on SQLite, a tab that holds the write lock makes a write in another end with the database's "locked" error after the busy timeout.

**Common steps**
1. `prepare` the query to get column names and types. This is what lets an empty result still show its columns.
2. Run it with `sqlx::raw_sql`. Values arrive as they are stored (SQLite) or as PostgreSQL's own text, so every type can be displayed, including extensions and enums. A PostgreSQL row doesn't name a custom type, so type names come from step 1.
3. If `prepare` fails because the database can't prepare that kind of statement, run it directly and take columns from the first row. Any other error is the query's error. Inside a PostgreSQL transaction every `prepare` error is the query's error, since it has aborted the transaction.

PostgreSQL `COPY … FROM STDIN` and `COPY … TO STDOUT` are refused before they are sent: they need a protocol that isn't spoken, and would leave the connection waiting.

**Row limit:** the first **500 rows** are shown and the rest is cut. There is no paging; **Download** saves every row (§8.5).
- **SQLite, replayable:** read 501 rows and drop the stream.
- **PostgreSQL, replayable:** run `DECLARE trlui_cur NO SCROLL CURSOR FOR <query>`, `FETCH FORWARD 501`, `CLOSE`, wrapped in `BEGIN … COMMIT` when no transaction is open. On any error in a transaction Trlui opened, `ROLLBACK`. In the user's own transaction, never `COMMIT` or `ROLLBACK`.
- The 501st row only shows that more exist; it is not displayed.
- **Not replayable, but returns rows** (such as `UPDATE … RETURNING`, `EXPLAIN` or `PRAGMA`): the query can't be repeated for a download, so it is read to the end once. Rows after the first 500 go to a temporary **spool file**, `~/.trlui/tmp/<ulid>.rows` (mode `0600` on Unix). It is deleted when the result is replaced, the connection is deleted, or the app quits; leftovers are deleted at startup.
- If the spool file can't be written, the query still finishes. The bar says why, and **Download** is disabled, since the file would be incomplete.
- At most 200 MB of values are kept in memory. Past that, fewer than 500 rows are shown, with a notice, and downloads still have every row.

**Stop**
- **SQLite:** a progress handler, called every 1,000 steps, checks a cancel flag and interrupts the query.
- **PostgreSQL:** read `pg_backend_pid()` after connecting. To stop, open a second connection with the same settings and run `pg_cancel_backend(<pid>)`. The server ignores it between two statements, so the driver also checks for a Stop before each one, including each batch of a download. A run waits for a signal that is being sent, and then runs `select 1`, so that a late one can't stop the next query.
- If the query hasn't ended after 5 s, close the connection and show "Disconnected to stop the query".
- A stopped query shows "Stopped after 3.2 s" and keeps the previous result.

**Connection lost:** the state becomes Disconnected and the error is shown. Trlui never re-sends a query by itself, since it may already have taken effect. The next run reconnects first.

### 6.6 Transactions
- Each query commits on its own unless the user runs `BEGIN`.
- **PostgreSQL:** after each query, `SELECT now() <> statement_timestamp()` is true inside an open transaction. Error `25P02` means a failed one, and the label then reads "Transaction failed. Run ROLLBACK".
- **SQLite:** track `BEGIN`, `COMMIT`, `END` and `ROLLBACK` (but not `ROLLBACK TO`) that succeed.
- Closing a tab, disconnecting, editing the connection or quitting with an open transaction asks first and says that uncommitted changes will be lost.

### 6.7 Outcomes
| Outcome | Shown |
| :--- | :--- |
| Rows | Grid or JSON; "42 rows · 12 ms", or "First 500 rows · 42 ms" when cut. When the total is known from a spool file: "First 500 of 8,120 rows" |
| No rows | Column headers and "No rows" |
| Data changed | "3 rows affected · 12 ms" |
| Other statement | "Done · 5 ms" |
| Error | Message, detail, hint and code. When PostgreSQL gives a position, the line and column in the editor, and clicking it moves the caret there |

An error replaces the previous result. A success after a schema-changing query also reloads the schema.

### 6.8 Variables
A value defined once in a query tab and used in the queries below it. The app fills it in; the database never sees the variable.

```sql
c_id := 10            -- the test company
c_name := "Acme"      -- quotes mean text

select * from logs
where company_id = {{c_id}}
  and company = {{c_name}}
  and message = 'company {{c_name}} log'
```

Sent: `company_id = 10`, `company = 'Acme'`, `message = 'company Acme log'`.

Status: **Confirmed** by the owner, or **Proposed** (added while planning, open to change).

| Topic | Rule | Status |
| :--- | :--- | :--- |
| Definition | `name := value` on one line. A name is a letter or `_`, then letters, digits or `_`; letter case matters. | Confirmed |
| Comment | A comment after the value is ignored. `--` inside quotes is part of the value. | Confirmed |
| Placeholder | `{{name}}`; spaces just inside the braces are allowed. | Confirmed |
| Text value | `"Acme"` and `'Acme'` are the same. Outside a string it is sent in single quotes. Inside a string or quoted name it goes in without its quotes, and the surrounding quote character is escaped. | Confirmed |
| Other values | `10`, `(1, 2, 3)`, `now()`, `orders` go in exactly as written. A table name is therefore written without quotes. | Confirmed |
| Missing variable | The query isn't sent, also when the placeholder is inside a string. | Confirmed |
| Comments in the query | Placeholders in them are ignored. | Confirmed |
| Scope | A definition applies to the queries below it in the same tab; the last one above the query wins. | Confirmed |
| Variables in values | A value may use other variables: after `x := 10`, `z := where x = {{x}}` gives `where x = 10`. Each name takes the last definition above the **query**, so a later `x` also changes `z`, and the order of definitions doesn't matter. | Confirmed |
| Inner values | A value that is only `{{a}}` is `a`, text or not. A quoted value stays text. Inner values follow the same quoting, spacing and safety rules as in a query. | Proposed |
| `=` in a value | Everything after the first `:=` is the value, `=` included (`op := =`). The comment and `;` rules still apply. | Confirmed |
| Run on a definition | Nothing runs, with a message. | Confirmed |
| Safety | The write check, its dialog and **Download** use the filled-in query. | Confirmed |
| Editor | Definition names and placeholders have the parameter colour, inside strings too. An error's line and column point at the editor's text; one inside a value points at its placeholder. | Confirmed |
| Where one can start | At the start of a block, after a `;`, or after another definition. An optional `;` ends it. A blank line before the first query isn't needed. | Proposed |
| Bad value | An empty value, an unclosed quote, or a value that leads back to its own name: queries that use the variable aren't sent. | Proposed |
| Caret on a blank line between a definition and a query | Runs the query; the definition doesn't count as a neighbour. | Proposed |
| Suggestions | None on a definition line or inside `{{…}}`. | Proposed |

**Known limit:** the PostgreSQL array text `'{{abc}}'` reads as a placeholder. `'{ {abc} }'` means the same to PostgreSQL and works. `'{{1,2},{3,4}}'` is not affected.

**Non-goals:** sharing them between tabs, suggesting their names, a panel for them.

**Messages (exact):**
- `` `c_id` is not defined above this query. ``
- `` `a` and `b` are not defined above this query. `` (three or more: `` `a`, `b` and `c` ``; in order of first use, each once)
- `` The value of `c_id` is missing or not finished. ``
- `` `c_id` uses itself, so it has no value. ``
- `The values of the variables split this query in two. Nothing was run.`
- `` The value of `c_id` would end the text it is put in. Nothing was run. `` (such as `]` in `[{{c_id}}]`, or `$$` in `$${{c_id}}$$`)
- A value put outside quotes gets a space where it would otherwise join what is beside it into something else, such as a comment. Names and numbers still join: `tbl_{{n}}`.
- `This line defines a variable. Move the caret into a query.`

## 7. Suggestions

### 7.1 When they appear
- While typing a word; right after `.`; after the space following `FROM`, `JOIN`, `UPDATE`, `INTO` or `TABLE`; and on `Ctrl+Space`.
- Never inside a string or comment.
- The first item is highlighted, so `Tab` or `Enter` alone accepts it (§5.1).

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
- Case-insensitive. Prefix matches come first, then matches at a word part (`cust` finds `is_customer`), then the words used most recently, then by the order above, then by name. At most 50 items. A foreign-key condition stays first, and `GROUP BY` and the like go by their first word.
- A word is used when it is typed to its end or taken from the list. Only keywords, functions and names of the schema are kept, never a value: the last 200, in `databases.json` as `recent`, shared by all connections.
- Each item shows its kind and detail: a column's type and table, a table's schema.
- Keywords are inserted in upper case, or lower case if the typed letters are all lower case.
- Names that need quotes get them: mixed case in PostgreSQL, spaces, or reserved words. A PostgreSQL table outside the `search_path` is inserted with its schema.

### 7.4 Schema loading
- Loaded in the background after connecting; the editor is usable at once, and keywords work without it. Queries take priority over a schema load on the tab's connection.
- A schema-changing query reloads its own tab's schema and that of the connection's other connected tabs. A change made in an open transaction reaches them only on a **Refresh** after `COMMIT`.
- **SQLite:** `sqlite_schema`, `pragma_table_xinfo` and `pragma_foreign_key_list`, for the main and attached databases.
- **PostgreSQL:** `pg_catalog`, for tables, partitioned tables, views, materialized views, foreign tables, columns, foreign keys, functions and the `search_path`. System schemas are left out, except built-in function names.
- Limits: 5,000 tables and 100,000 columns, with a notice if reached.
- A failed load shows "Couldn't read the schema" with **Retry**, and queries still work.

## 8. Results

### 8.1 Results bar
From the left: a **Table | JSON** switch (Table is the default, and the choice is kept per tab for this run), the outcome text. On the right: the **Copy** and **Download** icon buttons.

### 8.2 Table view
- `gpui-component`'s `DataTable` with virtual rows and columns, a fixed header and a row-number column that isn't part of the data.
- **Rows:** 28 px with zebra backgrounds (§8.6). No lines between rows; columns are separated by a 1 px `BORDER` line.
- **Header:** column name, with its type in a tooltip.
- **Cells** are one line; line breaks show as spaces, and long text ends in `…`. Numbers align right. `NULL` is muted italic, unlike the text "NULL" or an empty string. Binary shows as `0x` and up to 32 bytes, then the size.
- **Initial column width:** the widest of the header and the first 200 rows, measured in the cell font, plus 24 px padding, kept between **48 and 400 px**. An ID column with one-digit values is narrow, and a description column is wide.
- **Resizing** by dragging: 48 to 1,200 px. Double-clicking the border returns to the initial width.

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
- **Each row is one JSON object:** the property name is the column name, and the value is the cell's value. Objects follow one another, indented by two spaces, with no surrounding array:
  ```json
  {
    "id": 1,
    "name": "Ada",
    "address": {
      "city": "London",
      "tags": ["home", "billing"]
    }
  }
  {
    "id": 2,
    "name": "Grace",
    "address": null
  }
  ```
- **JSON values are nested**, not shown as quoted strings. This covers PostgreSQL `json` and `jsonb`, and any text value that parses as a JSON object or array, because SQLite stores JSON as text. Text such as `123` or `true` stays a string, since it is probably just text. Digits and key order are kept as stored.
- **Zebra by record:** every line of a record has the same background, and it alternates from one record to the next (§8.6).
- Other values:
  - Numbers are written digit for digit, so big integers and decimals keep their precision. Values that aren't valid JSON numbers, such as `NaN`, are strings.
  - Booleans and `NULL` map to JSON. Binary is a `0x…` string. Everything else is a string.
- Repeated column names get `_2`, `_3`.
- It is a read-only editor with JSON highlighting, so text can be selected and copied across records. The backgrounds use the editor's line decorations.
- The view shows at most 5 MB, cut at a whole record, with a notice. A first record larger than that isn't shown, and the notice says so. Download isn't affected.

### 8.5 Download

**Copy** puts the rows on the clipboard in the format Download would save: CSV in the Table view, JSON in the JSON view. It takes every row the app holds, spooled ones too; when the result has more, it says how many it copied. Above 50 MB of text it copies nothing and says to download.
- **Table view saves CSV; JSON view saves JSON.** A save dialog suggests `<connection>-<YYYYMMDD-HHMMSS>.csv` or `.json`.
- **The file always has every row of the result**, not only the 500 shown:
  - Nothing was cut: written from memory.
  - Cut, and the query is replayable: Trlui runs it again and streams the full result to disk. Rows may have changed since the query first ran.
  - Cut, and not replayable: written from memory plus the spool file. The query is not run again.
- The bar shows the row count and **Cancel** while saving. If the query runs again, the connection is busy meanwhile. If saving fails partway, no file is left, so a partial file can't pass for a full one.
- The query text is the one that produced the result, even if the editor changed since.
- Data goes to `<file>.part`, renamed when complete. Cancel or failure deletes the `.part` file and leaves any existing file alone.
- **JSON:** one array of the objects in §8.4, so the file is valid JSON.
- **CSV:** UTF-8 without a byte-order mark, header row, commas, CRLF, quoting per RFC 4180. `NULL` is an empty field and an empty string is `""`. Trlui has its own small writer, because the `csv` crate can't write those two differently.

### 8.6 Zebra colour
- Odd records are `SURFACE` (`#FFFFFF`). Even records use a new token, **`STRIPE` = `#F8F8FB`**: a very light grey with the cool tint of the other greys, and lighter than the chrome (`#F5F5F9`). It should separate records without drawing the eye.
- The table and JSON views use the same token. The table gets it through the theme's `table_even`.
- Selection (`SELECTION_BG`) and hover (`HOVER`) paint over the stripe and stay clearly stronger than it.
- Check it on a screenshot on both a Windows and a macOS display. If the stripe can't be seen, darken it, but never past `CHROME`.

## 9. Value panel
- Double-clicking a cell, or pressing `Enter` on it, opens the panel to the right of the grid or updates it. While it is open, selecting another single cell updates it.
- The header shows the column name, type, **Copy** and **Close**. `Escape` in the grid or panel closes it.
- The full value is shown read-only, selectable, wrapped and in monospace. A text value over 5 MB shows its first 5 MB, unformatted, with a notice; **Copy** gives all of it. JSON values, by the rule in §8.4, are formatted and highlighted, with **Copy** giving the original. Binary is a hex dump of the first 64 KB. `NULL` is muted.
- A new result closes the panel. The JSON view doesn't have one.

## 10. Panel sizes
| Panel | Minimum | Default | Maximum |
| :--- | :--- | :--- | :--- |
| Query editor (height) | 120 px | 40% | All but the results minimum |
| Results (height) | 160 px | 60% | All but the editor minimum |
| Results grid (width) | 320 px | 75% | Full width |
| Value panel (width) | 240 px | 25% | 60% of the results width |
| AI chat (width, §17) | 260 px | 360 px | 640 px |

- The editor and results share the height below the title bar, the top bar and the tab row.
- Handles follow Main §7.2: 4 px to grab, 1 px visible.
- Sizes are saved as fractions, so they survive a window resize, and clamped to these limits. The AI chat width is saved in pixels.
- The editor, grid, JSON view and value panel show a scroll bar on an axis only when its content overflows.

## 11. Persistence
```text
~/.trlui/
├── databases.json       # connections, their query tabs and Database tab state
├── queries/<tab_id>.sql # one per query tab
├── db_chats.json        # the AI chats of each connection (§17)
├── db-chats/<id>.jsonl  # their transcripts, as Main §10.2
├── db-ai/               # empty; the chats' `claude` runs here
└── tmp/<ulid>.rows      # spool files, never kept across runs (§6.5)
```
```json
{
  "version": 2,
  "selected": "db_01JG...",
  "ui": { "editor_fraction": 0.4, "value_panel_fraction": 0.25, "chat_width": 360, "chat_open": true },
  "connections": [
    {
      "id": "db_01JG...", "name": "shop-dev",
      "tabs": { "active": "tab_01JG...", "items": [
        { "id": "tab_01JG...", "name": "Tab 1", "caret": 42, "scroll_line": 0 },
        { "id": "tab_01JK...", "name": "orders", "caret": 0, "scroll_line": 0 } ] },
      "kind": "postgres",
      "host": "localhost", "port": 5432, "database": "shop", "username": "gregory",
      "password": "s3cret",
      "save_password": true, "ssl_mode": "prefer",
      "ssl_root_cert": null, "ssl_client_cert": null, "ssl_client_key": null,
      "connect_timeout_secs": 10, "read_only": false
    },
    {
      "id": "db_01JH...", "name": "app.sqlite",
      "tabs": { "active": "tab_01JH...", "items": [
        { "id": "tab_01JH...", "name": "Tab 1", "caret": 0, "scroll_line": 0 } ] },
      "kind": "sqlite",
      "path": "/Users/gregory/dev/app/app.sqlite",
      "create_if_missing": false, "read_only": false,
      "foreign_keys": true, "busy_timeout_secs": 5
    }
  ]
}
```
- `username` and `password` are `null` when not given. `password` is also `null` when `save_password` is false.
- `ssl_mode` is `disable`, `prefer`, `require`, `verify-ca` or `verify-full`. IDs are `db_` or `tab_` plus a ULID. A tab list that is empty or names an unknown active tab is repaired on load.
- **Upgrade from version 1:** the text of each connection becomes its `Tab 1`, with its caret and scroll position. The tab id is the connection's ULID with the `tab_` prefix, and the text file is renamed, so an interrupted upgrade finishes on the next start. If it fails, the Database tab says why and `databases.json` is left as it was. An older Trlui refuses the version 2 file and leaves it alone.
- Connections are global, not tied to a project. **[Default]**
- Writes are atomic and debounced as in Main §10.3, and flushed at quit. A corrupt file is moved to `databases.json.corrupt-<timestamp>` with a toast; query files stay. For a **newer version**, the Database tab says to update Trlui and writes nothing, while AI Sessions keeps working.
- `queries/` files whose tab is unknown are left in place, so recovering from a corrupt file never deletes text.
- If a query file can't be saved, a toast that stays open says so and saving is retried on the next change.
- On Unix, `databases.json`, its temporary and `.corrupt-` copies, and the query files have mode `0600`, set when the file is created. On Windows they rely on the home folder's permissions.

## 12. Quit
The frame runs Main §11.2 over all screens:
1. Collect unfinished work from every screen and ask once. The Database screen reports running queries, unfinished downloads, open transactions and AI answers still being written.
2. Shut all screens down at the same time, within the same 6 s. A screen that doesn't finish is killed, and the others are not held up. The Database screen stops its queries, downloads and answers, then closes its connections.
3. Every screen saves its own files. The Database screen writes `databases.json` and the query files, and deletes spool files.

## 13. Changes to the main spec and rules
Made in the same commits as the code:
- **Main §1, §2.2, §2.3:** mention the Database tab, the crates and `trlui-db`.
- **Main §7:** the `STRIPE` token (§8.6), also added to `theme.rs` and `.claude/rules/ui-style.md`; independent screens and window tabs (§3); the resizable panels in §10; the shortcuts in §3 and §5.1.
- **Main §10, §11.2:** the new files, `ui.active_tab`, and quit steps.
- **Main §14:** "No code editor" becomes "No code editor for project files". "No settings UI" stays; the connection form isn't app settings.
- **`.claude/rules/architecture.md`:** `trlui-db` is headless and has the same dependency bans; `DbState` is the only writer of the §11 files; the rules for screens in §3.1.
- **`.claude/rules/safety-and-mvp.md`:** the reworded non-goal; never log passwords, query text or results.
- **`CLAUDE.md`:** the new crate and this spec.

## 14. Testing

### 14.1 Automated
- **Splitting and caret:** every row in §6.2 and every rule in §6.1, for both dialects, plus empty text, CRLF, non-ASCII text, and the caret at both ends.
- **Highlighting:** the example in §5.2; an unclosed quote, bracket and block comment, each followed by a blank line and a valid query; keywords in any case; `--` comments containing quotes and semicolons; and edits giving the same colours as a fresh pass.
- **Classes:** each keyword in a string, comment and quoted name; `WITH … DELETE`; `UPDATE` with `WHERE` only in a subquery.
- **Suggestions:** a table of text, caret, expected first items and items that must be absent. It must include "after `FROM` there are no columns".
- **SQLite driver,** on temporary files: all storage types, empty results with columns, the row limit, stopping an endless query within 1 s, read-only, missing file, locked file.
- **PostgreSQL driver:** the same, plus every SSL mode that can be tested, enums, arrays, `numeric`, `jsonb`, cursors inside and outside a user transaction. These run when `TRLUI_TEST_POSTGRES_URL` is set and otherwise print that they were skipped.
- **Full downloads:** a 2,000-row result saves 2,000 rows in both formats, for a `SELECT` and for `INSERT … RETURNING`; the second must insert only once.
- **JSON:** nested `jsonb`, nested SQLite text, text that only looks like a number, invalid JSON text.
- **Export:** quoting, `NULL` versus empty, big numbers, repeated names, and cancel leaving an existing file intact.
- **Store:** round trip, corrupt file, newer version untouched, file mode on Unix, `save_password` off leaves no password in the file, and no password in `Debug` output, errors or logs.
- **Login:** no username and no password; username only; a rejected login; and `PGPASSWORD` set in the environment being ignored.
- **UI (`gpui` tests):** `Tab` and `Enter` accept; switching among two PostgreSQL and two SQLite connections restores each text; query tabs (running independently, closing, renaming, keys, many tabs) and the version 1 upgrade; form keys and validation, Run and Stop states, tab switching keeps state, block selection and copy.

Tests use `TrluiPaths::from_base` and never touch `~/.trlui/`.

### 14.2 Checks to run before building on them
Checked on 2026-12-25 with `sqlx` 0.9.1:
| # | Assumption | Result |
| :--- | :--- | :--- |
| 1 | The chosen `sqlx` features bring in no `tokio` | Confirmed on Windows |
| 2 | SQLite: a progress handler stops an endless query | Confirmed |
| 3 | SQLite: dropping a stream early leaves the connection usable | Confirmed |
| 4 | SQLite: `prepare` gives columns for an empty result; expressions have no declared type, so use the value's type | Confirmed |
| 5 | PostgreSQL: `raw_sql` returns text for every type | Confirmed on PostgreSQL 18.2. A custom type has no name on a `raw_sql` row, so names come from `prepare` |
| 6 | PostgreSQL: the cursor steps in §6.5 work through `raw_sql` | Confirmed on PostgreSQL 18.2 |
| 7 | PostgreSQL: `pg_cancel_backend` from a second connection stops the query and leaves the first usable | Confirmed on PostgreSQL 18.2 |
| 8 | PostgreSQL: the transaction test in §6.6 | Confirmed on PostgreSQL 18.2 |
| 9 | The editor accepts a custom highlighter and per-line backgrounds; `Tab` and `Enter` can be rebound around the suggestion list | Highlighter, gutter marks and keys confirmed in `gpui` tests; per-line backgrounds accepted by the component, **not checked on screen** |

`sqlx`'s own `is_in_transaction()` doesn't notice a `BEGIN` sent as SQL, so it must not be used.

Check 9 is the first work in the editor step of task 12. If one fails, update this spec before continuing.

### 14.3 By hand
On Windows and macOS: compare a screenshot with the AI Sessions tab (`.claude/rules/ui-style.md`); scroll 500 rows by 200 columns; download 1,000,000 rows while watching memory; run a slow query while a Claude session works; restart and find the tabs, texts, sizes and connection restored.

## 15. Implementation tasks
Six tasks in `.tasks/`, each with its own plan and tests:
| Task | Covers | Needs |
| :--- | :--- | :--- |
| [11](../.tasks/11-database-engine-sqlite.md) | `trlui-db`: SQL text, storage, SQLite, export writers | — |
| [12](../.tasks/12-database-tab-ui.md) | Tabs, connection form, editor, running, results table | 11 |
| [13](../.tasks/13-database-postgresql.md) | PostgreSQL; checks 5–8 first | 11 and a PostgreSQL server |
| [14](../.tasks/14-database-results-suggestions.md) | Suggestions, copying, value panel, JSON view, download, quit, final checks | 12, 13 |
| [16](../.tasks/16-database-query-tabs.md) | Query tabs for each connection | 11–14 |
| [17](../.tasks/17-database-query-variables.md) | Variables in queries (§6.8) | 11–14, 16 |
| [21](../.tasks/21-database-ai-chat.md) | The AI chat (§17) | 16 |

12 and 13 can run in parallel.

## 16. Decisions
| # | Topic | Decision | Status |
| :--- | :--- | :--- | :--- |
| 1 | Keys | `Ctrl+Enter` / `Cmd+Enter` runs; `Tab` and `Enter` accept a suggestion; `Enter` is otherwise a new line (§5.1) | Confirmed |
| 2 | Query text | One text per query tab, any number of tabs per connection, all restored after a restart; several connections of one type (§4.1, §5) | Confirmed |
| 3 | Large results | Show the first 500 rows; download always saves all (§6.5, §8.5) | Confirmed |
| 4 | Writing queries | Ask before every query that writes, showing it (§6.4) | Confirmed |
| 5 | SSH tunnel | Out of scope (§1.3) | Confirmed |
| 6 | Highlighting | Each query on its own; `--` comments supported (§5.2, §6.1) | Confirmed |
| 7 | JSON view | One object per row, nested JSON, zebra by record (§8.4) | Confirmed |
| 8 | Zebra | Subtle light grey, `#F8F8FB` (§8.6) | Look confirmed; exact shade proposed |
| 9 | Login | Passwords in plain text in `databases.json`, for now; username and password both optional (§4.3) | Confirmed |
| 10 | Copying | Cells, blocks and rows, tab-separated (§8.3) | Default |
| 11 | Connection form | Dialog, with the fields in §4.2 | Default |
| 12 | Table list | None; a **Refresh** button for the schema (§1.3, §4.1) | Default |
| 13 | Value panel | View and copy only (§9, §1.3) | Default |
| 14 | Connections | Shared by all projects (§11) | Default |
| 15 | Tabs | Every tab is an independent screen; more will follow (§3.1) | Confirmed |
| 16 | Query tabs | Per connection; the row is always shown; each tab has its own link, result and transaction; closing always asks (§4.1) | Confirmed |
| 17 | Upgrade | A connection's text becomes its `Tab 1` (§11) | Proposed |
| 18 | Tab numbers and closing | `Tab N` numbering, the neighbour that becomes active, closed text deleted for good (§4.1) | Proposed |
| 19 | Tab input | Rename, mouse, keys, connect when first shown, activity dot (§4.1, §5.1) | Proposed |
| 20 | Variables | `name := value` in the query text, used as `{{name}}`, also inside strings; a missing one blocks the query (§6.8) | Confirmed |

## 17. AI chat
Questions about the queries, answered by Claude, beside the screen.

### 17.1 Panel
- Left of the whole screen (bar, tabs, editor and results), resizable (§10). The header hides it; a button at the left of the top bar brings it back. Width and visibility are saved.
- It belongs to the selected connection, so it isn't shown without one.
- **Header:** a dropdown with the chat's title, listing the 5 most recent chats of the connection; **New chat**; hide. Older chats stay on disk, unlisted.
- **Transcript:** questions and answers as in AI Sessions (markdown, Copy on code blocks). There is no button that puts SQL into the editor.
- **Composer:** the field of AI Sessions: 3 to 8 lines, `Enter` sends, `Shift+Enter` adds a line, **Stop** while answering, and the model and effort pickers. No Auto/Plan picker.
- The panel is outside the screen's key context, so no key in it runs or stops a query.
- A chat keeps answering when another chat or connection is shown.

### 17.2 Marking
Text selected in the query editor shows above the composer as "Marked: lines 3–7" with an ×, which drops the selection. It goes with the next question and shows under it in the transcript.

### 17.3 What Claude gets
With the question, in one message:
- the marked text; the query at the caret; the tab's text;
- the last failed query, its message and the position. Only for errors of the query itself: not the `detail`, which can quote row values, and not connection errors, which can name the server or user. A message can still quote a value now and then;
- the schema: tables and views with columns and types, and foreign keys. Sent with the first question and again when it changes. Up to 40,000 bytes, saying what was left out. Without a connection it is not sent and the panel says so.

Query and marked text are cut at 20,000 bytes, saying so. **Never** rows, passwords or connection settings. Nothing sent or received is logged. The transcript keeps the question and the marked text, not the rest.

### 17.4 A chat can only talk
`claude` runs as in Main §8 in `~/.trlui/db-ai/`, with permission mode `dontAsk` and `--tools "" --safe-mode --strict-mcp-config --system-prompt <one line>`: no tools, no hooks, no plugins, no MCP servers, no `CLAUDE.md` or memory. The prompt names the dialect and says to treat names, queries and errors as data. It is one line because a Windows batch shim takes no newline in an argument.

### 17.5 Storage
`db_chats.json` (version 1) holds, per chat: id, connection, Claude session id, title (from the first question), time, model, effort and a hash of the schema sent. `DbState` writes it, as `databases.json`, with mode `0600` on Unix, where the transcripts' folder is `0700`. A corrupt file is moved aside; a newer one is left alone and the chat says to update Trlui. A chat is saved with its first question. Deleting a connection deletes its chats and their transcripts, and the dialog says so.

### 17.6 Code
The session process, transcript model and stop logic live in `agent/`, and the message blocks, composer field and pickers in `ui/message.rs`, `ui/composer.rs` and `ui/pickers.rs`; both screens use them. The window gives the screen `claude`'s path, environment and models through a `ClaudeHost` (§3.1).
