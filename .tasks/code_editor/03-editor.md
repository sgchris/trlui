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
| `code/file_tabs.rs` | File tabs, breadcrumb, change bar, status bar |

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
pub enum DocumentsEvent { ActiveChanged, DirtyChanged, Saved(PathBuf), Toast(Toast) }
impl Documents {
    pub fn open(&mut self, path: PathBuf, at: Option<Position>, w: &mut Window, cx: &mut Context<Self>);
    pub fn active(&self) -> Option<&Entity<Document>>;
    pub fn get(&self, path: &Path) -> Option<&Entity<Document>>;
    pub fn save(&mut self, path: &Path, force: bool, cx: &mut Context<Self>) -> Task<bool>;
    pub fn save_all(&mut self, cx: &mut Context<Self>) -> Task<bool>;
    pub fn close(&mut self, path: &Path, w: &mut Window, cx: &mut Context<Self>);   // asks when dirty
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
- Restore caret and scroll from `FolderMemory`; only the active file is loaded at start, the others on first use.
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
- Closing a dirty file asks: **Save**, **Don't save**, **Cancel**, with the focus on Save. `open_confirm` has two buttons, so this is a small dialog in `documents.rs`. A failed save keeps the file open.
- `unfinished_work`: "2 files have unsaved changes", with the warning "Unsaved changes will be lost." `shutdown` waits for running saves. It never saves by itself.
- Switching folder keeps dirty files open in the background and brings them back with their folder. They still count when quitting.

**Look**
- **File tabs:** 36 px, name only, plus the parent folder's name when two are equal. Active: `SURFACE`, medium weight, 2 px `ACCENT` line below. Others: `CHROME`, muted. The close button shows on hover and on the active tab; a dirty file shows an accent dot there until hovered. Middle click closes. The row scrolls sideways, and the active tab is always in view.
- **Status bar:** language, "Ln 3, Col 9" (and "3 cursors" or "42 selected"), indentation, line endings.
- Highlight colours are the component's light theme, as in the Database editor.

## Steps

- [ ] **1. `edit.rs`.** Table tests for each function with carets drawn in the text (`|`), including: several cursors, two on one line, the first and last line, a last line without a line break, tabs, `é` and emoji, an empty file. Property: applying `edits` gives valid text and every selection lies on a character boundary.
- [ ] **2. `complete.rs`.** Tests for the order above, PHP `$name`, Scala keywords, non-ASCII words, the 50 limit; 1 MB indexed in under 50 ms in release.
- [ ] **3. Documents.** GPUI tests with temporary files: open, edit, save; dirty clears on undo; `late_load_does_not_take_over`; typing during a save; **`save_never_overwrites_an_outside_change`**; a clean file reloads and keeps the caret on its line; a dirty one shows the bar; own saves cause no reload; rename of a parent folder moves the document; CRLF file with one edited line differs in that line only.
- [ ] **4. Editor and keys.** GPUI tests press the real keys: `Mod+/`, `Alt+Down`, `Mod+D` twice then typing, `Mod+S`, `Mod+W` with and without a file, line copy. One test each that a command is a single undo step.
- [ ] **5. Suggestions.** GPUI tests as in `database/completion.rs`: `Enter` accepts when the list is open and makes a new line when it isn't.
- [ ] **6. Tabs, bars, dialog.** `Enter` in the close dialog saves, `Escape` cancels. The quit question lists unsaved files.
- [ ] **7. Wire** `TreeEvent` to `Documents` in `view.rs`, and remember open files, caret and scroll.
- [ ] **8. Try it:** one real file each of Python, Go, Java, Scala, PHP, TypeScript, Rust, HTML and SQL. Check colours, comments, indentation after `:` and `{`, and auto-close. In Rust and Scala, `'` starts lifetimes and symbols: turn off its auto-close there with `set_language_config`. Then let Claude edit an open file, clean and dirty. Screenshots.
- [ ] **9. Commit**, set C3 to Done in [INDEX.md](./INDEX.md).

## Verification
At the same time: `cargo test -p trlui-code`, `cargo test -p trlui-app code::`. Then `cargo clippy --workspace --all-targets`.

## Review focus
1. Every way text could be lost: closing, quitting, switching folder, reload, failed save, rename or delete in the tree.
2. `set_language_config` is app-wide: the SQL editor of the Database tab must behave as before.
3. No `text.to_string()` on the main thread per keystroke for large files.

## Definition of Done
- [ ] Tests above exist and pass; clippy is clean.
- [ ] Every C3 key in the index works.
- [ ] Editing and saving this repository's own CRLF files shows only the intended lines in `git diff`.
- [ ] No shared file changed.
