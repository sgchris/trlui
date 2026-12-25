# Task 12: Database Tab Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan step by step. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A window made of independent screens, and the second one, a working Database tab: connections, a highlighted SQL editor per connection, Run and Stop, and a results table. At the end Trlui is a usable SQLite client.

**Architecture:** `Shell` is the window frame: title bar, tabs and quitting. It knows its screens only through the `Screen` trait. Each screen owns its state, files, shortcuts, notifications and shutdown, and never refers to another screen. `DbState` (one entity) owns the saved connections and is the only writer of their files. `DbSession` (one entity per connection used) owns the open database, the running query and the last result. `DatabaseView` renders the selected session. Each session has its own `EditorState`, so text, caret, scroll and undo survive switching with no copying.

**Tech Stack:** `gpui` 0.3.0, `gpui-component` 1.1.0, `trlui-db`.

**Spec:** [`trlui_database_client_specification.md`](../.foundation/trlui_database_client_specification.md) §3, §4, §5, §6.2–§6.7, §8.2, §8.6, §10, §11. "Spec §N" means this file; "Main §N" is the [main spec](../.foundation/trlui_technical_specification.md).

**Depends on:** 11. **Parallel with:** 13. **Unblocks:** 14.

## Global Constraints

- **Screens are independent.** `src/database/` never uses `AppState` or anything from the AI Sessions code, and the reverse. `src/shell/` uses neither. Only `main.rs` knows all of them. Shared code is `shell`, `theme` and the helpers in `ui/mod.rs`. Task 1's `screens_do_not_know_each_other` test enforces this.
- Only `trlui-app` changes, plus `UiConfig` in `trlui-core`. Don't edit `crates/trlui-db/src/driver/` (Task 13 owns it).
- Nothing on the main thread waits for a database, a file or a sleep. Database work runs in `cx.background_spawn`.
- `Ctrl+Enter` (`Cmd+Enter` on macOS) runs; `Enter` is always a new line; `Ctrl+.` / `Cmd+.` stops; `Ctrl+1`/`Ctrl+2` (`Cmd+1`/`Cmd+2`) switch tabs.
- Sizes: top bar 44 px; dialog 520 px; editor height min 120 px, default 40%; results min 160 px; handles 4 px to grab, 1 px visible; table rows 28 px; column width initial 48–400 px, by hand 48–1200 px.
- `STRIPE` = `#F8F8FB`. Only `theme::tokens` and `Status` colours in UI code. Lucide icons at 16 px through `ui::icon`.
- Follow `.claude/rules/ui-style.md`: a dialog focuses its first input, `Enter` does the primary action, `Escape` cancels, and each new dialog has a test for that.
- Never show, log or put in a toast: a password or a full connection URL.
- Commit after each task. The feature bumps the version once, in the last task.

## Files

| File | Responsibility |
| :--- | :--- |
| `crates/trlui-core/src/config/mod.rs` | `UiConfig::active_tab` (a screen's id) |
| `shell/mod.rs` | `Shell`: window frame, tabs, active screen, focus |
| `shell/screen.rs` | `Screen` trait, `UnfinishedWork` |
| `shell/quit.rs` | Quit flow over all screens (moved from `state/quit.rs`, `ui/quit.rs`, `AppState`) |
| `shell/confirm.rs`, `shell/save.rs`, `shell/toast.rs` | Shared `open_confirm`, `SaveSequencer`, `Toast` (moved, re-exported from the old places) |
| `ui/sessions_screen.rs` | `SessionsScreen`: the AI Sessions side of `Screen` |
| `database/screen.rs` | `DatabaseScreen`: the Database side of `Screen` |
| `database/state.rs` | `DbState`: connections, selection, saving |
| `database/session.rs` | `DbSession`: connect, run, stop, transaction, schema |
| `database/run.rs` | Pure helpers: messages, elapsed text, form validation inputs |
| `database/view.rs` | `DatabaseView`: layout, empty state, actions |
| `database/top_bar.rs` | Selector, refresh, transaction label, Run/Stop |
| `database/connection_form.rs` | Dialog: fields, validation, URL paste, test |
| `database/form_model.rs` | Pure: form values ↔ `ConnectionConfig`, validation, URL parsing |
| `database/login_dialog.rs` | Username and password after a rejected login |
| `database/editor.rs` | `EditorState` setup, highlighter, target bar, key bindings |
| `database/grid.rs` | `GridDelegate`, column widths, cell text |
| `database/results.rs` | Results bar, messages, errors, table |
| `ui/workspace.rs`, `actions.rs`, `theme.rs`, `state/app_state.rs`, `main.rs` | The split, and the list of screens |

All paths are under `crates/trlui-app/src/` unless they start with `crates/`. The existing AI Sessions files stay where they are.

## Library facts (verified in the 1.1.0 source)

- `EditorState::new(window, cx).line_number(true).soft_wrap(false).searchable(true).folding(false).default_value(text)`; draw with `Editor::new(&state).appearance(false)`.
- `state.text() -> &Rope`, `value() -> SharedString`, `cursor() -> usize` (byte offset), `set_selected_range(range, cx)`, `scroll_y_f64()`, `set_scroll_y_f64(y, cx)`, `visible_row_range()`. Subscribe to `InputEvent::Change`. `set_value` clears undo, which is why each session keeps its own state.
- `state.set_highlighter_factory(Rc<dyn Fn(&str) -> Option<Box<dyn InputHighlighter>>>, cx)`. `InputHighlighter` needs `language`, `update(edit, text, …)`, `styles(range, resolver)` (ordered, covering the range) and `fold_ranges` (return empty). `resolver.style("keyword" | "function" | "string" | "number" | "comment" | "operator" | "variable" | "property")` gives colours.
- `state.create_line_decorations_collection(Rc<dyn LineDecorationProvider>, cx)` paints whole-row backgrounds; `create_gutter_decorations_collection` paints coloured gutter bars over byte ranges (`GutterDecoration::new(range).with_color(c)`).
- The component binds `enter`, `shift-enter` and `ctrl-enter`/`cmd-enter` to `input::Enter { secondary, shift }` in key context `Input`, and `tab` to `IndentInline`. With suggestions open it accepts on `Enter`. `route_overlay_action(Box<dyn Action>, window, cx) -> bool` sends an action to the open list; `dismiss_completion_overlay(cx)` closes it.
- `h_resizable(id)` / `v_resizable(id)` with `.with_state(&Entity<ResizableState>)`, `.child(resizable_panel().size(px).size_range(min..max).child(..))` and `.on_resize(|state, window, cx| ..)`; read `state.read(cx).sizes()`.
- `TableState::new(delegate, window, cx)`, `DataTable::new(&state).stripe(true)`. The stripe is painted from `cx.theme().tokens.table_even` on odd row indexes. `Column::new(key, name).width(..).min_width(..).max_width(..).text_right()`. Virtual rows and columns are built in.
- `cx.prompt_for_paths(PathPromptOptions { files, directories, multiple, prompt })` as in `AppState::add_project_via_picker`. Dialogs: copy the pattern in `ui/modals/new_worktree.rs` (`show`, `on_ok` returning `false` to stay open, focusing once).

## Review Focus

1. **Switching connection while a query runs:** the first keeps running, its result is there on return, and the second can run meanwhile. Test: `sessions_run_independently` (Task 3).
2. **Quitting or crashing seconds after typing:** the text is on disk. Test: `quit_flushes_unsaved_text` (Task 2).
3. **Deleting or editing the connection whose query is running:** the query is stopped and nothing arrives in the wrong place. Test: `late_result_of_a_closed_session_is_ignored` (Task 3).
4. **`databases.json` from a newer Trlui:** the tab explains, writes nothing, and AI Sessions works. Test: `newer_file_locks_the_tab` (Task 2).
5. **Results with 200 or more columns, no columns, or repeated names:** the table draws and scrolls. Test: `widths_for_many_and_repeated_columns` (Task 7).

---

### Task 1: Window frame and independent screens

A refactor with no visible change: one screen, so no tab bar yet.

**Files:** Create `shell/{mod,screen,quit,confirm,save,toast}.rs`, `ui/sessions_screen.rs`. Modify `trlui-core/src/config/mod.rs`, `ui/workspace.rs`, `ui/quit.rs`, `state/quit.rs`, `state/app_state.rs`, `ui/modals/confirm.rs`, `actions.rs`, `main.rs`.

**Interfaces — Produces:**
```rust
// shell/screen.rs
/// "1 Claude session is still working", and an optional "Uncommitted changes will be lost."
pub struct UnfinishedWork { pub text: String, pub warning: Option<String> }
/// One tab. Implementations are cheap handles around entities. Every method must work while the screen is hidden.
pub trait Screen: 'static {
    fn id(&self) -> &'static str;                 // saved in config; never change it
    fn title(&self) -> SharedString;
    fn icon(&self) -> IconName;
    fn view(&self) -> AnyView;                    // draws everything below the title bar, including its own sidebar and banners
    fn title_bar(&self, _w: &mut Window, _cx: &mut App) -> Option<AnyElement> { None } // e.g. the sidebar toggle
    fn focus(&self, w: &mut Window, cx: &mut App);        // when there is no earlier focus to restore
    fn shown(&self, _w: &mut Window, _cx: &mut App) {}    // each time it becomes the active tab
    fn unfinished_work(&self, _cx: &App) -> Vec<UnfinishedWork> { vec![] }
    fn shutdown(&self, cx: &mut App) -> Task<()>;         // refuse new work, stop gracefully
    fn kill(&self, cx: &mut App);                         // immediate, never blocks
    fn flush(&self, cx: &mut App);                        // save everything now, synchronously
}
// shell/mod.rs
pub trait ShellPrefs: 'static {                           // implemented for Entity<AppState>, the only writer of config.json
    fn active_tab(&self, cx: &App) -> String;
    fn set_active_tab(&self, id: &str, cx: &mut App);
    fn set_window_bounds(&self, b: WindowBounds, cx: &mut App);
}
pub struct Shell { /* screens: Vec<Rc<dyn Screen>>, active: usize, last_focus: HashMap<&'static str, FocusHandle>, prefs, quit state */ }
impl Shell {
    pub fn new(screens: Vec<Rc<dyn Screen>>, prefs: Rc<dyn ShellPrefs>, window: &mut Window, cx: &mut Context<Self>) -> Self; // needs at least one
    pub fn activate(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>); // unknown id: nothing
    pub fn active_id(&self) -> &'static str;
    pub fn is_quitting(&self) -> bool; pub fn quit_finished(&self) -> bool;
    pub fn begin_quit(&mut self, cx: &mut Context<Self>); pub fn emergency_stop(&mut self, cx: &mut Context<Self>);
}
#[derive(Action)] pub struct ActivateTab(pub usize);      // position in the list, from 0
// shell/quit.rs
pub fn quit_question(work: &[UnfinishedWork]) -> Option<String>;
pub fn request_quit(shell: &Entity<Shell>, window: &mut Window, cx: &mut App);
// trlui-core::config
pub struct UiConfig { /* + */ pub active_tab: String }    // default "sessions"
// AppState: begin_quit / emergency_stop / save_and_release become
pub fn shutdown(&mut self, cx: &mut Context<Self>) -> Task<()>; pub fn kill_all(&mut self, cx: &mut Context<Self>); pub fn flush_sync(&mut self, cx: &mut Context<Self>);
```
What moves:
- **To `Shell`:** the title bar with its close handler and its place above dialogs, window bounds saving, the "Quitting…" cover, the quit prompt token, `drain_with_deadline`, releasing `ProcessGuards`, `cx.quit()`.
- **Stays in `WorkspaceView`:** sidebar, tool banner, main panel, its actions, its focus handle, and showing its own notifications. Its subscriptions keep working while it is hidden, so an error in AI Sessions still appears while another tab is open. Every screen shows its own notifications this way, with `window.push_notification`.
- **Quit order:** ask if any screen has unfinished work → all `shutdown`s at the same time → `kill` on every screen at `QUIT_KILL_AT`, giving up at `QUIT_DRAIN_CAP` → `flush` every screen → release guards → quit. `on_app_quit` calls `emergency_stop`: `kill` all, `flush` all, release.
- **Quit question:** texts joined with commas and a final "and", then the different warnings, then "Quit anyway?". For Claude sessions alone it must equal today's text exactly.

Tabs and shortcuts:
- `TabBar::new("window-tabs").segmented()` with each screen's icon and title, inside `occlude()`, and only when there are at least two screens.
- `cmd-1`…`cmd-9` (`ctrl-1`…`ctrl-9` off macOS) are bound to `ActivateTab(0)`…`ActivateTab(8)`, following the list order. A position without a screen does nothing. The terminal still receives non-`Cmd` keys first.
- Only the active screen is in the element tree, so a hidden screen's action handlers don't exist and its menu items are greyed out. No code is needed for this.
- On leaving a tab, remember `window.focused(cx)`; on return, restore it if it still exists, else call `focus`.
- An unknown saved id opens the first screen, and the saved value changes only when the user switches.
- In `main.rs`, `IpcRequest::OpenPath` activates `"sessions"` after it is handled. A screen never activates another one.

Adding a tab later: create its folder, implement `Screen`, add one line to the list in `main.rs`. Write this in `shell/screen.rs`'s module comment.

- [ ] **Step 1: Failing tests** with a `FakeScreen` that records its calls:
  - `quit_question_texts`: none → `None`; `["1 Claude session is still working"]` → "1 Claude session is still working. Quit anyway?"; three texts and one warning → "A, B and C. Uncommitted changes will be lost. Quit anyway?"; the same warning twice appears once.
  - `#[gpui::test]`s: `switching_keeps_screens_alive_and_restores_focus`; `unknown_saved_tab_opens_the_first`; `one_screen_has_no_tab_bar`; `hidden_screen_gets_no_actions`; `quit_shuts_down_flushes_and_only_then_finishes` (order of calls over two screens); `a_hanging_screen_is_killed_and_others_still_flush`; `emergency_stop_flushes_every_screen`.
  - `screens_do_not_know_each_other`: reads the `.rs` files under `CARGO_MANIFEST_DIR/src`. Files in `database/` don't contain `AppState`, `crate::state` or `crate::ui::` other than `crate::ui::{icon, icon_button, status_bar_shell, status_item}`; files in `shell/` contain none of `AppState`, `crate::state`, `crate::database`; no file outside `database/` except `main.rs` contains `crate::database`. Until Task 2 creates `database/`, a missing folder passes.
  - Core: `active_tab_defaults_and_round_trips`.
- [ ] **Step 2:** They fail. **Step 3:** Implement: first move the shared pieces with re-exports, then the frame, then quitting. Run the tests after each.
- [ ] **Step 4:** `cargo test --workspace` passes, **with no existing test's expectations changed** except for moved paths and names.
- [ ] **Step 5: By hand,** compare with the version before this task: sidebar toggle and drag, dialogs with the title bar still usable, terminal keys, `trlui <path>` from a shell, quitting while idle, while a session works, and by the close button, window position after a restart.
- [ ] **Step 6:** Add to `.claude/rules/architecture.md`: "Each tab is a `Screen` in its own module. Screens never refer to each other or to `Shell`'s internals; `Shell` never refers to a screen's types; only `main.rs` lists them." Commit `refactor(app): split the window frame from the AI Sessions screen`.

### Task 2: `DbState` and the Database screen

**Files:** Create `database/{mod,state,screen,view}.rs`. Modify `main.rs` (one more screen in the list).

**Interfaces — Consumes:** `trlui_db::store::*`. **Produces:**
```rust
pub struct DbState { /* paths, file: DatabasesFile, locked: Option<String>, sessions: HashMap<ConnectionId, Entity<DbSession>>, … */ }
impl DbState {
    pub fn new(paths: TrluiPaths, cx: &mut Context<Self>) -> Self;          // loads; clean_tmp; corrupt → toast text via take_notice
    pub fn locked(&self) -> Option<&str>;                                   // newer file or unreadable file
    pub fn connections(&self) -> &[ConnectionConfig];                       // sorted by name, ignoring case
    pub fn selected(&self) -> Option<&ConnectionId>;
    pub fn select(&mut self, id: &ConnectionId, cx: &mut Context<Self>);
    pub fn save_connection(&mut self, c: ConnectionConfig, cx: &mut Context<Self>); // add or replace
    pub fn delete_connection(&mut self, id: &ConnectionId, cx: &mut Context<Self>); // session, config, query file
    pub fn session(&mut self, id: &ConnectionId, cx: &mut Context<Self>) -> Option<Entity<DbSession>>; // created on first use
    pub fn existing_session(&self, id: &ConnectionId) -> Option<Entity<DbSession>>;
    pub fn query_text(&self, id: &ConnectionId) -> String;                  // file content, read once
    pub fn set_query(&mut self, id: &ConnectionId, text: String, caret: usize, scroll_line: usize, cx: &mut Context<Self>);
    pub fn ui(&self) -> &DbUi; pub fn set_fractions(&mut self, editor: Option<f32>, value_panel: Option<f32>, cx: &mut Context<Self>);
    pub fn flush_sync(&mut self);
    pub fn take_notices(&mut self) -> Vec<Toast>;
}
// database/screen.rs — id "database", title "Database", icon IconName::Database
pub struct DatabaseScreen; impl DatabaseScreen { pub fn new(paths: TrluiPaths, window: &mut Window, cx: &mut App) -> Self; } // impl Screen
// database/view.rs — an empty state for now; filled in Task 6
pub struct DatabaseView; impl DatabaseView { pub fn new(db: Entity<DbState>, window: &mut Window, cx: &mut Context<Self>) -> Self; }
```
- `DatabaseScreen` needs only `TrluiPaths`. Creating it reads its two small files and connects to nothing; the first `shown` does that (Task 6).
- `DatabaseScreen` for now: `shutdown` drops the sessions, `kill` the same, `flush` calls `flush_sync`. Task 14 adds unfinished work and graceful stopping.
- `DatabaseView` shows `take_notices` with `window.push_notification`.
- Saving follows the pattern in `AppState`: 500 ms debounce, `shell::save::SaveSequencer` so an older write never wins, one toast until a save works again. Query files and `databases.json` have separate dirty flags, so typing doesn't rewrite the connections file. A failed query save stays dirty and is retried on the next change.
- `select` flushes the text of the connection being left at once.
- While `locked`, every mutator does nothing.

- [ ] **Step 1: Failing `#[gpui::test]`s:** `each_connection_keeps_its_text` (two PostgreSQL and two SQLite configs; set four texts, select in turn, read back; a new `DbState` on the same folder gives the same texts, caret and scroll line); `quit_flushes_unsaved_text` (set, `flush_sync` with no timer, read the file); `delete_removes_config_and_text`; `newer_file_locks_the_tab` (version 2: `locked().is_some()`, mutate, bytes unchanged); `corrupt_file_gives_a_notice_and_keeps_queries`; `database_works_without_ai_sessions` (a `Shell` with only `DatabaseScreen` opens, switches nothing, and quits cleanly).
- [ ] **Step 2–4:** Fails; implement; passes.
- [ ] **Step 5:** Commit `feat(app): add the Database screen and its storage`.

### Task 3: `DbSession`

**Files:** Create `database/session.rs`, `database/run.rs`.

**Interfaces — Consumes:** `Database`, `Canceller`, `at_caret`, `classify`. **Produces:**
```rust
pub enum ConnState { Disconnected, Connecting, Connected(ServerInfo), Failed(DbError) }
pub enum Activity { Idle, Running { since: Instant, stopping: bool }, Exporting { rows: Arc<AtomicU64>, stopping: bool } } // Exporting: Task 14
pub struct Ran { pub sql_start: usize, pub sql: String, pub result: Result<Arc<RunReport>, DbError> }
pub enum RunRequest { Started, Confirm { sql: String, start: usize, question: String }, Refused(&'static str) }
impl DbSession {
    pub fn new(config: ConnectionConfig, tmp_dir: PathBuf, cx: &mut Context<Self>) -> Self;
    pub fn conn(&self) -> &ConnState; pub fn activity(&self) -> &Activity; pub fn tx(&self) -> TxState;
    pub fn last(&self) -> Option<&Ran>; pub fn message(&self) -> Option<&str>; pub fn schema(&self) -> Arc<Schema>;
    pub fn schema_error(&self) -> Option<&DbError>;
    pub fn connect(&mut self, cx: &mut Context<Self>); pub fn cancel_connect(&mut self, cx: &mut Context<Self>);
    pub fn disconnect(&mut self, cx: &mut Context<Self>);
    pub fn request_run(&mut self, text: &str, caret: usize, cx: &mut Context<Self>) -> RunRequest;
    pub fn run_now(&mut self, sql: String, start: usize, cx: &mut Context<Self>);
    pub fn stop(&mut self, cx: &mut Context<Self>);
    pub fn reload_schema(&mut self, cx: &mut Context<Self>);
    pub fn set_login(&mut self, username: Option<String>, password: Option<Password>, cx: &mut Context<Self>); // then connects
}
// run.rs
pub const BETWEEN_TWO: &str = "The caret is between two queries. Move it into the one you want to run.";
pub const NO_QUERY: &str = "No query at the caret.";
pub fn elapsed_text(d: Duration) -> String;             // "42 ms", "3.2 s", "2m 05s"
pub fn outcome_text(r: &RunReport) -> String;           // Spec §6.7, exactly
```
- The `Database` moves into the background task and comes back with the result, so only one thing uses it at a time. Each task carries a generation number; `connect`, `disconnect` and drop raise it, and a result with an old number is discarded.
- `request_run` clears `message`; when it refuses, it sets `message` and **keeps `last`**. While not idle it returns `Refused("A query is already running.")`.
- Running while disconnected connects first, then runs. If connecting fails, nothing runs.
- `stop`: call `Canceller::cancel` in the background. If the result hasn't come after 5 s, drop the database, go to `Disconnected`, and set `message` to "Disconnected to stop the query". A `Cancelled` result keeps the old `last` and sets "Stopped after 3.2 s".
- `ErrorKind::ConnectionLost` sets `Disconnected` and never runs the query again.
- After connecting, and after a success with `changes_schema`, load the schema. A waiting query goes first. Schema failure sets `schema_error` and nothing else.

- [ ] **Step 1: Failing `#[gpui::test]`s** against real SQLite files (`cx.executor().allow_parking()`), with a helper that waits for a condition for at most 5 s:
  - `run_connects_and_returns_rows`; `refusal_keeps_the_last_result`; `destructive_query_asks_first` (nothing has changed in the table until `run_now`).
  - `stop_ends_an_endless_query`; `sessions_run_independently`; `late_result_of_a_closed_session_is_ignored`.
  - `schema_reloads_after_create_table`; `failed_connect_runs_nothing`.
  - In `run.rs`: `outcome_texts` → "42 rows · 12 ms", "1 row · 12 ms", "First 500 rows · 42 ms", "First 500 of 8,120 rows · 42 ms", "No rows · 3 ms", "3 rows affected · 12 ms", "Done · 5 ms".
- [ ] **Step 2–4:** Fails; implement; passes.
- [ ] **Step 5:** Commit `feat(app): run and stop database queries`.

### Task 4: Connection form

**Files:** Create `database/form_model.rs`, `database/connection_form.rs`, `database/login_dialog.rs`.

**Interfaces — Produces:**
```rust
pub enum FormKind { Postgres, Sqlite }
pub struct FormValues { pub kind: FormKind, pub name: String, /* every Spec §4.2 field as typed text or bool */ }
pub enum Field { Name, Host, Port, Database, Username, Password, RootCert, ClientCert, ClientKey, Timeout, Path, BusyTimeout }
impl FormValues {
    pub fn new(kind: FormKind) -> Self; pub fn from_config(c: &ConnectionConfig) -> Self; pub fn duplicate_of(c: &ConnectionConfig) -> Self;
    pub fn suggested_name(&self) -> String;                                         // "shop@localhost", or the file name
    pub fn validate(&self, id: ConnectionId, others: &[ConnectionConfig]) -> Result<ConnectionConfig, Vec<(Field, String)>>;
}
pub fn parse_url(url: &str) -> Result<(FormValues, Vec<String> /*ignored parameters*/), String>;
pub enum FormMode { New, Edit(ConnectionId), Duplicate(ConnectionId) }
pub fn open(db: Entity<DbState>, mode: FormMode, window: &mut Window, cx: &mut App);
pub fn open_login(session: Entity<DbSession>, db: Entity<DbState>, window: &mut Window, cx: &mut App);
```
- Fields, defaults, visibility and help texts: Spec §4.2, exactly. Errors show under their field, in plain words: "Enter a host", "Use a port from 1 to 65535", "Another connection is called “shop”", "Choose both the certificate and the key, or neither".
- Username hint text: the computer's username, from `USER` or `USERNAME`.
- The name follows `suggested_name` until the user edits it.
- **Test connection** runs `Database::test` in the background, with a spinner in the button, and shows "Connected · SQLite 3.50.4 · 3 ms" or the error. Closing the dialog or changing a field drops the test.
- **Save** on a connection that is running a query or has an open transaction first asks with `open_confirm`. Otherwise it stores, selects and connects.
- The login dialog opens when a session enters `Failed` with `ErrorKind::Auth`: the error, username, password, "Save password". `Cancel` leaves the state `Failed`.
- `parse_url` must not include the URL in its error text, since it may hold a password.

- [ ] **Step 1: Failing tests** in `form_model.rs`:
```rust
#[test] fn url_fills_fields() {
    let (f, ignored) = parse_url("postgres://ada:p%40ss@db.example.com:6432/shop?sslmode=verify-full&sslrootcert=/ca.pem&foo=1").unwrap();
    assert_eq!((f.host.as_str(), f.port.as_str(), f.database.as_str()), ("db.example.com", "6432", "shop"));
    assert_eq!((f.username.as_str(), f.password.as_str()), ("ada", "p@ss"));
    assert_eq!(f.ssl_mode, SslMode::VerifyFull);
    assert_eq!(ignored, ["foo"]);
}
#[test] fn url_without_login() { let (f, _) = parse_url("postgresql://localhost/shop").unwrap(); assert_eq!((f.username.as_str(), f.port.as_str()), ("", "5432")); }
#[test] fn bad_url_error_hides_the_url() { assert!(!parse_url("mysql://u:secret@h/d").unwrap_err().contains("secret")); }
#[test] fn login_is_optional() { /* empty username and password validate to None, None */ }
#[test] fn duplicate_names_ignore_case_but_not_self() { /* editing "Shop" under its own id is fine; another "shop" is an error on Field::Name */ }
#[test] fn duplicate_copies_password_not_id() { /* name "shop copy" */ }
```
  and `#[gpui::test]`s: `first_input_is_focused_enter_saves_escape_cancels` for both dialogs; `switching_kind_keeps_typed_values`.
- [ ] **Step 2–4:** Fails; implement; passes.
- [ ] **Step 5:** Commit `feat(app): add the database connection form`.

### Task 5: Editor

**Files:** Create `database/editor.rs`.

**Interfaces — Consumes:** `trlui_db::sql::{highlight, lexer::blocks, statements}`. **Produces:**
```rust
pub struct SqlEditor { /* state: Entity<EditorState>, session, db, … */ }
impl SqlEditor {
    pub fn new(db: Entity<DbState>, id: ConnectionId, dialect: Dialect, window: &mut Window, cx: &mut Context<Self>) -> Self;
    pub fn state(&self) -> &Entity<EditorState>;
    pub fn go_to(&self, offset: usize, window: &mut Window, cx: &mut Context<Self>); // for error positions
}
pub enum SqlEditorEvent { Run }
pub fn bind_keys(cx: &mut App);
pub struct SqlHighlighter; impl InputHighlighter for SqlHighlighter { /* … */ }
```
- **First step of this task is Spec §14.2 check 9:** a `#[gpui::test]` that installs a factory and a line decoration and rebinds the keys. If one can't work, stop and update the spec.
- `SqlHighlighter` keeps `Vec<(Range<usize>, Highlight)>` for the text. `update` re-lexes only from the blank line before the edit to the blank line after it and shifts the rest. When the edit touches a line break, it starts one line earlier.
- Style names: Keyword `keyword`, Function `function`, Str `string`, Number `number`, Comment `comment`, QuotedIdent `property`, Param `variable`, Operator `operator`, Plain default.
- The query that would run gets a 2 px accent bar in the gutter over its lines, recomputed on change and caret move with `at_caret`.
- Wrap the editor in `key_context("SqlEditor")`. Bind in `SqlEditor > Input`: `ctrl-enter`/`cmd-enter` → `RunQuery`; `enter` → close suggestions, then the component's `Enter { secondary: false, shift: false }`; `tab` → `route_overlay_action(Enter { secondary: false, shift: false })`, and if it returns `false`, `IndentInline`.
- On `Change`, caret move and scroll: `DbState::set_query`.
- On first creation restore the text, then the caret (clamped to a character boundary) and the scroll line.

- [ ] **Step 1: Failing tests:** `incremental_equals_full` (200 seeded random edits, including line breaks, quotes and pasted multi-line text, on a 2,000-character sample: spans equal a fresh `highlight`); `#[gpui::test] enter_adds_a_line_ctrl_enter_runs`; `tab_indents_without_suggestions`; `tab_accepts_enter_does_not` (with a stub `CompletionProvider` set on `state.lsp_mut()`); `caret_past_the_end_is_clamped`.
- [ ] **Step 2–4:** Fails; implement; passes.
- [ ] **Step 5:** Commit `feat(app): add the SQL editor`.

### Task 6: Top bar and layout

**Files:** Create `database/top_bar.rs`; fill in `database/view.rs`.

- Layout and states: Spec §4.1. Selector: `DropdownMenu` with rows (state dot, name, type and `short_target`), **Edit**, **Duplicate**, **Delete** on hover or focus, then **Disconnect** and **New connection…**.
- Run button: primary, `IconName::Play`, "Run query"; while running, danger outline, `IconName::Square`, "Stop", with the elapsed time beside it refreshed every 100 ms by a timer that exists only while running.
- The screen's own actions `RunQuery` and `StopQuery` are declared and bound in `database/`. `StopQuery` is `ctrl-.`/`cmd-.` in key contexts `Database` and `SqlEditor > Input`, which are deeper than the app-wide `StopTurn` binding, so the two never meet. Its handler exists only while a query runs.
- A destructive query opens `open_confirm` with the question, "Run anyway" (destructive) and Cancel focused. Add `focus_cancel: bool` to `ConfirmSpec` (in `shell/confirm.rs`); existing callers pass `false`.
- **Delete** confirmation: "Delete “shop-dev”?" and "This removes the connection, its saved password and its query text. The database is not touched."
- An amber "Transaction open" label, or "Transaction failed. Run ROLLBACK". Disconnect, edit and delete ask first while one is open.
- Editor over results in `v_resizable`, with the sizes above. Save the fraction on resize; apply it to the current height when the window changes.
- First time the tab is shown, connect the selected connection. Empty state: icon, "Connect to a database to run queries", primary **New connection**. Locked state: the reason, no buttons.

- [ ] **Step 1: Failing `#[gpui::test]`s:** `first_show_connects_once`; `delete_asks_then_removes`; `cancel_has_focus_for_destructive_queries` (pressing `Enter` runs nothing); `fraction_is_clamped` as a pure function `editor_height(fraction, available) -> f32` (0.4 of 1000 → 400; 0.0 → 120; 1.0 of 1000 → 840; available 200 → 120).
- [ ] **Step 2–4:** Fails; implement; passes.
- [ ] **Step 5:** Commit `feat(app): lay out the database tab`.

### Task 7: Results table

**Files:** Create `database/grid.rs`, `database/results.rs`. Modify `theme.rs`.

**Interfaces — Produces** (extended by Task 14):
```rust
pub struct GridDelegate { report: Arc<RunReport>, widths: Vec<f32>, … } // TableDelegate
pub fn cell_text(cell: &Cell) -> SharedString;             // one line, at most 300 characters then "…"; Null "NULL"; Binary "0x…" + " (1.2 KB)"
pub fn initial_widths(result: &ResultSet, measure: impl Fn(&str) -> f32) -> Vec<f32>;
pub struct ResultsView; // bar + body for one DbSession
```
- `initial_widths`: the widest of the header and the first 200 rows, plus 24, clamped to 48–400. Measure with the window's text system in the cell font; measure only the longest 5 strings per column by character count.
- Numbers align right. `NULL` is muted italic. The first column is the row number, muted, fixed left, 1-based, and not part of the data.
- Theme: `tokens::STRIPE = 0xF8F8FB`; set `table_even` on the theme so that `cx.theme().tokens.table_even` returns it. Rows 28 px, no horizontal lines, 1 px `BORDER` between columns.
- The results bar shows `outcome_text`, or `message`, or the running time. Errors fill the body: message, detail, hint, code; when `position` is set, a link "Line 3, column 7" calls `SqlEditor::go_to(sql_start + position)`. Connection errors add **Retry** and **Edit connection**.
- A result with columns and no rows shows the headers and "No rows".

- [ ] **Step 1: Failing tests:** `narrow_and_wide_columns` (ids `1`–`5` → 48; a 2,000-character text → 400; measure = 8 px per char); `widths_for_many_and_repeated_columns` (250 columns, two called `id`); `cell_text_table` (line breaks → spaces, 301 characters → 300 + "…", `Null`, `Text("NULL")`, binary of 40 bytes); `tokens_match_spec` gains `STRIPE`; `#[gpui::test] a_result_with_no_rows_shows_headers`.
- [ ] **Step 2–4:** Fails; implement; passes.
- [ ] **Step 5:** Commit `feat(app): show query results in a table`.

### Task 8: Finish

- [ ] **Step 1:** Update Main §1, §2.3, §7 (independent screens, tabs, `STRIPE`, shortcuts), §11.2 (quit over all screens), §10.4 (`ui.active_tab`), `.claude/rules/ui-style.md` (`STRIPE`).
- [ ] **Step 2:** `cargo test --workspace` and `cargo clippy --workspace --all-targets` pass.
- [ ] **Step 3: By hand** on a sample SQLite file: create a connection; run, stop and fail a query; switch between two connections; the example in Spec §5.2 is coloured correctly; restart and find text, caret and selection back. Compare a screenshot with the AI Sessions tab, and check that the stripe is visible but quiet.
- [ ] **Step 4:** Bump `Y` in the root `Cargo.toml` (`.claude/rules/versioning.md`), `cargo check`, reinstall (`.claude/rules/local-install.md`), mark the task `Done` in `INDEX.md`, commit `feat: add the Database tab with SQLite`.

## Definition of Done
- [x] Every test named above exists and passes; clippy is clean.
- [ ] The hand check in Task 8 is done, with a screenshot.
- [ ] The AI Sessions tab behaves as before (hand check in Task 1), and `screens_do_not_know_each_other` passes.
- [x] Specs, rules, version and index updated; app reinstalled; committed.

The two hand checks are still open. A screenshot covered only the tabs, the editor and the result table; creating, stopping, switching and restarting, the AI Sessions sidebar, terminal keys, `trlui <path>`, quitting and the window position were not tried by hand. Mark the task Done once they are.

## Carried over from Task 11

- After a failed run, read `Database::tx_state()`: the error carries no transaction state, and SQLite can end a transaction on error.
- Stop doesn't work while SQLite waits for a lock (up to the busy timeout, 300 s). The 5 s rule of spec §6.5 and quitting must not wait for `close()` then.
- `SAVEPOINT` outside `BEGIN` opens a transaction that isn't tracked, so no warning appears before closing it.
- A query with parameters (`:v`, `?`) runs them as `NULL`.
