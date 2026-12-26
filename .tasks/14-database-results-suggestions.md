# Task 14: Results, Suggestions and Finish Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan step by step. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Complete the Database tab: suggestions while typing, cell selection and copying, the value panel, the JSON view, full downloads, and a safe quit.

**Architecture:** Suggestions are a pure function in `trlui-db` (`text, caret, schema → list`) with a thin adapter to the editor's completion interface. Selection is a pure model that the existing `GridDelegate` draws. The JSON view is a read-only editor whose rows are mapped to records for the stripes.

**Tech Stack:** `gpui` 0.3.0, `gpui-component` 1.1.0 with `tree-sitter-json`, `lsp-types` 0.97, `trlui-db`.

**Spec:** [`trlui_database_client_specification.md`](../.foundation/trlui_database_client_specification.md) §7, §8, §9, §10, §12, §14.

**Depends on:** 12 and 13.

## Global Constraints

- After `FROM`, `JOIN`, `UPDATE`, `INTO` or `TABLE`: tables, views, `WITH` names and schemas, and **no columns**.
- `Tab` accepts a suggestion. `Enter` never does. At most 50 items.
- **A download always has every row.** If that isn't possible, there is no download and the reason is shown.
- Table view saves CSV; JSON view saves JSON.
- Value panel: min 240 px, default 25%, max 60% of the results width; grid min 320 px. Stripe `STRIPE` (`#F8F8FB`) in both views. JSON view at most 5 MB.
- Results are read-only. Quit stays within the existing 6 s.
- Add `lsp-types = "0.97"` (the version `gpui-component` uses) to `trlui-app`, and the feature `tree-sitter-json` to `gpui-component`. No other new dependencies.
- Everything here stays inside `trlui-db` and `trlui-app/src/database/`. If `shell/` or AI Sessions code seems to need a change, the design is wrong; stop and check. `screens_do_not_know_each_other` must keep passing.
- Follow `.claude/rules/ui-style.md`. Commit after each task; bump the version once, in Task 8.

## Files

| File | Responsibility |
| :--- | :--- |
| `trlui-db/src/sql/complete.rs` | Context detection, ranking, quoting |
| `database/completion.rs` | `CompletionProvider` adapter |
| `database/selection.rs` | Pure `GridSelection` model |
| `database/grid.rs` | Drawing the selection, mouse, keys, context menu |
| `database/value_panel.rs` | Value panel |
| `database/json_view.rs` | JSON text, record map, stripes |
| `database/results.rs` | Table/JSON switch, Download, value panel layout |
| `database/session.rs` | `export` |
| `database/screen.rs`, `database/state.rs` | Unfinished work and shutdown |

## Library facts (verified in the 1.1.0 source)

- `state.update(cx, |s, _| s.lsp_mut().completion_provider = Some(Rc::new(provider)))`. `CompletionProvider::completions(&self, text: &Rope, offset, CompletionContext, window, cx) -> Task<Result<CompletionResponse>>` and `is_completion_trigger(&self, offset, new_text: &str, cx) -> bool` (`offset` is where the new text starts).
- An item with `text_edit: Some(CompletionTextEdit::Edit(TextEdit { range, new_text }))` replaces exactly that range. Make positions with `RopeExt::offset_to_position`. The default list doesn't re-filter, so return the final order.
- `DataTable` selects one cell at most. `render_td` returns the cell's element, so it can carry `on_mouse_down`, `on_mouse_move` and a background. `Tab` and arrows in the table are its own actions; the grid's bindings go in a deeper key context.
- `LineDecorationProvider::line_decorations(rows, cx)` is asked every frame for the visible rows, so it must be a lookup and not a scan.
- `cx.prompt_for_new_path(directory, Some("name.csv"))` returns `Ok(Ok(Some(path)))`, or `None` when cancelled.

## Review Focus

1. **Caret in the middle of existing SQL** (`SELECT na| FROM users`): replaces only `na`, and knows the table that comes later. Test: `uses_tables_after_the_caret` (Task 1).
2. **Copying a very large selection or a 50 MB cell:** no freeze; the clipboard has the full value. Test: `copy_uses_full_values` (Task 3).
3. **Download chosen over the database file itself, or into a folder that disappears:** a clear error, nothing damaged. Test: `cannot_overwrite_the_open_database` (Task 6).
4. **Running a new query while the old result is being saved from its spool file:** the download still finishes. Test: `spool_outlives_a_new_result` (Task 6).
5. **Quit during an export or with an open transaction:** asks first; no `.part` file is left. Test: `quit_cancels_export_and_removes_part_file` (Task 7).

---

### Task 1: Suggestion engine

**Files:** Create `crates/trlui-db/src/sql/complete.rs`.

**Interfaces — Consumes:** `blocks`, `lex_block`, `split`, `is_reserved`, `functions`, `Schema`. **Produces:**
```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq)] pub enum SuggestionKind { Keyword, Table, View, Column, Alias, Schema, Function, JoinCondition }
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Suggestion { pub label: String, pub insert: String, pub kind: SuggestionKind, pub detail: String }
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Suggestions { pub replace: Range<usize>, pub items: Vec<Suggestion> }
pub fn suggest(text: &str, caret: usize, schema: &Schema, d: Dialect) -> Suggestions;
/// Whether typing `typed`, which ends at `caret`, should open the list.
pub fn should_open(text: &str, caret: usize, typed: &str, d: Dialect) -> bool;
```
Method:
1. Take the block with the caret, and in it the statement with the caret (or the tail after the last semicolon). Return nothing inside `Str`, `LineComment` or `BlockComment`.
2. `replace` is the word, or the opened quoted name, touching the caret on its left. The part right of the caret is kept.
3. Find the innermost parenthesis level at the caret, and collect the sources of that level: `FROM`, `JOIN`, `UPDATE`, `INTO`, `DELETE FROM` items with aliases, `WITH` names (with their select-list names when simple), and subqueries with aliases. Outer levels come after.
4. The last significant tokens before the word decide the context, by the table in Spec §7.2. Context comes from one `enum Context { Start, TableName, AfterTable { update: bool }, Expression { clause }, AfterExpression { clause }, Dotted(String), InsertColumns(table) }`, tested on its own.
5. Ranking: prefix match, then word-part match (after `_`, or at a capital letter), then the context's order, then name. Drop non-matches. Cut to 50.
6. Quote a name when it is reserved, isn't a plain identifier, or (PostgreSQL) has upper-case letters. Tables with `visible == false` insert `schema.name`.

- [ ] **Step 1: Failing tests.** Fixture: `customers(id, name, is_customer)`, `orders(id, customer_id → customers.id, total, created_at)`, view `recent_orders(id)`, hidden table `audit.log(id, message)`, table `MixedCase(id)`. `labels(t)` puts the caret at `|` and returns labels in order.
```rust
#[test] fn after_from_there_are_tables_and_no_columns() {
    for t in ["select * from |", "select * from customers join |", "update |", "insert into |", "select * from customers, |", "SELECT * FROM cu|"] {
        let s = at(t);
        assert!(s.items.iter().all(|i| i.kind != SuggestionKind::Column), "{t}");
        assert!(s.items.iter().any(|i| i.label == "customers"), "{t}");
    }
}
#[test] fn uses_tables_after_the_caret() {
    let s = at("select na| from customers");
    assert_eq!(s.items[0].label, "name");
    assert_eq!(s.replace, 7..9);
}
#[test] fn start_of_query() { assert_eq!(labels("sel|")[0], "select"); assert_eq!(labels("SEL|")[0], "SELECT"); assert!(labels("|").contains(&"INSERT INTO".into())); }
#[test] fn after_table() { let l = labels("select * from customers |"); assert_eq!(l[0], "WHERE"); assert!(l.contains(&"ORDER BY".into())); assert_eq!(labels("update customers |")[0], "SET"); }
#[test] fn alias_dot() { assert_eq!(labels("select o.| from orders o join customers c on true"), ["id", "customer_id", "total", "created_at"]); }
#[test] fn schema_dot() { assert_eq!(labels("select * from audit.|"), ["log"]); }
#[test] fn insert_columns_skip_used() { assert_eq!(labels("insert into customers (id, |"), ["name", "is_customer"]); }
#[test] fn join_condition_first() { assert_eq!(at("select * from orders o join customers c on |").items[0].insert, "o.customer_id = c.id"); }
#[test] fn word_part_match() { assert_eq!(labels("select cust| from customers")[0], "is_customer"); }
#[test] fn quoting() { assert_eq!(insert_of("select * from mixed|", "MixedCase", Dialect::Postgres), "\"MixedCase\""); assert_eq!(insert_of("select * from lo|", "log", Dialect::Postgres), "audit.log"); }
#[test] fn nothing_in_strings_or_comments() { assert!(labels("select 'fr|'").is_empty()); assert!(labels("-- fr|").is_empty()); }
#[test] fn other_queries_do_not_leak() { assert!(!labels("select * from orders\n\nselect | from customers").contains(&"total".into())); }
#[test] fn with_names_and_subqueries() { /* "with a as (select id from orders) select * from |" offers a; inner query sees its own tables first */ }
#[test] fn opens_after_from_space_not_after_other_spaces() { assert!(opens("select * from |", " ")); assert!(opens("o.|", ".")); assert!(opens("s|", "s")); assert!(!opens("select 1 |", " ")); }
#[test] fn large_schema_is_fast() { /* 5,000 tables × 20 columns: suggest() under 20 ms in release; run with --release, ignored in debug */ }
```
- [ ] **Step 2–4:** `cargo test -p trlui-db complete` fails; implement; passes.
- [ ] **Step 5:** Commit `feat(db): suggest tables, columns and keywords`.

### Task 2: Suggestions in the editor

**Files:** Create `database/completion.rs`. Modify `database/editor.rs`.

- `SqlCompletion { session: WeakEntity<DbSession>, dialect }` implements `CompletionProvider`. It reads `DbSession::schema()`, runs `suggest` in the background with the text as a `String`, and returns a `CompletionResponse::Array` with `text_edit` set and `detail`, `kind` filled in.
- The schema arriving later needs no work: the next keystroke uses it.
- `Ctrl+Space` is the component's `ShowCompletions`; check that it is bound off macOS, and bind it in `SqlEditor` if not.

- [ ] **Step 1: Failing `#[gpui::test]`s** with a SQLite session: `typing_from_space_lists_tables`; `tab_inserts_the_table_and_enter_inserts_a_line`; `ctrl_space_opens_the_list`.
- [ ] **Step 2–4:** Fails; implement; passes.
- [ ] **Step 5:** Commit `feat(app): suggest SQL while typing`.

### Task 3: Selecting and copying

**Files:** Create `database/selection.rs`. Modify `database/grid.rs`.

**Interfaces — Produces:**
```rust
pub struct GridSelection { rows: usize, cols: usize, anchor: Option<(usize, usize)>, head: Option<(usize, usize)>, whole_rows: bool }
pub enum Move { Up, Down, Left, Right, RowStart, RowEnd, PageUp(usize), PageDown(usize), Top, Bottom }
impl GridSelection {
    pub fn new(rows: usize, cols: usize) -> Self;
    pub fn click(&mut self, cell: (usize, usize), extend: bool); pub fn click_row(&mut self, row: usize, extend: bool);
    pub fn drag_to(&mut self, cell: (usize, usize)); pub fn step(&mut self, m: Move, extend: bool); pub fn all(&mut self); pub fn clear(&mut self);
    pub fn range(&self) -> Option<(Range<usize>, Range<usize>)>; pub fn single(&self) -> Option<(usize, usize)>; pub fn contains(&self, cell: (usize, usize)) -> bool;
}
pub enum CopyAs { Plain, WithHeaders, Json }
pub fn copy_text(r: &ResultSet, s: &GridSelection, how: CopyAs) -> Option<String>;
```
- Behaviour: Spec §8.3. One cell copies `plain(cell)` with nothing quoted; several use `tsv`; JSON copies `record`s of the selected columns, in an array when there is more than one.
- Turn the table's own cell and row selection off. `SELECTION_BG` paints over the stripe; the head cell has a 1 px accent outline.
- Dragging past an edge scrolls one row or column every 50 ms (`scroll_to_row`, `scroll_to_col`) while the button is down. Releasing outside the window ends the drag.
- Keys in context `ResultsGrid`: arrows, `Shift`+arrows, `Home`/`End`, `PageUp`/`PageDown`, `Ctrl+Home`/`Ctrl+End`, `Ctrl+A`, `Ctrl+C`, `Enter` (open the value), `Escape` (close the panel, then clear). `Cmd` instead of `Ctrl` on macOS.
- Double-clicking a column's border restores its initial width; use `TableDelegate::fit_column` for that value.
- Copying more than 1 MB builds the text in the background.

- [ ] **Step 1: Failing tests:** `drag_in_any_direction_gives_a_rectangle`; `shift_arrows_keep_the_anchor`; `moves_stop_at_edges`; `whole_rows_ignore_columns`; `empty_grid_never_panics` (every method on 0×0); `copy_one_cell_is_raw` (text with a tab and quotes is unchanged); `copy_block_is_tsv`; `copy_with_headers`; `copy_uses_full_values` (a 1,000-character cell isn't cut at 300); `copy_json_nests`.
- [ ] **Step 2–4:** Fails; implement; passes.
- [ ] **Step 5:** Commit `feat(app): select and copy results`.

### Task 4: Value panel

**Files:** Create `database/value_panel.rs`. Modify `database/results.rs`.

**Interfaces — Produces:**
```rust
pub enum ValueBody { Null, Text(String), Json(String /*formatted*/), Hex(String) }
pub fn value_body(cell: &Cell) -> ValueBody;                    // JSON by the rule in Spec §8.4; Hex: first 64 KB, 16 bytes a line
pub fn panel_width(fraction: f32, available: f32) -> f32;       // 240..=min(60%, available - 320); 240 wins if they conflict
pub struct ValuePanel;
```
- Opens on double click or `Enter`; follows single-cell selection while open; closes with its button, `Escape`, a new result, or the JSON view. Layout: `h_resizable`; the fraction is saved in `DbUi::value_panel_fraction`.
- The body is a read-only `EditorState` (soft wrap on, no line numbers; `json` language for JSON). **Copy** gives the original value, not the formatted one.
- Hex line format: `00000010  48 65 6c 6c 6f …  Hello…`.

- [ ] **Step 1: Failing tests:** `width_rules` (0.25 of 1200 → 300; 0.25 of 800 → 240; 0.9 of 1000 → 600; 0.25 of 500 → 240); `body_table` (null, text, JSON text formatted, `"123"` as text, binary); `hex_is_cut_at_64_kb`; `#[gpui::test] double_click_opens_selection_updates_escape_closes`.
- [ ] **Step 2–4:** Fails; implement; passes.
- [ ] **Step 5:** Commit `feat(app): add the value panel`.

### Task 5: JSON view

**Files:** Create `database/json_view.rs`. Modify `database/results.rs`.

**Interfaces — Produces:**
```rust
pub struct JsonText { pub text: String, pub first_lines: Vec<usize> /* first line of each record */, pub shown: usize, pub total: usize }
pub fn json_text(r: &ResultSet, max_bytes: usize) -> JsonText;  // whole records only; at least one
pub fn is_striped(first_lines: &[usize], line: usize) -> bool;  // binary search; 2nd, 4th… record
```
- A `Table | JSON` segmented control in the results bar; the choice lives on `DbSession`, so it is per connection for this run.
- Text is built in the background once per result and kept. The view is a read-only `EditorState` with language `json`, no line numbers, no folding.
- Stripes come from a `LineDecorationProvider` using `is_striped`, with colour `STRIPE`.
- When cut: "Showing the first 120 of 500 records here. Download saves all rows."

- [ ] **Step 1: Failing tests:** `records_follow_each_other_without_brackets` (the sample in Spec §8.4, exactly); `stripes_alternate_by_record` (records of 4 and 6 lines: lines 0–3 plain, 4–9 striped, next plain); `cut_keeps_whole_records`; `no_rows_is_empty`; `#[gpui::test] switching_views_keeps_the_result`.
- [ ] **Step 2–4:** Fails; implement; passes.
- [ ] **Step 5:** Commit `feat(app): show results as JSON`.

### Task 6: Download

**Files:** Modify `database/session.rs`, `database/results.rs`.

**Interfaces — Consumes:** `write_result`, `CsvSink`, `JsonSink`, `PartFile`, `Database::export`. **Produces:**
```rust
pub enum ExportFormat { Csv, Json }
pub enum ExportPlan { FromMemory, RunAgain, Unavailable(String) }
pub fn export_plan(r: &ResultSet) -> ExportPlan;   // None|Spooled → FromMemory; More → RunAgain; Lost → Unavailable(reason)
pub fn suggested_file_name(connection: &str, now: DateTime<Local>, f: ExportFormat) -> String;
impl DbSession {
    pub fn export(&mut self, target: PathBuf, f: ExportFormat, cx: &mut Context<Self>);
    pub fn export_in_flight(&self) -> bool; pub fn stop_export(&mut self, cx: &mut Context<Self>);
}
```
- `RunAgain` uses the database and shows `Activity::Exporting`, so Run is disabled. `FromMemory` runs beside other work: it holds an `Arc` to the report, which keeps the spool file alive.
- If the connection was lost, `RunAgain` reconnects first. The SQL is `ResultSet::sql`, not the editor's text.
- File names: characters outside letters, digits, `-`, `_` and `.` become `-`. Example: `shop-dev-20261225-143005.csv`.
- Refuse a target that is the open SQLite file, or its `-wal`, `-shm` or `-journal` file (compare with `same_file`): "That file is the open database. Choose another name."
- The button's tooltip for `RunAgain`: "Runs the query again to save every row". For `Unavailable`: the reason, and the button is disabled.
- While saving, the bar shows "Saving · 120,000 rows" and **Cancel**. Done: a toast "Saved 1,204,332 rows to orders.csv" with **Show in folder** (`cx.reveal_path`). Failure: the reason, and "No file was saved."

- [ ] **Step 1: Failing tests:** `plan_for_each_rest`; `file_name_is_safe` (`"a/b: ç"`); and `#[gpui::test]`s with SQLite: `big_select_saves_every_row` (2,000 rows in both formats; CSV has 2,001 lines, JSON parses to 2,000); `returning_saves_every_row_and_inserts_once`; `cancel_leaves_no_file`; `cancel_keeps_an_existing_file`; `cannot_overwrite_the_open_database`; `spool_outlives_a_new_result`.
- [ ] **Step 2–4:** Fails; implement; passes.
- [ ] **Step 5:** Commit `feat(app): download full results`.

### Task 7: Quit

**Files:** Modify `database/screen.rs`, `database/state.rs`. The quit flow itself is `Shell`'s (Task 12) and doesn't change.

**Interfaces — Consumes:** `Screen`, `UnfinishedWork`. **Produces:**
```rust
pub fn unfinished(queries: usize, exports: usize, transactions: usize) -> Vec<UnfinishedWork>; // pure
impl DbState { pub fn shutdown(&mut self, cx: &mut Context<Self>) -> Task<()>; pub fn kill_all(&mut self, cx: &mut Context<Self>); }
```
- Texts: "1 query is still running" / "2 queries are still running"; "1 download is not finished" / "2 downloads are not finished"; "1 transaction is open" / "2 transactions are open", with the warning "Uncommitted changes will be lost."
- `shutdown`: refuse new work, cancel queries and downloads, wait up to 2 s for each, close connections. `kill_all` drops everything without waiting. Dropping a download removes its `.part` file.
- `flush` saves the files and then runs `clean_tmp`.

- [ ] **Step 1: Failing tests:** `unfinished_texts`; with a `Shell` holding only `DatabaseScreen`: `quit_cancels_export_and_removes_part_file`, `quit_with_an_endless_query_finishes_in_time` (under 6 s), `quit_deletes_spool_files`, `emergency_stop_keeps_the_text`.
- [ ] **Step 2–4:** Fails; implement; passes.
- [ ] **Step 5:** Commit `feat(database): stop database work on quit`.

### Task 8: Final checks

- [ ] **Step 1:** Update Main §7.2 (resizable panels), §7.6 (shortcuts), §11.2 (quit). Set the database spec's status to "implemented", and correct anything that was built differently.
- [ ] **Step 2:** `cargo test --workspace`, with the PostgreSQL server running and nothing skipped; `cargo clippy --workspace --all-targets`.
- [ ] **Step 3: By hand,** in a release build, for SQLite and PostgreSQL:
  - 500 rows by 200 columns scroll smoothly.
  - Downloading 1,000,000 rows: memory stays roughly flat, and the file has every row.
  - An endless query runs while a Claude session works; both stay responsive; Stop works.
  - Two PostgreSQL and two SQLite connections each keep their text through switching and a restart.
  - `begin`, change, quit: the question mentions the transaction.
  - Screenshots of the table, JSON view and value panel next to the AI Sessions tab. The stripe is visible but quiet.
  - The PostgreSQL checks from Task 13, step 7.2, if they weren't done there.
- [ ] **Step 4:** Go through Spec §3–§12 once, line by line, and list anything missing. Fix it, or tell the user.
- [ ] **Step 5:** Bump `Y` in the root `Cargo.toml`, `cargo check`, reinstall, mark `Done` in `INDEX.md`, commit `feat: complete the Database tab`. Tell the user to restart Trlui, and say what wasn't checked (for example macOS).

## Definition of Done
- [x] Every test named above exists and passes, with none skipped; clippy is clean.
- [ ] The hand checks are done, and anything not checked is reported.
- [x] Specs, version and index updated; app reinstalled; committed.

The hand checks of Task 8, step 3, are still open: nothing was looked at on screen, on Windows or macOS. Mark the task Done once they are.

Two tests in `ui/modals` fail on Windows both with and without this task's changes, so the app tests were run with `--skip dropdown_offers_at_most_five --skip enter_does_not_reuse_an_existing_branch`.
