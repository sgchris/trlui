# Task 16 — Query tabs in the Database screen

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan step by step. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Each database connection has its own row of independent, named query tabs that survive a restart.

**Architecture:** A tab replaces the connection as the unit of work. `DbState` keys query texts and `DbSession`s by a new `TabId`, so each tab gets its own text, result and database link without changing how a session runs queries. The tab list is saved with its connection in `databases.json`; each text stays in its own file.

**Tech stack:** Rust, `gpui` 0.3.0, `gpui-component` 1.1.0, `trlui-db`. No new crates.

**Depends on:** 11, 12, 13, 14 (their code is merged). **Spec:** [database spec](../.foundation/trlui_database_client_specification.md) §1.3, §4.1, §5, §6.5, §6.6, §7.4, §11, §16. This task reverses "Several query tabs per connection" in §1.3 and decision 2 in §16.

## Behavior

```text
│ [● shop-dev ▾]  [refresh]                Ctrl+Enter  [▶ Run query] │
├───────────────────────────────────────────────────────────────────┤
│ [Tab 1 ×] [● orders ×] [Tab 3 ×] [+]                              │
├───────────────────────────────────────────────────────────────────┤
│ 1  SELECT * FROM orders WHERE total > 100;                        │
```

Status: **Confirmed** by the owner, or **Proposed** (told to the owner, or added here, and open to change).

| Topic | Rule | Status |
| :--- | :--- | :--- |
| Scope | Tabs belong to one connection. Changing the connection shows its own tabs. | Confirmed |
| Always visible | The tab row is shown for every connection, even with one tab, and ends with **+**. | Confirmed |
| Independence | Each tab has its own text, caret, scroll position, result, Table/JSON choice, database link and transaction. Tabs run queries at the same time. | Confirmed |
| Saved | Tabs, names, order, texts and the active tab of each connection are restored after a restart. Results are not, as today. | Confirmed |
| Close | Always asks, even for an empty tab. | Confirmed |
| Name | `Tab N` by default; can be renamed. | Confirmed |
| Upgrade | The existing text of a connection becomes its `Tab 1`, with its caret and scroll position. | Proposed |
| Number | One more than the highest `Tab N` among the connection's open tabs; `Tab 1` when there is none. | Proposed |
| After closing | The tab to the right becomes active, or the one to the left when there is none. Closing the last tab leaves a new, empty `Tab 1`. | Proposed |
| Closed text | Deleted for good. The dialog says so. | Proposed |
| Rename | Double-click, or **Rename** in the right-click menu. `Enter` or clicking away saves, `Escape` cancels. A blank name keeps the old one. Two tabs may share a name. | Proposed |
| Mouse | Click selects, `×` or middle-click asks to close, **+** adds a tab at the end and puts the caret in it. | Proposed |
| Keys | New `Ctrl+T`, close `Ctrl+W`, next `Ctrl+Tab`, previous `Ctrl+Shift+Tab` (wrapping). On macOS `Cmd+T` and `Cmd+W`; there `Cmd+W` closes a query tab instead of the window while the Database screen has focus. | Proposed |
| Connecting | A tab opens its link when it is first shown. At startup only the active tab connects. | Proposed |
| Activity dot | Accent while the tab's query runs or its download runs the query again, amber while its transaction is open; accent wins. | Proposed |

**Whole connection, not one tab**
- **Disconnect**, **Edit** and **Delete** act on all of the connection's tabs. Their warnings count work in any of them.
- **Refresh** reloads the suggestions of every connected tab, and so does a query that changes the schema. A change in an open transaction reaches the other tabs only on a Refresh after `COMMIT`.
- A login typed after a rejection is used by every tab of that connection that isn't connected.
- In the connection list, the dot is the best state of the tabs: connected, then connecting, then failed, then disconnected. The selector's own dot and the top bar show the active tab.

**Non-goals:** reordering tabs, moving or copying tabs between connections, reopening a closed tab, a limit on tabs.

## Approaches considered

| | Approach | For | Against |
| :--- | :--- | :--- | :--- |
| **A (chosen)** | Key today's `DbSession`, editor and results view by tab | Full independence with the tested run, stop, download and quit code unchanged | One database link per used tab |
| B | One session that holds several runs | Fewer links | Rewrites the riskiest code; transactions can't be separate |
| C | Save each tab as a hidden copy of the connection | Little new storage code | Passwords stored once per tab; editing a connection must update all copies |

**File version:** `databases.json` goes to version **2**. With optional fields in version 1, an older Trlui would drop the tab list on its next save. With version 2 it refuses the file and leaves it alone.

## Global constraints
- `trlui-core` and `trlui-db` never depend on `gpui`, `gpui-component` or `tokio`. No new crates and no version changes of existing ones.
- Only `DbState` writes `databases.json` and `queries/`. The migration runs inside `store::load`, which only `DbState` calls.
- Never log passwords, query text, tab names or results.
- Never lose query text. If the migration fails, the Database screen is locked with the reason and nothing is overwritten.
- UI uses only `theme::tokens` and `Status` colors, sizes from `theme.rs`, `icon` / `icon_button`, a 4 px grid, and click targets of at least 28 px.
- Tests use `TrluiPaths::from_base`.
- Every commit compiles and passes the tests. Stay on the current branch.

## Review focus
1. The app dies halfway through the upgrade: the next start finishes it and every text is there. (Step 1)
2. A save is still pending when its tab is closed: the text file must not come back. (Step 2)
3. A tab is closed while its query is running or its transaction is open: the dialog says what is lost, and the other tabs keep working. (Step 4)
4. More tabs than fit: **+** stays reachable and the active tab is scrolled into view. (Step 4)
5. One tab holds a SQLite write lock: a write in another tab ends with the database's "locked" error after the busy timeout, and that tab stays usable. (Step 3)

## Files

| File | Change |
| :--- | :--- |
| `crates/trlui-core/src/ids.rs`, `paths.rs` | `TabId`; `query_path` takes a `TabId`; `legacy_query_path` |
| `crates/trlui-db/src/tabs.rs` (new) | `QueryTab`, `QueryTabs`: names, order, active tab |
| `crates/trlui-db/src/{lib,model,store}.rs` | `ConnectionConfig.tabs`, version 2, migration, text files by tab |
| `crates/trlui-app/src/database/state.rs` | Tab operations; sessions and texts by tab |
| `crates/trlui-app/src/database/{view,editor,completion}.rs` | Editors, results and suggestions by tab |
| `crates/trlui-app/src/database/{session,login_dialog,connection_form,top_bar,form_model}.rs` | Whole-connection actions |
| `crates/trlui-app/src/database/tab_bar.rs` (new) | The tab row, renaming, closing |
| `crates/trlui-app/src/theme.rs` | Tab row sizes |
| Specs, `ui-style.md`, `Cargo.toml`, `Cargo.lock` | Step 5 |

---

## Step 1: Tabs in the model and on disk

**Interfaces — produces:**
```rust
// trlui-core
prefixed_id!(TabId, "tab_");
impl TabId { pub fn from_connection(id: &ConnectionId) -> TabId }   // same ULID, "tab_" prefix
impl TrluiPaths {
    pub fn query_path(&self, id: &TabId) -> PathBuf                 // queries/<tab_id>.sql
    pub fn legacy_query_path(&self, id: &ConnectionId) -> PathBuf   // queries/<db_id>.sql
}

// trlui-db::tabs
pub struct QueryTab { pub id: TabId, pub name: String, pub caret: usize, pub scroll_line: usize }
pub struct QueryTabs { active: TabId, items: Vec<QueryTab> }        // never empty; `active` is always in it
impl QueryTabs {
    pub fn single(id: TabId, caret: usize, scroll_line: usize) -> Self   // named "Tab 1"
    pub fn items(&self) -> &[QueryTab];
    pub fn active(&self) -> &TabId;
    pub fn get(&self, id: &TabId) -> Option<&QueryTab>;
    pub fn add(&mut self) -> TabId;                      // at the end, becomes active
    pub fn activate(&mut self, id: &TabId) -> bool;      // these four: whether anything changed
    pub fn rename(&mut self, id: &TabId, name: &str) -> bool;
    pub fn close(&mut self, id: &TabId) -> bool;
    pub fn set_position(&mut self, id: &TabId, caret: usize, scroll_line: usize) -> bool;
}
impl Default for QueryTabs                               // single(TabId::new(), 0, 0)

// trlui-db::model: `caret` and `scroll_line` are replaced by
#[serde(default)] pub tabs: QueryTabs,

// trlui-db::store
pub const DATABASES_VERSION: u32 = 2;
pub fn load_query(paths: &TrluiPaths, id: &TabId) -> io::Result<String>
pub fn save_query(paths: &TrluiPaths, id: &TabId, text: &str) -> io::Result<()>
pub fn delete_query(paths: &TrluiPaths, id: &TabId) -> io::Result<()>
```

Version 2 of a connection in `databases.json`:
```json
{ "id": "db_01JG...", "name": "shop-dev",
  "tabs": { "active": "tab_01JG...", "items": [
    { "id": "tab_01JG...", "name": "Tab 1", "caret": 42, "scroll_line": 0 },
    { "id": "tab_01JK...", "name": "orders", "caret": 0, "scroll_line": 0 } ] },
  "kind": "postgres" }
```

- [ ] **1.1 Write the failing tests in `tabs.rs`:**
  - `new_tabs_take_the_next_number`: default → names `["Tab 1"]`; two `add()` → `["Tab 1", "Tab 2", "Tab 3"]`, the last active; close `Tab 2`, add → `Tab 4`; rename `Tab 4` to `orders`, add → `Tab 4`.
  - `odd_names_do_not_break_numbering`: tabs renamed to `Tab 99999999999999999999`, `tab 7`, `Tab 07x` are ignored; next is one more than the highest valid number.
  - `closing_moves_to_a_neighbour`: of A B C with B active, closing B activates C; closing C then activates A. Closing an inactive tab keeps the active one.
  - `closing_the_last_tab_leaves_a_new_one`: one item, named `Tab 1`, with a different id.
  - `rename_trims_and_refuses_blank`: `"  orders "` → `orders`; `"   "` → `false`, name unchanged.
  - `unknown_ids_change_nothing`: all four return `false`.
  - `a_damaged_list_is_repaired`: JSON with an unknown `active` activates the first item; `items: []` becomes one `Tab 1`.
- [ ] **1.2 Write the failing tests in `store.rs`:**
  - `version_1_becomes_tab_1`: a version 1 file with two connections, one with `caret` 42, `scroll_line` 3 and text `select 1`, one with no text file. After `load`: each has one tab `Tab 1` with id `TabId::from_connection(..)`; the first keeps 42 and 3; its text loads as `select 1`; `queries/<db_id>.sql` is gone; the file on disk has `"version": 2`. A second `load` returns an equal value.
  - `an_interrupted_upgrade_finishes`: version 1 file on disk, but the text already at `queries/<tab_id>.sql` → `load` keeps that text. With both files present, the tab file wins and the old file stays.
  - `a_failed_upgrade_changes_nothing`: make the rename fail by putting the text at the old path and a non-empty **directory** at the new one → `load` returns `Err`, `databases.json` is byte-for-byte unchanged, and the old text is still there.
  - Change `newer_version_is_refused_and_untouched` to version 3.
- [ ] **1.3 Run** `cargo test -p trlui-core -p trlui-db`. Expected: it fails to compile, naming the missing types.
- [ ] **1.4 Implement `TabId` and the paths, then `QueryTabs`.** Repair through `#[serde(from = "...")]` on a private raw struct, so no `QueryTabs` can break its rule. Parse numbers as `u32` after an exact `"Tab "` prefix and add in `u64`.
- [ ] **1.5 Implement the migration in `store::load`,** for a parsed file with `version == 1`, in this order:
  1. For each connection, read `caret` and `scroll_line` from the version 1 entry and set `tabs = QueryTabs::single(TabId::from_connection(&id), caret, scroll_line)`.
  2. If the new text path is a file, leave both files alone. Otherwise, if the old one exists, `fs::rename` it. Return `DbStoreError::Io` on any failure.
  3. Set `version = 2` and `save` it.

  The id is derived from the connection, so running this again after a crash finds the same files. A corrupt version 1 file takes the existing corrupt path.
- [ ] **1.6 Update the users of the removed fields:** the sample and defaults tests in `model.rs`, both files in `crates/trlui-db/tests/`, and in the app `form_model.rs`, `connection_form.rs`, `test_support.rs` (`tabs: Default::default()`). New and duplicated connections start with one empty tab.
- [ ] **1.7 Run** `cargo test -p trlui-core -p trlui-db`. Expected: pass. The app doesn't compile yet, so **commit together with Step 2**.

## Step 2: One session, text and editor per tab

No visible change yet: every connection still has one tab.

**Interfaces — consumes** Step 1. **Produces**, on `DbState`:
```rust
pub fn active_tab(&self) -> Option<&TabId>                        // of the selected connection
pub fn connection_of(&self, tab: &TabId) -> Option<&ConnectionConfig>
pub fn add_tab(&mut self, id: &ConnectionId, cx: &mut Context<Self>) -> Option<TabId>
pub fn activate_tab(&mut self, tab: &TabId, cx: &mut Context<Self>)
pub fn rename_tab(&mut self, tab: &TabId, name: &str, cx: &mut Context<Self>)
pub fn close_tab(&mut self, tab: &TabId, cx: &mut Context<Self>)
pub fn session(&mut self, tab: &TabId, cx: &mut Context<Self>) -> Option<Entity<DbSession>>
pub fn existing_session(&self, tab: &TabId) -> Option<Entity<DbSession>>
pub fn sessions_of(&self, id: &ConnectionId) -> Vec<Entity<DbSession>>   // existing ones, in tab order
pub fn query_text(&self, tab: &TabId) -> String
pub fn set_query(&mut self, tab: &TabId, text: String, caret: usize, scroll_line: usize, cx: &mut Context<Self>)
```
`SqlEditor::new(db, tab: TabId, dialect, window, cx)` and `SqlCompletion::new(db, tab: TabId, dialect)`. In `DatabaseView`, `editors`, `editor_subs`, `results`, `watched` and `asked_login` are keyed by `TabId`, and `session()` returns the active tab's session.

- [ ] **2.1 Write the failing tests in `state.rs`:**
  - `each_tab_keeps_its_text`: connection A with four tabs and B with one; give each a different text, caret and scroll line; make A's third tab active; `flush_sync`; reopen → the same texts, positions, names, order and active tabs, and B's tab is untouched.
  - `closing_a_tab_deletes_only_its_text`: the closed tab's file is gone and its neighbour's stays.
  - `a_pending_save_does_not_bring_a_closed_tab_back`: `set_query`, then `close_tab` before the 500 ms pause; advance the clock and `flush_sync` → no file for that tab. Then `set_query` on the closed id → still no file.
  - `deleting_a_connection_deletes_all_its_texts`: three tabs, one never read since the start → no files left.
  - `editing_a_connection_keeps_its_tabs`: `save_connection` with a config whose `tabs` is the default keeps the saved tabs.
  - `a_locked_file_refuses_tab_changes`: extend `newer_file_locks_the_tab` (now version 3) with add, rename, activate and close.
- [ ] **2.2 Write the failing test in `view.rs`,** `tabs_run_independently`, on a SQLite file: tab 1 runs the endless query from `running_shows_stop_and_stop_ends_it`; tab 2 runs `select 2` and finishes while tab 1 is still `Running`; switching back shows tab 1 running; stopping it leaves tab 2's result in place.
- [ ] **2.3 Implement in `state.rs`.**
  - `Key::Query` and the `Write` variants carry a `TabId`. Every tab operation checks `locked` first.
  - `activate_tab` saves the text being left at once, as `select` does.
  - `close_tab` follows `delete_connection`: end the session, forget the text and its failing mark, then queue the delete through `Writers`, so an older save can't win.
  - `save_connection` copies the old `tabs` and, if the target changed, closes the sessions of all its tabs.
  - Error texts name both: `the query text of “Tab 2” in “shop-dev”`.
- [ ] **2.4 Implement in `editor.rs`, `completion.rs` and `view.rs`.** `prune` drops what belongs to tabs that no longer exist. Take the tab from `active_tab()`, never from `session.config().id`.
- [ ] **2.5 Adapt the existing tests** to pass a tab id. Their assertions stay as they are.
- [ ] **2.6 Run** `cargo test --workspace`. Expected: pass.
- [ ] **2.7 Commit** Steps 1 and 2: `refactor(db): keep query text and sessions per tab`.

## Step 3: Actions on the whole connection

**Interfaces — produces:**
```rust
// session.rs
pub struct SchemaChanged;                                  // emitted after a query with `changes_schema`
impl EventEmitter<SchemaChanged> for DbSession {}
pub fn use_login(&mut self, username: Option<String>, password: Option<Password>)   // stores it, doesn't connect
pub fn is_busy(&self) -> bool                              // running, exporting, or in a transaction
// state.rs
pub fn conn_state(&self, id: &ConnectionId, cx: &App) -> ConnState   // best state of its tabs
pub fn reload_schemas(&mut self, id: &ConnectionId, cx: &mut Context<Self>)   // connected tabs only
pub fn disconnect_all(&mut self, id: &ConnectionId, cx: &mut Context<Self>)
```

- [ ] **3.1 Write the failing tests:**
  - `a_schema_change_reaches_the_other_tabs` (`state.rs`): two connected tabs on one SQLite file; tab 1 runs `create table t (x)`; tab 2's `schema()` gains `t`.
  - `disconnect_and_delete_cover_every_tab` (`view.rs`): `begin` in the hidden tab. Disconnect asks and mentions uncommitted changes; confirming leaves both tabs disconnected. The same for `confirm_delete`.
  - `editing_warns_about_a_hidden_tab` (`connection_form.rs`): `interrupts` is true when only the hidden tab has a transaction.
  - `a_login_is_shared_with_tabs_not_connected` (`connection_form.rs`, beside the login test): two failed tabs; log in on one → the other's `config()` has the new username and its state is unchanged.
  - `the_list_shows_the_best_state` (`state.rs`): failed and connected → connected; failed and disconnected → failed.
  - `a_lock_in_one_tab_is_an_error_in_the_other` (`state.rs`): busy timeout 1 s; tab 1 runs `begin immediate`; an insert in tab 2 ends in an error whose message contains `locked`; `select 1` in tab 2 then works.
- [ ] **3.2 Run them.** Expected: fail.
- [ ] **3.3 Implement.** `DbState::session` subscribes to `SchemaChanged` when it creates a session and reloads the siblings, not the sender, which already reloads itself. `DbState::set_login` calls `use_login` on siblings that are not `Connected` or `Connecting`. In `top_bar.rs`, Refresh calls `reload_schemas`, the list rows use `conn_state`, and Disconnect is offered when `conn_state` is `Connected`.
- [ ] **3.4 Run** `cargo test -p trlui-app`. Expected: pass.
- [ ] **3.5 Commit:** `refactor(db): connection actions cover every tab`.

## Step 4: The tab row

**Interfaces — produces:** `tab_bar.rs` with
```rust
actions!(database, [NewQueryTab, CloseQueryTab, NextQueryTab, PreviousQueryTab]);
pub fn bind_keys(cx: &mut App)                 // called from editor::bind_keys
impl DatabaseView {
    pub(super) fn tab_bar(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement
    pub(super) fn new_tab(&mut self, window: &mut Window, cx: &mut Context<Self>)
    pub(super) fn select_tab(&mut self, tab: &TabId, window: &mut Window, cx: &mut Context<Self>)
    pub(super) fn confirm_close_tab(&mut self, tab: TabId, window: &mut Window, cx: &mut Context<Self>)
    pub(super) fn start_rename_tab(&mut self, tab: &TabId, window: &mut Window, cx: &mut Context<Self>)
}
```
and in `theme.rs`: `QUERY_TAB_BAR_HEIGHT: f32 = 36.0`, `QUERY_TAB_MAX_WIDTH: f32 = 180.0`.

**Look**
- 36 px high, between the top bar and the editor, `SURFACE` with a 1 px `BORDER` line below, 12 px side padding, 4 px between tabs.
- Tabs match the window tabs in `shell/mod.rs`: 28 px high, 6 px radius; active has `SELECTION_BG` and `ACCENT` text, the others `TEXT_MUTED` and `HOVER`.
- A long name is truncated, with the full name in a tooltip. The 8 px activity dot is before the name.
- `×` is `IconName::X` with the tooltip "Close tab", shown on the active tab and on hover. Its space is reserved, so tabs don't change width. It stops propagation.
- The tabs are in a `min_w_0` box that scrolls sideways. **+** (`IconName::Plus`, tooltip "New tab") is a `flex_none` sibling after it: beside the last tab when there is room, fixed at the right edge when there isn't. Scroll to the active tab only when it changes, so it doesn't fight the user's scrolling.

**Close dialog,** through `open_confirm`: title `Close “Tab 2”?`, button **Close tab**, `destructive: true`, `focus_cancel: false`. The body joins, with spaces, those that apply:
1. `This deletes the tab and its query text.` (always)
2. `The running query is stopped.`
3. `The download in progress is cancelled.`
4. `Uncommitted changes will be lost.`

- [ ] **4.1 Write the failing `gpui` tests in `tab_bar.rs`,** with debug selectors `query-tab-<index>`, `close-tab-<index>` and `new-tab`:
  - `plus_adds_a_tab_and_focuses_it`: click `new-tab`, type `select 9` → `Tab 2` is active and holds that text; `Tab 1` is unchanged.
  - `closing_always_asks`: clicking `close-tab-0` on an empty tab opens the dialog; `escape` keeps the tab; again with `enter` closes it.
  - `closing_the_only_tab_leaves_an_empty_one`: afterwards the row shows one `Tab 1`, and typing goes into it.
  - `closing_a_busy_tab_warns_and_spares_the_others`: with a transaction open in tab 1 and a query running in tab 2, closing tab 1 names the uncommitted changes in the body, and tab 2 is still running afterwards. Test the body through a pure function `close_body(running: bool, download: bool, transaction: bool) -> String`, with all eight combinations.
  - `rename_with_enter_escape_and_blank`: double-click, type, `enter` → renamed; `escape` → unchanged; blank → unchanged. After each, the editor has the focus.
  - `many_tabs_keep_plus_and_the_active_tab_visible`: 40 tabs in the default test window → the bounds of `new-tab` and of the active tab are inside the window, both with the last and the first tab active.
  - `keys_work_from_the_editor`: new, next, previous with wrapping, and close, with the caret in the editor. No keystroke changes the text.
  - `switching_connection_shows_its_own_tabs`: A with four tabs, B with one.
- [ ] **4.2 Run them.** Expected: fail to compile.
- [ ] **4.3 Implement.**
  - Bind each key in both `SCREEN_CONTEXT` and `INPUT_CONTEXT`, as `RunQuery` is, so it wins over the input's own keys and over the app-wide `Cmd+T` and `Cmd+W`.
  - Follow `ui/sidebar/item_row.rs` for renaming (`InputState`, commit on `PressEnter` or `Blur`, cancel on `Escape`). End a rename before closing or switching tabs. `Escape` must not commit through the `Blur` that follows it.
  - `new_tab` and `select_tab` create the editor before focusing it, then `connect` the session. After a close, focus the new active tab's editor, because the dialog would return the focus to an editor that is gone.
  - Subtract `QUERY_TAB_BAR_HEIGHT` from `available` in `body`.
- [ ] **4.4 Run** `cargo test -p trlui-app`. Expected: pass.
- [ ] **4.5 Look at it.** Run the app with a temporary home folder, so the real `~/.trlui` is not upgraded yet. Compare a screenshot with the AI Sessions screen, per `ui-style.md`: 1, 4 and 40 tabs, a long name, a rename in progress, a running tab and an open transaction.

## Step 5: Documents, version, install

- [ ] **5.1 Database spec:** revision 7. §1.3 drop the non-goal; §4.1 layout, tab rules, list dot, Disconnect and Refresh; §5 text per tab; §5.1 keys; §6.5 "the tab accepts no second query"; §6.6; §7.4 shared reloads; §9 and §10 sizes that mention the editor's space; §11 version 2, `queries/<tab_id>.sql` and the upgrade; §14 tests; §15 this task; §16 decision 2 replaced and the choices above added.
- [ ] **5.2 Main spec:** §7.6 the new keys, with `Cmd+W` in the Database screen; §10 `queries/<tab_id>.sql`. Add the tab row to `.claude/rules/ui-style.md` and the main spec §7.
- [ ] **5.3 Version:** the next minor version, `0.12.0` from today's `0.11.0`, in `Cargo.toml`; run `cargo check --workspace` to update `Cargo.lock`.
- [ ] **5.4 Run** `cargo test --workspace`. Expected: pass. If `TRLUI_TEST_POSTGRES_URL` is not set, say that the PostgreSQL tests were skipped.
- [ ] **5.5 Back up `~/.trlui/databases.json` and `~/.trlui/queries/`,** then reinstall per `.claude/rules/local-install.md`. An older Trlui can't open the upgraded file.
- [ ] **5.6 After a restart, check with the real connections:** the old texts are in `Tab 1`; add, rename and close tabs; restart again and find the same tabs, texts and active tab.
- [ ] **5.7 Mark this task `Done`** in `INDEX.md`, tick the list below, and commit Steps 4 and 5: `feat(db): query tabs for each connection (0.12.0)`.

## Definition of Done
- [ ] Every connection has its own tabs; the row is always visible and ends with **+**
- [ ] Tabs run separately: text, result, database link and transaction
- [ ] Tabs, names, texts and active tabs survive a restart; old texts became `Tab 1`
- [ ] Closing always asks and names the work it would interrupt
- [ ] Renaming by double-click and menu; default names are `Tab N`
- [ ] Disconnect, Edit, Delete, Refresh and login cover every tab of the connection
- [ ] Tests above pass; specs and UI rules updated; checked in the running app

## Testing & Verification
`cargo test --workspace`, `cargo check --workspace`, then the running app (4.5 and 5.6). On macOS, also check that `Cmd+W` closes a query tab in the Database screen and still closes the window in AI Sessions.
