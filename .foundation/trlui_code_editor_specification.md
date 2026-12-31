# Trlui: the Code Tab

The third window tab: a file tree on the left, an editor on the right, quick open, and find and replace in files. Fast, and quiet enough to look like it was always there.

This file specifies the tab. Where it and the main specification differ about the Code tab, this file wins. The plan it was built from, with its tasks, is in [`.tasks/code_editor/`](../.tasks/code_editor/INDEX.md).

`Mod` is `Cmd` on macOS and `Ctrl` elsewhere.

## 1. Layout

```text
┌ Trlui  [AI Sessions] [Database] [Code] ──────────────────── ─ □ × ┐
├───────────────────────────────────────────────────────────────────┤
│ [⎇ trlui / gregory-chris/code_editor ▾]                           │
├──────────────────────┬────────────────────────────────────────────┤
│ [Files|Search]  + 🗀 ⊟│ main.rs   ● lib.rs   Cargo.toml          ⌄ │
│ ▾ crates             │ crates › trlui-app › src › lib.rs          │
│   ▾ trlui-app        ├────────────────────────────────────────────┤
│     ▸ src            │  1  //! Headless core for Trlui.           │
│       Cargo.toml     │  2                                         │
│   ▸ trlui-core       │  3  pub mod claude;                        │
│ ▸ scripts            │  4  pub mod config;                        │
│   Cargo.toml         ├────────────────────────────────────────────┤
│   README.md          │ Rust   Ln 3, Col 9   Spaces: 4   LF        │
└──────────────────────┴────────────────────────────────────────────┘
```
(Icons are Lucide icons; the sketch only shows where they go.)

- **Top bar:** full width, 44 px, the same as the Database tab's, with the worktree selector at the left. At the right the **theme** picker ([section 4](#4-editor)), then three icon buttons: **Wrap long lines** (a toggle; on, it has `SELECTION_BG` and an `ACCENT` icon), **Smaller text** and **Larger text**.
- **Sidebar:** `CHROME`, min 200, default 280, max 520 px. A 36 px row with Files / Search and the New file, New folder and Collapse all buttons.
- **Main:** `SURFACE`. A 36 px row of open files, a 28 px breadcrumb, the editor, and `status_bar_shell()`.
- Tree rows are 28 px, indented 12 px per level.

## 2. Decisions

1. **Which worktree.** The tab works on one worktree at a time, chosen in the top bar. The list holds exactly the worktrees AI Sessions shows, grouped by project. There is no way to open any other folder; a project is added in AI Sessions. The first time, it opens the worktree selected in AI Sessions; afterwards, the last one used here. The two tabs then choose independently: switching in one never moves the other.
2. **Several files can be open**, shown as a row of file tabs. Each keeps its own text, caret, scroll and undo. The row must stay easy to use with 50 files open; the rules are in [section 5](#5-file-tabs).
3. **Saving is explicit:** `Ctrl+S` / `Cmd+S`, and `Ctrl+Shift+S` / `Cmd+Shift+S` for all files. No autosave. A dot marks unsaved files. Closing one, or quitting, asks first.
4. **Files change under the editor**, because Claude edits the same worktree. An unedited file reloads by itself and keeps the caret. An edited one shows a bar with **Reload** and **Keep mine**. A save never overwrites a change the user hasn't been told about.
5. **Delete moves to the recycle bin**, after a confirmation. If the bin isn't available, nothing is deleted and the error says so.
6. **Suggestions are simple:** the language's keywords and words from open files of that language. No language servers.
7. **Tree shows everything** except `.git`. Quick open and search skip what `.gitignore` skips.
8. **Text is UTF-8.** Other files show "This file can't be shown as text" with **Open in default app**. A BOM and the line endings are kept exactly.
9. **Limits:** up to 2 MB everything works; from 2 to 20 MB there is no highlighting and no suggestions; above 20 MB the file isn't opened.

## 3. File tree

- **List:** a `uniform_list` over `Tree::rows()`, 28 px rows. Don't use the component's `Tree`: it needs all items up front and its rows can't hold an input. Chevron and folder icon for folders, a file icon by kind for files (`FileCode`, `FileText`, `FileImage`, `FileBraces`, else `File`). Icons are `TEXT_MUTED`; no coloured icon set.
- **Folders load when opened.** Never walk the whole tree. Compact nothing, sort nothing on the main thread.
- **Mouse:** a click selects and opens a file, or folds a folder. The open file is always revealed: its folders unfold, its row is selected (`SELECTION_BG`) and scrolled into view. That happens whenever another file becomes the open one, by any route (a tab, `Ctrl+Tab`, the tree, quick open, a search result, closing or reopening, a rename or delete, start-up, a worktree switch), and when the open file is opened again. The sidebar doesn't leave Search for it, and Collapse all stays collapsed until then.
- **Keys:** arrows move; `Right` opens a folder or steps in; `Left` folds or goes to the parent; `Enter` opens and moves the focus to the editor; `F2` renames; `Delete` (macOS `Cmd+Backspace`) deletes; typing letters jumps to a name.
- **Context menu**, also from `Shift+F10`: New file, New folder, Rename, Delete, Copy path, Copy relative path, Reveal in file manager (`cx.reveal_path`). On empty space: the first two, in the root.
- **New:** a row with an input appears where the item will be, in the selected folder or beside the selected file. `Enter` creates it and opens a file. `Escape`, or leaving it empty, cancels.
- **Rename:** the same input, with the name selected up to its last dot. Changing only upper and lower case must work on Windows and macOS.
- **Bad names** show a short reason under the input and keep it open: empty, `.` or `..`, a name that exists, and on Windows `<>:"|?*`, a trailing dot or space, and `CON`, `NUL` and the like. `/` is allowed only for new items, and creates the folders.
- **Delete** uses `open_confirm` with `destructive` and `focus_cancel`: "Move “src” to the recycle bin?" ("Trash" on macOS), and for a folder "It holds 42 files." Count in the background, stopping at 1,000 ("more than 1,000 files"). Unsaved files inside are named in the dialog.
- **Protected:** the root itself and any path with a `.git` component.
- **Symlinks:** a linked folder can be opened in the tree but is deleted and renamed as a link; what it points to is never touched. Use `trlui_core::paths::is_strict_descendant`, which doesn't follow the last component.
- **Watching:** recursive on Windows and macOS; on Linux only the open folders, because a recursive watch of `node_modules` runs out of watches. Debounce 150 ms and join events per folder. On an overflow or watcher error set `everything` and reload the loaded folders. Only loaded folders are read again.
- **Switching worktree** drops the old watcher and tree and starts new ones. Listings still on their way for the old one are ignored.
- **The worktree disappears:** drop the watcher at once when `CodeState::root()` becomes `None`, or when the root itself is gone. The empty area then says why.

## 4. Editor

**Opening**
- `EditorState::new(..).language(grammar).line_number(true).soft_wrap(false).searchable(true).folding(true).indent_guides(true).auto_close(true).tab_size(..).default_value(text)`, drawn by `Editor::new(&state).appearance(false)` in mono. Each document keeps its own state, so undo, caret and scroll survive switching.
- **Wrapping and text size** are one setting for all files, remembered in `code.json` (`wrap`, `font_size`). Wrapping is off and the size 13 px at first; the size changes by 1 px between 12 and 24. Either change keeps each open file's first visible line at the top.
- Loading happens in the background. The tab appears at once. If another file is chosen meanwhile, the late one stays in the background and doesn't take over.
- Restore caret and scroll from `WorktreeMemory`; only the active file is loaded at start, the others on first use.
- 2–20 MB: language `text`, no suggestions, and "Large file" in the status bar. Not text or too large: a message in place of the editor.
- **SQL:** install a highlighter factory whose adapter calls `trlui_db::sql::highlight::highlight` with `Dialect::Postgres`. It may lex the whole text on each edit up to 256 KB; above that, no colours.

**Editing**
- Commands run on `state.text()`. Apply the result with `begin_undo_group`, then the edits from last to first, then `set_selections`, then `end_undo_group`. One command is one undo step.
- `toggle_comment`: line markers go at the smallest indentation of the block, and blank lines are skipped. Languages with only block comments (HTML, CSS) wrap each line. No comment syntax (JSON): nothing.
- `Mod+D` with no selection selects the word; with one, it adds the next match and wraps around once.
- Copy or cut without a selection takes the whole line.
- The line commands are bound to the text alone, so in the find box those keys do what they do in any input. `Mod+W` is bound at `Code`; with no open file it calls `cx.propagate()`.
- `Ctrl+.` is bound app-wide to stop a Claude turn; leave it alone.

**Suggestions**
- After two word characters, or on `Ctrl+Space` from none. Order: exact-case prefix, any-case prefix, then letters in order (`gcn` → `getClassName`); within each, keywords and words of this file before words of other files; then shorter first. The word being typed isn't suggested unless it appears elsewhere.
- Words are `[\p{L}_$][\p{L}\p{N}_$]*`, 3 to 80 characters; a leading `$` belongs to PHP variables.
- The index is rebuilt in the background 300 ms after the last edit, never per keystroke. Pasting doesn't open the list.
- `Enter` and `Tab` accept, `Escape` closes.

**Saving and outside changes**
- Dirty means the text differs from `saved_text`, so undoing back to the saved state clears the dot. Compare lengths first.
- Typing during a save is fine: when it finishes, `saved_text` is the text that was written, and the file stays dirty.
- A save that finds `ChangedOnDisk` writes nothing and shows the change bar: "This file changed on disk." **Reload**, **Overwrite**. **Overwrite** and **Save anyway** replace only what the user was told about: a file that changed again, or was made again, shows the bar once more.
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
- **The other places of a selected word** are filled with `ACCENT_SOFT` at 35 %, while exactly one whole word is selected: same letter case, whole words only, at most 1,000. Not in large files.
- **Right edge:** the editor, its scrollbar included, keeps 12 px from the right edge of the pane.
- **Status bar:** language, "Ln 3, Col 9" (and "3 cursors" or "42 selected"), indentation, line endings.
- **Colour themes**, all light: **Trlui** (the default, the component's light theme, as in the Database editor), **GitHub Light**, **One Light**, **Solarized Light**, **Catppuccin Latte** and **Gruvbox Light**. The picker is a ghost button showing the theme's name, with a menu that checks the current one. One choice for all files and worktrees, remembered in `code.json` (`theme`); an unknown name shows Trlui.
- A theme colours the editor only: background, text, syntax, line numbers, active line, selection, caret and indent guides. The tree, tabs, bars, the Database editor and the chat stay as they are.
- Each theme but Trlui is a JSON file in `crates/trlui-app/assets/themes/`. The editor component reads the app-wide theme on every draw, so `code/editor.rs` sets this editor's style after it (`EditorState::set_editor_style`).

## 5. File tabs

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

## 6. Quick open

- `Mod+P` shows a box over the top of the editor area: 600 px wide, 12 px from the top, `SURFACE`, 1 px `BORDER`, radius 12, one input and up to 12 rows of 32 px. The input has the focus. `Escape`, a click outside, or `Mod+P` again closes it and gives the focus back.
- **Row:** file icon, name in `TEXT` with matched letters in semibold, folder in `TEXT_MUTED` cut on the left. No path is ever shown twice.
- **Empty input:** the last 20 files opened, latest first, without the current one, so `Mod+P`, `Enter` goes back to the previous file.
- **Recent first:** with a pattern, the matching ones among those 20 come first, latest first, then the other files by rank. Each file once, 20 rows in all, 12 in sight. A recent file that is gone isn't listed.
- **Ranking:** `nucleo-matcher` with `Config::DEFAULT.match_paths()`, `CaseMatching::Smart`. Then a bonus when the whole pattern matches inside the file name, a larger one when the name starts with it, and a small one for recent files. Ties: shorter path. `sesscr` must find `sessions_screen.rs` first in this repository, and `main` must put `main.rs` files above `domain.rs`.
- **Line:** `main.rs:120` opens at the line; `:120` goes there in the current file. `Ctrl+G` opens the box with `:`.
- After a rebuild of the index the next one waits at least 2 s, so a storm of changes rebuilds once more, not once each.
- **Speed:** the index is built in the background when a worktree is chosen, and kept while it is. Quick open, recent files and search only ever cover that worktree. Search results are cleared on a switch. File changes from the watcher add and remove entries; `everything`, or a changed `.gitignore`, rebuilds it. While it is being built, results come from what is there, with "Indexing…" at the bottom. Each keystroke cancels the ranking before it, and ranking runs in the background, split over threads above 20,000 files. Old results stay on screen until new ones arrive, so nothing flickers. Compute `matched` only for the rows returned.
- **Enter pressed before results arrive** waits for the ranking of the current text; it never opens a hit of the text before.

## 7. Find in files

```text
│ [Files|Search]              │
│ ▸ [ config           Aa W .*]│   ▸ shows the replace row
│   [ settings            ⇄  ]│
│   [ include: *.rs         ]⋯│   ⋯ shows include and exclude
│ 42 matches in 7 files        │
│ ▾ main.rs   crates/…/src   5 │
│     let config = load()      │
│     config.save()            │
```
- `Mod+Shift+F` shows Search with the focus in the input, filled with the editor's selection when it is on one line. `Files` brings the tree back.
- It searches while typing, 150 ms after the last key and from two characters; `Enter` searches at once. A new search cancels the one before.
- Results stream in per file, in path order within what has arrived, and rows never move under the pointer: new files are added below. They are a `uniform_list`, 28 px, grouped by file and foldable. A file row shows the whole name; its folder takes what is left and is cut first, at its start. Matches have `WARNING_BG`. Clicking opens the file with the match selected, unfolded if need be and in the middle of the editor (the start of a file stays at the top). The match has a `WARNING_BG` fill and a `WARNING_TEXT` frame, unlike the other places of a selected word, until the selection moves off it, the text is edited, another result is opened or the search is cleared. `Up`, `Down`, `Enter`, and `F4` / `Shift+F4` for next and previous match from anywhere in the tab.
- Files are read once, skipped above 5 MB or when not text, and searched with `regex` in parallel by the `ignore` walker. Line numbers are counted only for files that match. Matching works on lines, so `\n` in a pattern isn't supported and says so.
- Open files are searched as they are in the editor, saved or not.
- More than 10,000 matches: "Showing the first 10,000 matches", and Replace all is disabled with the tooltip "Narrow the search first".
- `F4` after its match was edited away goes on from that place, not from the first match.
- Results are kept when the sidebar shows Files. When a listed file changes, its matches are searched again.

## 8. Replace in files

- With the replace row open, each line shows the old text struck through and the new one after it. Each line, file and the whole list has a replace button.
- **Replace all** asks: "Replace 42 matches in 7 files?", button "Replace". The dialog names the replacement text.
- **Open files** are changed in the editor through `Documents::apply_edits`: undoable there, and left unsaved so the user can look first. **Other files** are written with `file::save` and the stamp from the search, so a file that changed since is skipped and listed: "2 files changed since the search and were left alone."
- Line endings, BOM and everything outside the matches stay byte for byte.
- After it: "Replaced 42 matches in 7 files" with **Undo**, until the next search or replace. Undo writes the old bytes back only where the file still is what the replacement wrote. Files over 50 MB in total are not kept; the confirmation then says "This can't be undone."
- While it is written the panel says "Replacing…", and quitting asks first. If the worktree was switched meanwhile, a message says what was replaced there.
- An empty replacement deletes the matches and is allowed; the dialog says "Delete 42 matches in 7 files?".

## 9. Keys

All apply only inside the Code tab.

| Key | Action |
| :--- | :--- |
| `Mod+S`, `Mod+Shift+S` | Save, save all |
| `Mod+W` | Close the file; with none open it does what it does today |
| `Ctrl+Tab`, `Ctrl+Shift+Tab` | Next, previous file tab, in the order shown |
| `Mod+Shift+T` | Open the last closed file again |
| `Mod+/` | Comment or uncomment lines |
| `Alt+Up/Down` | Move lines |
| `Mod+Shift+D`, `Mod+Shift+K` | Duplicate, delete lines |
| `Mod+D` | Select the word, then add its next occurrence |
| `Mod+C`, `Mod+X` with no selection | Copy, cut the line |
| `Ctrl+Space`, `Tab`, `Enter` | Show suggestions; accept |
| `Mod+F`, `Mod+H` (macOS `Cmd+Alt+F`) | Find, replace in the file |
| `F3`, `Shift+F3` | Next, previous match |
| `Mod+G`, `Mod+Shift+G` with find open | Next, previous match. With find closed macOS selects the match; elsewhere `Ctrl+G` is Go to line |
| `Escape` with find open | Close it; the caret goes to the match shown, and the view stays |
| `Mod+P` | Quick open |
| `Ctrl+G` (elsewhere than macOS only with find closed) | Go to line (quick open with `:`) |
| `Mod+Shift+F` | Find in files |
| `F2`, `Delete`, `Enter`, arrows | In the tree: rename, delete, open, move |

Built into the component already: undo and redo, word and line movement, page keys, multiple cursors (`Shift+Alt+Up/Down`, `Mod+Alt+Up/Down`), indent with `Tab`, `Mod+[` and `Mod+]`, auto-closing brackets, folding.

Everything is reached by keyboard. A button that only shows on hover or selection is a `Tab` stop only while it shows, and `Enter` on a focused button presses it.

## 10. Languages

`gpui-component` has the grammars as features. **Highlighted:** Bash, C, C++, C#, CMake, CSS/SCSS, Diff, Elixir, Go, HTML, Java, JavaScript/JSX, JSON, Kotlin, Lua, Make, Markdown, PHP, Protobuf, Python, Ruby, Rust, **Scala**, SQL, Swift, TOML, TypeScript, TSX, YAML, Zig. Anything else opens as plain text.

**SQL is the exception.** `tree-sitter-sql` needs `cc ~1.2.1`, but the lockfile has 1.15.0, so enabling it fails to resolve. Don't downgrade `cc`. SQL uses `trlui_db::sql::highlight` through a small adapter instead.

The grammar features apply to the whole app.

## 11. Architecture

```text
crates/trlui-code/        headless; same bans as trlui-core (no gpui, no tokio)
  language.rs (+ words)  file.rs  store.rs
  tree.rs  fs_ops.rs  watch.rs
  edit.rs  complete.rs
  index.rs  search.rs

crates/trlui-app/src/code/
  mod.rs  screen.rs  state.rs  view.rs  worktrees.rs  top_bar.rs
  tree_view.rs (+ naming, render)  name_input.rs
  documents.rs (+ loading, disk, saving, closing)  document.rs
  editor.rs  themes.rs  completion.rs  file_tabs.rs  bars.rs  close_dialog.rs
  quick_open.rs  indexer.rs  search_view.rs (+ render, replace)
```
- `CodeState` (one entity) owns the chosen worktree, what is remembered per worktree, and is the only writer of `~/.trlui/code.json`.
- `Documents` (one entity) owns the open files. Everything that reads or changes an open file goes through it.
- `TreeView`, `QuickOpen` and `SearchView` are views. They talk to `CodeState` and `Documents`, never to each other.
- **The main thread never touches the disk.** Listing, reading, writing, walking, matching and searching run in `cx.background_spawn`. Each result carries the generation it was asked for, and a late one is dropped.
- `code/` never names `AppState`, `crate::state`, `crate::database`, or `crate::ui::` beyond `icon`, `icon_button`, `status_bar_shell` and `status_item`.

## 12. What would make it a failure

- Losing or overwriting the user's text, or Claude's.
- Rewriting a whole file's line endings on save.
- Deleting anything outside the chosen worktree.
- A tab that freezes the window: on opening a big repository, on a keystroke, on a search.
- Blocking the deletion of a worktree because the Code tab is watching it.

## 13. Speed targets

Measured on a release build and a repository of at least 50,000 files (generated if none is at hand).

| Action | Target |
| :--- | :--- |
| Worktree shown after choosing it | 100 ms to the first rows |
| Quick open: open the box | next frame |
| Quick open: result of a keystroke, 100,000 paths | 50 ms |
| Open a 200 KB file | 100 ms |
| Typing in a 1 MB file | no frame over 16 ms from Trlui's own code |
| First search results | 200 ms |

## 14. Not in this version

Folders that aren't worktrees in AI Sessions, language servers, go to definition, diagnostics, formatting, Git status or diff in the tree, split editors, dragging files in the tree, minimap, settings, dark themes, regex in find within one file (the component has none), backup of unsaved text after a crash.

## 15. Known limits

- A replacement in files that quitting cuts short leaves some files unchanged, without Undo; the quit question says so.
- On Linux only the open folders are watched: a file opened by quick open from a folded folder reloads when its tab is chosen, and quick open rebuilds its list when opened.
- A folder deleted and made again before AI Sessions notices stays empty until the worktree is switched.
- A rename could replace a file that appears in the instant between the check and the rename.
- Deleting a folder takes any nested repository or worktree in it to the bin too.
- On macOS the bin is reached through Finder.
- CRLF text pasted on macOS can put search selections below it off until the file is reopened.
