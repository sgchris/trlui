# C3: Editor

> **For agentic workers:** read [INDEX.md](./INDEX.md) first; its decisions and rules apply here. Implement step by step, test first.

**Goal:** Open, edit and save files: highlighting, the usual shortcuts, suggestions, several open files, and no lost text when Claude edits the same file.

**Depends on:** C1. **Unblocks:** C4. **May run in parallel with** C2. **No shared files.**

## Files

| File | Responsibility |
| :--- | :--- |
| `trlui-code/src/edit.rs` | Pure line commands: text and selections in, edits and selections out |
| `trlui-code/src/complete.rs` | Pure: words of a text, suggestions |
| `code/document.rs` | `Document`: one open file |
| `code/documents.rs` | `Documents`: all of them, saving, reloading |
| `code/editor.rs` | Creating the `EditorState`, keys, commands, SQL colours |
| `code/completion.rs` | `CompletionProvider` over `complete.rs` |
| `code/file_tabs.rs` | The row of file tabs |
| `code/bars.rs` | Breadcrumb, change bar, status bar |
| `code/close_dialog.rs` | The question before closing unsaved files |

## Interfaces

```rust
// trlui-code::edit
pub struct Sel { pub range: Range<usize>, pub reversed: bool }         // bytes, the active one first
pub struct Edited { pub edits: Vec<(Range<usize>, String)>, pub sels: Vec<Sel> } // edits ordered, not overlapping, on the old text
pub fn toggle_comment(text: &str, sels: &[Sel], lang: &Language) -> Option<Edited>;
pub fn move_lines(text: &str, sels: &[Sel], up: bool) -> Option<Edited>;
pub fn duplicate_lines(text: &str, sels: &[Sel]) -> Edited;
pub fn delete_lines(text: &str, sels: &[Sel]) -> Edited;
pub fn next_occurrence(text: &str, sels: &[Sel]) -> Option<Vec<Sel>>;
pub enum Indent { Tabs, Spaces(usize) }
pub fn detect_indent(text: &str, lang: &Language) -> Indent;           // first 1,000 lines; else Go and Make: tabs, else 4 spaces
/// Where a caret at `offset` in `old` belongs in `new`, by common start and end.
pub fn carry_offset(old: &str, new: &str, offset: usize) -> usize;

// trlui-code::complete
pub struct WordIndex { /* word -> count, first position */ }
impl WordIndex { pub fn of(text: &str) -> Self; }
pub struct Suggestion { pub text: String, pub keyword: bool }
pub fn suggest(prefix: &str, lang: &Language, here: &WordIndex, others: &[Arc<WordIndex>]) -> Vec<Suggestion>; // at most 50

// code/document.rs
pub enum DiskState { Same, Changed, Deleted }
pub struct Document { /* path, language, editor: Entity<EditorState>, eol, bom, saved: Stamp, saved_text: Rope, disk: DiskState, saving */ }
impl Document { pub fn is_dirty(&self, cx: &App) -> bool; }

// code/documents.rs
pub enum Close { One(PathBuf), Others(PathBuf), ToTheRight(PathBuf), Saved, All }
pub enum DocumentsEvent { ActiveChanged, DirtyChanged, Saved(PathBuf), Toast(Toast) }
impl Documents {
    pub fn open(&mut self, path: PathBuf, at: Option<Position>, w: &mut Window, cx: &mut Context<Self>);
    pub fn active(&self) -> Option<&Entity<Document>>;
    pub fn get(&self, path: &Path) -> Option<&Entity<Document>>;
    pub fn save(&mut self, path: &Path, force: bool, cx: &mut Context<Self>) -> Task<bool>;
    pub fn save_all(&mut self, cx: &mut Context<Self>) -> Task<bool>;
    pub fn order(&self) -> &[PathBuf];                                              // as the tabs show them
    pub fn activate(&mut self, path: &Path, w: &mut Window, cx: &mut Context<Self>);
    pub fn step(&mut self, forward: bool, w: &mut Window, cx: &mut Context<Self>);  // wraps around
    pub fn move_tab(&mut self, from: usize, to: usize, cx: &mut Context<Self>);
    pub fn close(&mut self, which: Close, w: &mut Window, cx: &mut Context<Self>);  // asks once when any is dirty
    pub fn reopen_closed(&mut self, w: &mut Window, cx: &mut Context<Self>);
    pub fn renamed(&mut self, from: &Path, to: &Path, cx: &mut Context<Self>);      // also files inside a folder
    pub fn disk_changed(&mut self, changes: &Changes, cx: &mut Context<Self>);
    /// One undoable step in an open file. Used by replace in files.
    pub fn apply_edits(&mut self, path: &Path, edits: Vec<(Range<usize>, String)>, w: &mut Window, cx: &mut Context<Self>);
    pub fn dirty_paths(&self, cx: &App) -> Vec<PathBuf>;
}
```

## Behaviour

**Opening**
- `EditorState::new(..).language(grammar).line_number(true).soft_wrap(false).searchable(true).folding(true).indent_guides(true).auto_close(true).tab_size(..).default_value(text)`, drawn by `Editor::new(&state).appearance(false)` at 13 px mono. Each document keeps its own state, so undo, caret and scroll survive switching.
- Loading happens in the background. The tab appears at once. If another file is chosen meanwhile, the late one stays in the background and doesn't take over.
- Restore caret and scroll from `WorktreeMemory`; only the active file is loaded at start, the others on first use.
- 2–20 MB: language `text`, no suggestions, and "Large file" in the status bar. Not text or too large: a message in place of the editor.
- **SQL:** install a highlighter factory whose adapter calls `trlui_db::sql::highlight::highlight` with `Dialect::Postgres`. It may lex the whole text on each edit up to 256 KB; above that, no colours. Don't import `database/editor.rs`; copy the mapping of kinds to style names.

**Editing**
- Commands run on `state.text()`. Apply the result with `begin_undo_group`, then the edits from last to first, then `set_selections`, then `end_undo_group`. One command is one undo step.
- `toggle_comment`: line markers go at the smallest indentation of the block, and blank lines are skipped. Languages with only block comments (HTML, CSS) wrap each line. No comment syntax (JSON): nothing.
- `Mod+D` with no selection selects the word; with one, it adds the next match and wraps around once.
- Copy or cut without a selection takes the whole line.
- Bindings are at `CodeEditor > Input`, as `database/editor.rs` does it. `Mod+W` is bound at `Code`; with no open file it calls `cx.propagate()`.
- `Ctrl+.` is bound app-wide to stop a Claude turn; leave it alone.

**Suggestions**
- After two word characters, or on `Ctrl+Space` from none. Order: exact-case prefix, any-case prefix, then letters in order (`gcn` → `getClassName`); within each, keywords and words of this file before words of other files; then shorter first. The word being typed isn't suggested unless it appears elsewhere.
- Words are `[\p{L}_$][\p{L}\p{N}_$]*`, 3 to 80 characters; a leading `$` belongs to PHP variables.
- The index is rebuilt in the background 300 ms after the last edit, never per keystroke. Pasting doesn't open the list.
- `Enter` and `Tab` accept, `Escape` closes: reuse the approach of `AcceptOrNewLine` / `AcceptOrIndent` in `database/editor.rs`.

**Saving and outside changes**
- Dirty means the text differs from `saved_text`, so undoing back to the saved state clears the dot. Compare lengths first.
- Typing during a save is fine: when it finishes, `saved_text` is the text that was written, and the file stays dirty.
- A save that finds `ChangedOnDisk` writes nothing and shows the change bar: "This file changed on disk." **Reload**, **Overwrite**.
- `disk_changed` loads the file again and compares stamps, so Trlui's own save causes nothing. Same: nothing. Changed and clean: `replace_all`, then caret and scroll through `carry_offset`; undo goes back to the earlier text. Changed and dirty: the change bar with **Reload** and **Keep mine**. Deleted and clean: the tab closes. Deleted and dirty: "This file was deleted." with **Save anyway**.
- `replace_all` sends `InputEvent::Change`, so guard against marking the file dirty.
- **Save all** (`Mod+Shift+S`) saves every dirty file, including those of other worktrees. One that fails or changed on disk doesn't stop the others: it stays dirty, and one toast names the files that weren't saved. With nothing to save it does nothing.
- Closing a dirty file asks: **Save**, **Don't save**, **Cancel**, with the focus on Save. `open_confirm` has two buttons, so this is a small dialog in `close_dialog.rs`. A failed save keeps the file open.
- `unfinished_work`: "2 files have unsaved changes", with the warning "Unsaved changes will be lost." `shutdown` waits for running saves. It never saves by itself.
- **Each worktree has its own set of tabs.** Switching worktree puts the set away and shows the other one, without asking. Unsaved files stay in memory with their undo, count when quitting, and give their worktree a dot in the selector. Clean ones are let go and loaded again on return.
- The same relative file in two worktrees is two documents. Never mix them: the breadcrumb is relative to the root, and identity is the full path.
- **The worktree is gone** with unsaved files in it: their tabs stay, with "The worktree of this file was deleted." and **Copy all text** and **Close**. Saving isn't offered, so a deleted worktree's folder is never created again. If only its project was removed from Trlui and the files still exist, saving works as usual.

**Look**
- **File tabs:** 36 px, name only, plus the parent folder's name when two are equal. Active: `SURFACE`, medium weight, 2 px `ACCENT` line below. Others: `CHROME`, muted. The close button shows on hover and on the active tab; a dirty file shows an accent dot there until hovered. Middle click closes. See the next section for when they don't fit.
- **Status bar:** language, "Ln 3, Col 9" (and "3 cursors" or "42 selected"), indentation, line endings.
- Highlight colours are the component's light theme, as in the Database editor.

## Many tabs

Built on the component's `TabBar`.

- **Width:** as wide as the name needs, at most 200 px, then cut with "…". Tabs never shrink below their name to make room; the row scrolls instead. The dot and the close button share one fixed place, so nothing moves on hover or when a file becomes dirty.
- **Scrolling:** the mouse wheel scrolls the row sideways. No scroll bar.
- **The active tab is always brought into view** when it changes, by any route: a click, `Ctrl+Tab`, the tree, quick open, a search result, closing its neighbour, or start-up. `TabBar` does this only for clicks, so scroll with the tracked `ScrollHandle`. Do it once per change: scrolling away by hand afterwards must stick. A window resize brings it back into view too.
- **Overflow menu:** when the tabs don't fit, a button at the right end lists all open files in tab order, with the full name, the folder in muted text, a dot for unsaved ones and the active one marked. It stays in place while the row scrolls. Show it when `scroll_handle.max_offset().x > 0`.
- **One file, one tab.** Opening a file that is open goes to its tab, whatever the route and however the path is written (`\` and `/`, upper and lower case on Windows and macOS, a symlink). Compare resolved paths.
- **Where tabs go:** a new tab opens right after the active one. Dragging reorders. The order is remembered per worktree.
- **Closing the active tab** activates its right neighbour, or the left one at the end. Closing another tab changes neither the active file nor its scroll position. After closing with the mouse, the widths stay as they are, so the next close button is under the pointer.
- **Menu per tab:** Close, Close others, Close to the right, Close saved, Close all; then Copy path, Copy relative path, Show in the tree.
- **Closing several with unsaved files asks once:** "Save changes to 3 files?", naming up to five and then "and 4 more", with **Save all**, **Don't save** and **Cancel**. Cancel closes nothing. If a save fails, that file stays open and the others close.
- **Open again:** the last 20 closed files of a worktree, with caret and scroll. Text discarded with Don't save doesn't come back. Off macOS `Ctrl+Shift+T` is also the app-wide New Terminal; bind it at `Code`, where it wins, and test that AI Sessions still gets it.
- **Equal names** show the shortest part of the path that tells them apart: `core/mod.rs` and `app/mod.rs`. Worked out again when tabs open, close or are renamed.
- **Cost:** restored tabs are only names until first shown, so starting with 50 costs the same as with one. A hidden tab does no highlighting or word indexing. Tabs are never closed automatically.

## Steps

- [x] **1. `edit.rs`.** Table tests for each function with carets drawn in the text (`|`), including: several cursors, two on one line, the first and last line, a last line without a line break, tabs, `é` and emoji, an empty file. Property: applying `edits` gives valid text and every selection lies on a character boundary.
- [x] **2. `complete.rs`.** Tests for the order above, PHP `$name`, Scala keywords, non-ASCII words, the 50 limit; 1 MB indexed in under 50 ms in release.
- [x] **3. Documents.** GPUI tests with temporary files: open, edit, save; dirty clears on undo; `late_load_does_not_take_over`; typing during a save; **`save_never_overwrites_an_outside_change`**; a clean file reloads and keeps the caret on its line; a dirty one shows the bar; own saves cause no reload; rename of a parent folder moves the document; CRLF file with one edited line differs in that line only.
- [x] **4. Editor and keys.** GPUI tests press the real keys: `Mod+/`, `Alt+Down`, `Mod+D` twice then typing, `Mod+S`, `Mod+Shift+S` with two dirty files and one clean, `Mod+W` with and without a file, line copy. One test each that a command is a single undo step.
- [x] **5. Suggestions.** GPUI tests as in `database/completion.rs`: `Enter` accepts when the list is open and makes a new line when it isn't.
- [x] **6. Tabs, bars, dialog.** Tests, with 50 files open in a narrow window where it matters:
  - `active_tab_is_brought_into_view` for `Ctrl+Tab`, `Documents::open` and closing a neighbour; scrolling away by hand isn't undone by a redraw.
  - The overflow menu appears only when needed and lists all 50.
  - The same file by two spellings gives one tab.
  - Which tab is active after closing the first, a middle, the last and a background tab.
  - `move_tab` in both directions; the order comes back after a restart.
  - Each `Close` variant; closing several with two dirty files asks once; Cancel closes nothing; one failed save keeps only that file.
  - Open again restores the caret.
  - Shortest different names for `a/x/mod.rs`, `b/x/mod.rs` and `mod.rs`.
  - 50 restored tabs load one file.
  - Two worktrees with the same file: edits, tabs and undo stay apart; switching there and back keeps an unsaved edit; `unfinished_work` counts it while hidden; a deleted worktree offers no save and creates no folder.
  - `Enter` in the close dialog saves, `Escape` cancels. The quit question lists unsaved files.
- [x] **7. Wire** `TreeEvent` to `Documents` in `view.rs`, and remember open files, caret and scroll.
- [x] **8. Try it:** one real file each of Python, Go, Java, Scala, PHP, TypeScript, Rust, HTML and SQL. Check colours, comments, indentation after `:` and `{`, and auto-close. In Rust and Scala, `'` starts lifetimes and symbols: turn off its auto-close there with `set_language_config`. Then let Claude edit an open file, clean and dirty. Screenshots.
- [x] **9. Commit**, set C3 to Done in [INDEX.md](./INDEX.md).

## Verification
At the same time: `cargo test -p trlui-code`, `cargo test -p trlui-app code::`. Then `cargo clippy --workspace --all-targets`.

## Review focus
1. Every way text could be lost: closing, quitting, switching or deleting a worktree, reload, failed save, rename or delete in the tree.
2. `set_language_config` is app-wide: the SQL editor of the Database tab must behave as before.
3. No `text.to_string()` on the main thread per keystroke for large files.

## Definition of Done
- [x] Tests above exist and pass; clippy is clean.
- [x] Every C3 key in the index works.
- [x] With 50 files open, any of them is reached in two actions and the active tab is never out of sight after switching.
- [x] Editing and saving this repository's own CRLF files shows only the intended lines in `git diff`.
- [x] No shared file changed.
