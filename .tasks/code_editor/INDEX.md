# Code Tab: Plan and Tasks

A third window tab, **Code**: a file tree on the left, an editor on the right, quick open, and find and replace in files. Fast, and quiet enough to look like it was always there.

The tab is built. What it does is specified in [`.foundation/trlui_code_editor_specification.md`](../../.foundation/trlui_code_editor_specification.md), which wins over this plan.

This file holds the decisions every task shares. Each task file is a complete plan of its own. Where a task and this file disagree, this file wins.

## Tasks

| Done | ID | Task | Depends on | Status |
| :---: | :--- | :--- | :--- | :--- |
| [x] | **C1** | [Foundation: crate, empty Code tab, worktree selector, all shared-file edits](./01-foundation.md) | — | Done |
| [x] | **C2** | [File tree sidebar](./02-file-tree.md) | C1 | Done |
| [x] | **C3** | [Editor](./03-editor.md) | C1 | Done |
| [x] | **C4** | [Quick open, find and replace in files](./04-quick-open-and-search.md) | C2, C3 | Done |
| [x] | **C5** | [Review, performance, polish and release](./05-review-and-finish.md) | C4 | Done |

**Why five.** Each task ends with something usable and testable, and each has one kind of difficulty: plumbing, file operations, editing, searching, judging the whole. Fewer would mix file deletion with editor work in one review. More would cut the editor into pieces that can't be tried by hand. C2 and C3 own different files and can run in parallel after C1, but one after the other is simpler and is the default.

Statuses live here, not in `.tasks/INDEX.md`, which the other feature also edits.

## Working next to the other feature

The other tab is developed in another worktree. The rule: **C1 makes every edit to a shared file; C2–C4 make none.**

| Shared file | Edit | Task | If both branches changed it |
| :--- | :--- | :---: | :--- |
| `crates/trlui-app/src/main.rs` | `mod code;`, one line in the screen list, `impl code::WorktreeSource for Entity<AppState>` | C1 | Keep both lines in the screen list; every screen but the last takes `paths.clone()` |
| root `Cargo.toml` | `members = ["crates/*"]` | C1 | Keep the glob; it covers any new crate |
| `crates/trlui-app/Cargo.toml` | `trlui-code`, grammar features | C1 | Keep both |
| `Cargo.lock` | generated | C1 | Take master's, then `cargo check` |
| Main spec, `CLAUDE.md`, `.claude/rules/*`, `.tasks/INDEX.md` | a few lines each | C1 | Keep both |
| root `Cargo.toml` version | bump | C5 | Bump again from the merged value |

Merging was simulated with `git merge-file` on `main.rs`, with a second made-up tab on the other side. The result was one conflict, in the screen list.

**Recommended: merge C1 into master as soon as it is done, and merge master into the other branch.** C1 is small and leaves the app working. After that the two branches share no edited line except the version. An unfinished Code tab must not surprise anyone, so C1 shows the working worktree selector over a plain empty area, and nothing that looks broken. Merging is the owner's step; agents don't merge or push (`stay-on-branch.md`).

To keep it that way:
- Everything else is in new files: `crates/trlui-code/` and `crates/trlui-app/src/code/`.
- Key bindings are installed by `CodeScreen::new`, not in `main.rs`.
- Storage paths are built from `TrluiPaths::base()`; `paths.rs` is not edited.
- New dependencies are declared in `crates/trlui-code/Cargo.toml`, not in `[workspace.dependencies]`.
- The independence test for this tab is in `code/mod.rs`; the one in `main.rs` stays as it is.
- No new theme token is planned. If one turns out to be needed, stop and put it in its own commit.
- Need a change in `shell/`, `ui/mod.rs` or `theme.rs`? First look for a way inside `code/`. If there is none, make it one small commit on its own.

## What it looks like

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

- **Top bar:** full width, 44 px, the same as the Database tab's, with the worktree selector at the left.
- **Sidebar:** `CHROME`, min 200, default 280, max 520 px. A 36 px row with Files / Search and the New file, New folder and Collapse all buttons.
- **Main:** `SURFACE`. A 36 px row of open files, a 28 px breadcrumb, the editor, and `status_bar_shell()`.
- Tree rows are 28 px, indented 12 px per level.

## Decisions

Items marked **[Default]** are choices made for the owner while planning. Change them here before the task that uses them starts. Items marked **[Decided]** were confirmed by the owner on 2026-12-27.

1. **Which worktree.** The tab works on one worktree at a time, chosen in the top bar. The list holds exactly the worktrees AI Sessions shows, grouped by project. There is no way to open any other folder; a project is added in AI Sessions. **[Decided]** The first time, it opens the worktree selected in AI Sessions; afterwards, the last one used here. The two tabs then choose independently: switching in one never moves the other. **[Default]**
2. **Several files can be open**, shown as a row of file tabs. Each keeps its own text, caret, scroll and undo. The row must stay easy to use with 50 files open; the rules are in [C3](./03-editor.md#many-tabs). **[Decided]**
3. **Saving is explicit:** `Ctrl+S` / `Cmd+S`, and `Ctrl+Shift+S` / `Cmd+Shift+S` for all files. No autosave. A dot marks unsaved files. Closing one, or quitting, asks first. **[Decided]**
4. **Files change under the editor**, because Claude edits the same worktree. An unedited file reloads by itself and keeps the caret. An edited one shows a bar with **Reload** and **Keep mine**. A save never overwrites a change the user hasn't been told about.
5. **Delete moves to the recycle bin**, after a confirmation. If the bin isn't available, nothing is deleted and the error says so. The two project rules that forbid an editor and deleting folders are changed in C1, step 8. **[Decided]**
6. **Suggestions are simple:** the language's keywords and words from open files of that language. No language servers.
7. **Tree shows everything** except `.git`. Quick open and search skip what `.gitignore` skips.
8. **Text is UTF-8.** Other files show "This file can't be shown as text" with **Open in default app**. A BOM and the line endings are kept exactly.
9. **Limits:** up to 2 MB everything works; from 2 to 20 MB there is no highlighting and no suggestions; above 20 MB the file isn't opened.

### Not in this version
Folders that aren't worktrees in AI Sessions, language servers, go to definition, diagnostics, formatting, Git status or diff in the tree, split editors, dragging files in the tree, minimap, settings, themes, regex in find within one file (the component has none), backup of unsaved text after a crash.

### What would make it a failure
- Losing or overwriting the user's text, or Claude's.
- Rewriting a whole file's line endings on save.
- Deleting anything outside the chosen worktree.
- A tab that freezes the window: on opening a big repository, on a keystroke, on a search.
- Blocking the deletion of a worktree because the Code tab is watching it.

## Languages

`gpui-component` has the grammars as features. Resolved against the current `Cargo.lock` while planning: it only gains entries.

**Highlighted:** Bash, C, C++, C#, CMake, CSS/SCSS, Diff, Elixir, Go, HTML, Java, JavaScript/JSX, JSON, Kotlin, Lua, Make, Markdown, PHP, Protobuf, Python, Ruby, Rust, **Scala**, SQL, Swift, TOML, TypeScript, TSX, YAML, Zig. Anything else opens as plain text.

**SQL is the exception.** `tree-sitter-sql` needs `cc ~1.2.1`, but the lockfile has 1.15.0, so enabling it fails to resolve. Don't downgrade `cc`. SQL uses `trlui_db::sql::highlight` through a small adapter instead (C3).

**Tried while planning:** a small program built the other grammars on this machine and coloured a sample of each. Scala, PHP, Python, Go, Java and Kotlin gave 4 to 9 coloured pieces. GraphQL gave none, because the component ships no colour query for it, so it is left out. Make gave none on a two-line sample; C1 checks it with a real Makefile and drops it if that stays plain.

**Side effect to check:** the features apply to the whole app, so code blocks in the Claude chat may become coloured too.

## Architecture

```text
crates/trlui-code/        headless; same bans as trlui-core (no gpui, no tokio)
  language.rs  file.rs  store.rs            C1
  tree.rs  fs_ops.rs  watch.rs              C2
  edit.rs  complete.rs                      C3
  index.rs  search.rs                       C4

crates/trlui-app/src/code/
  mod.rs  screen.rs  state.rs  view.rs  worktrees.rs  top_bar.rs   C1
  tree_view.rs  name_input.rs                        C2
  documents.rs  document.rs  editor.rs  completion.rs  file_tabs.rs   C3
  quick_open.rs  indexer.rs  search_view.rs          C4
```

- `CodeState` (one entity) owns the chosen worktree, what is remembered per worktree, and is the only writer of `~/.trlui/code.json`.
- `Documents` (one entity) owns the open files. Everything that reads or changes an open file goes through it.
- `TreeView`, `QuickOpen` and `SearchView` are views. They talk to `CodeState` and `Documents`, never to each other.
- **The main thread never touches the disk.** Listing, reading, writing, walking, matching and searching run in `cx.background_spawn`. Each result carries the generation it was asked for, and a late one is dropped.
- `code/` never names `AppState`, `crate::state`, `crate::database`, or `crate::ui::` beyond `icon`, `icon_button`, `status_bar_shell` and `status_item`.

## Speed targets

Measured in C5 on a release build and a repository of at least 50,000 files (generated if none is at hand).

| Action | Target |
| :--- | :--- |
| Worktree shown after choosing it | 100 ms to the first rows |
| Quick open: open the box | next frame |
| Quick open: result of a keystroke, 100,000 paths | 50 ms |
| Open a 200 KB file | 100 ms |
| Typing in a 1 MB file | no frame over 16 ms from Trlui's own code |
| First search results | 200 ms |

## Keys

`Mod` is `Cmd` on macOS and `Ctrl` elsewhere. All apply only inside the Code tab.

| Key | Action | From |
| :--- | :--- | :---: |
| `Mod+S`, `Mod+Shift+S` | Save, save all | C3 |
| `Mod+W` | Close the file; with none open it does what it does today | C3 |
| `Ctrl+Tab`, `Ctrl+Shift+Tab` | Next, previous file tab, in the order shown | C3 |
| `Mod+Shift+T` | Open the last closed file again | C3 |
| `Mod+/` | Comment or uncomment lines | C3 |
| `Alt+Up/Down` | Move lines | C3 |
| `Mod+Shift+D`, `Mod+Shift+K` | Duplicate, delete lines | C3 |
| `Mod+D` | Select the word, then add its next occurrence | C3 |
| `Mod+C`, `Mod+X` with no selection | Copy, cut the line | C3 |
| `Ctrl+Space`, `Tab`, `Enter` | Show suggestions; accept | C3 |
| `Mod+F`, `Mod+H` (macOS `Cmd+Alt+F`) | Find, replace in the file | C3 |
| `F3`, `Shift+F3` | Next, previous match | C3 |
| `Mod+P` | Quick open | C4 |
| `Ctrl+G` | Go to line (quick open with `:`) | C4 |
| `Mod+Shift+F` | Find in files | C4 |
| `F2`, `Delete`, `Enter`, arrows | In the tree: rename, delete, open, move | C2 |

Built into the component already: undo and redo, word and line movement, page keys, multiple cursors (`Shift+Alt+Up/Down`, `Mod+Alt+Up/Down`), indent with `Tab`, `Mod+[` and `Mod+]`, auto-closing brackets, folding.

## Verified while planning

Read in the sources of `gpui-component` 1.1.0 and `gpui-base` 1.1.0, or tried in a throwaway copy:
- `set_value` clears undo; `replace_all` is one undoable step but moves the caret and scroll to the start.
- `begin_undo_group` / `end_undo_group` make several edits one step. `selections()` / `set_selections()` read and set all cursors, the active one first.
- `set_highlighter(name)` changes the language later. `tab_size(..)` exists only as a builder, so indentation is decided when the editor is created.
- Highlighting is bounded by the component: 16 ms for a first parse and 2 ms per edit on the main thread, the rest in the background, and nothing synchronous over 256 KB.
- `Enter` always inserts `\n`, and pasted text keeps its `\r\n`. So line endings must be handled on load and save.
- The built-in find panel has match case and whole word, but no regex.
- With no selection, the component's copy and cut do nothing.
- `Cmd+Shift+F` is bound to Replace by the component on macOS, so it must be rebound at `CodeEditor > Input`.
- `notify` opens watched folders on Windows with delete sharing, so a watched folder should be deletable. C2 proves it.
- `TabBar` has an overflow menu (`menu`), `max_width`, `track_scroll`, `on_reorder` and a menu per tab (`context_menu`). It scrolls to a tab only when that tab is clicked, so every other way of switching must scroll by itself.
- `trash` 5.4.2 resolves, but its description now says it is unmaintained. It is pinned and called from one function, so it can be replaced.
