# C1: Foundation

> **For agentic workers:** read [INDEX.md](./INDEX.md) first; its decisions and rules apply here. Implement step by step, test first. Steps use checkboxes for tracking.

**Goal:** A Code tab that opens, remembers a folder and does nothing else yet; the headless crate under it; and **every edit to a shared file that the whole feature needs**.

**Depends on:** nothing. **Unblocks:** C2, C3.

**Done means:** the app works exactly as before, plus a third tab with a folder selector. The branch could be merged into master at this point, and should be.

## Files

| File | Responsibility |
| :--- | :--- |
| `crates/trlui-code/Cargo.toml`, `src/lib.rs` | New headless crate |
| `crates/trlui-code/src/language.rs` | File name → language, comment markers, keywords |
| `crates/trlui-code/src/file.rs` | Reading and writing one text file |
| `crates/trlui-code/src/store.rs` | `~/.trlui/code.json` |
| `crates/trlui-app/src/code/mod.rs` | Module list, `pub use`, independence test |
| `code/folders.rs` | `FolderSource`, `KnownFolder`, the selector's menu |
| `code/state.rs` | `CodeState` |
| `code/screen.rs` | `CodeScreen: Screen` |
| `code/view.rs` | `CodeView`: layout, empty states, slots for the later tasks |
| **Shared:** `main.rs`, root and app `Cargo.toml`, `Cargo.lock`, docs and rules | See steps 1, 7 and 8 |

## Interfaces

```rust
// trlui-code::language
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Language {
    pub name: &'static str,            // shown in the status bar: "C++"
    pub grammar: &'static str,         // component's name: "cpp"; "text" when there is none
    pub line_comment: Option<&'static str>,
    pub block_comment: Option<(&'static str, &'static str)>,
    pub keywords: &'static [&'static str],
}
pub const PLAIN: Language;
/// By full name (`Makefile`, `CMakeLists.txt`, `.bashrc`), then extension, then a `#!` line.
pub fn detect(path: &Path, first_line: &str) -> &'static Language;

// trlui-code::file
pub enum Eol { Lf, Crlf, Mixed }
/// What was on disk, to notice changes. Compares content, not only times.
pub struct Stamp { pub len: u64, pub hash: u64 }
pub struct TextFile { pub text: String, pub eol: Eol, pub bom: bool, pub stamp: Stamp }
pub enum LoadError { NotText, TooLarge(u64), Missing, Io(io::Error) }
pub const FULL_LIMIT: u64 = 2 * 1024 * 1024;
pub const OPEN_LIMIT: u64 = 20 * 1024 * 1024;
pub fn load(path: &Path) -> Result<TextFile, LoadError>;
pub enum SaveError { ChangedOnDisk, Missing, Io(io::Error) }
/// `expected`: what the caller last saw on disk. `None` overwrites on purpose.
pub fn save(path: &Path, text: &str, eol: Eol, bom: bool, expected: Option<&Stamp>) -> Result<Stamp, SaveError>;

// trlui-code::store
pub struct CodeConfig { pub version: u32, pub folder: Option<PathBuf>, pub sidebar_width: f32, pub folders: Vec<FolderMemory> }
pub struct FolderMemory { pub path: PathBuf, pub expanded: Vec<PathBuf>, pub open: Vec<OpenFile>, pub active: Option<PathBuf> }
pub struct OpenFile { pub path: PathBuf, pub caret: usize, pub scroll_line: usize }
pub enum Loaded { Ok(CodeConfig), Recovered { backup: PathBuf }, Newer { found: u32 } }
pub fn load(paths: &TrluiPaths) -> io::Result<Loaded>;
pub fn save(paths: &TrluiPaths, config: &CodeConfig) -> io::Result<()>;

// code/folders.rs — implemented in main.rs, so this module never sees AppState
pub struct KnownFolder { pub path: PathBuf, pub project: SharedString, pub name: SharedString } // name: the live branch, else the folder name
pub trait FolderSource: 'static {
    fn folders(&self, cx: &App) -> Vec<KnownFolder>;   // missing worktrees left out
    fn current(&self, cx: &App) -> Option<PathBuf>;    // the worktree selected in AI Sessions
}

// code/state.rs
pub enum CodeEvent { FolderChanged, Toast(Toast) }
impl CodeState {
    pub fn new(paths: TrluiPaths, folders: Rc<dyn FolderSource>, cx: &mut Context<Self>) -> Self;
    pub fn folder(&self) -> Option<&Path>;
    pub fn open_folder(&mut self, path: PathBuf, cx: &mut Context<Self>);
    pub fn memory(&self) -> Option<&FolderMemory>;
    pub fn remember(&mut self, change: impl FnOnce(&mut FolderMemory), cx: &mut Context<Self>); // debounced write
    pub fn flush_sync(&mut self);
}

// code/screen.rs
pub const CODE_ID: &str = "code";
impl CodeScreen { pub fn new(paths: TrluiPaths, folders: Rc<dyn FolderSource>, window: &mut Window, cx: &mut App) -> Self; }
```

## Rules that matter here

- **Line endings.** `load` counts `\r\n` and lone `\n`. All one kind: the text is given with `\n` only, and `save` writes the original kind, also for `\r\n` that was pasted in. `Mixed`: the text is given and saved untouched. A file with no line break is `Lf`. This repository is checked out with CRLF on the owner's machine, so a mistake here would touch every line.
- **Not text:** a NUL byte in the first 8 KB, or invalid UTF-8 anywhere.
- **Saving:** follow a symlink to the real file first. Compare the file on disk with `expected`; if it differs, return `ChangedOnDisk` and write nothing. Write `.<name>.trlui-tmp` beside it, copy the permissions, sync, rename over. If the rename fails because another program holds the file, write in place. Always remove the temporary file.
- **`code.json`:** private and atomic, debounced 500 ms with `SaveSequencer`, flushed by `Screen::flush`. Corrupt: moved to `code.json.corrupt-<timestamp>`, with a toast. Newer version: the tab works for this run and writes nothing. The 20 most recent folders are kept.
- **`shutdown` and `kill`** have nothing to stop yet and return at once.

## Steps

- [ ] **1. Dependencies.** Root `Cargo.toml`: `members = ["crates/*"]`. New crate with, in its own `Cargo.toml`: workspace `trlui-core`, `smol`, `serde`, `serde_json`, `thiserror`, `tracing`, `notify`, `nucleo-matcher`, and `ignore = "0.4.35"`, `globset = "0.4.22"`, `regex = "1.13.2"`, `trash = "=5.4.2"`. In `crates/trlui-app/Cargo.toml` add `trlui-code = { path = "../trlui-code" }` and replace the component's line with `gpui-component = { workspace = true, features = [...] }`, one `tree-sitter-<x>` each for: `bash c cmake cpp csharp css diff elixir go html java javascript kotlin lua make markdown php proto python ruby rust scala swift toml tsx typescript yaml zig`. **Not `sql` or `graphql`** (see the index). Run `cargo check`; then `git diff Cargo.lock` must show added packages only.
- [ ] **2. Languages.** Test first: a table of at least 45 file names covering every language in the index, including `build.sbt`, `a.sc` → Scala; `a.phtml`, `a.php` → PHP; `Dockerfile` → plain text with `#` comments; `a.H` → C++; no extension with `#!/usr/bin/env python3` → Python. A second test in `trlui-app` checks that every `grammar` except `text` and `sql` is in `LanguageRegistry::singleton().languages()`, and that Scala, PHP, Python, Go and Java samples produce coloured spans. Try a real Makefile too; if it has no colours, drop `make` and treat it as plain text with `#` comments.
- [ ] **3. Files.** Test first, on temporary files: LF, CRLF and mixed files round-trip byte for byte; editing one line of a CRLF file changes only that line; pasted CRLF in an LF file is saved as LF; BOM kept; a UTF-16 file and a PNG are `NotText`; a file changed since loading gives `ChangedOnDisk` and stays as it was; a deleted one gives `Missing`; the size limits; permissions kept (Unix); a symlink stays a symlink; no temporary file is left after success or failure.
- [ ] **4. Store.** Test first: round trip, corrupt, newer version untouched, 21st folder dropped, missing fields filled in.
- [ ] **5. State and folders.** Test first with a fake `FolderSource`: first start opens `current()`; later starts the saved folder; a saved folder that no longer exists falls back to `current()`; switching keeps each folder's memory. The selector's menu groups by project, then **Recent**, then **Open folder…** (`cx.prompt_for_paths`, as in `AppState::add_project_via_picker`). Rebuild the list each time the menu opens, so it is never stale.
- [ ] **6. Screen and view.** Title "Code", icon `IconName::CodeXml`. `CodeView` lays out the sidebar and main area with `h_resizable`, following `database/view.rs`. Empty states, centred and muted: no folder ("Open a folder to see its files" with a button), and no open file (the names and keys of quick open, find in files and new file; until C4 leave out what doesn't work yet). Fixed slots for the later tasks: `sidebar_body`, `file_tabs`, `editor`, `status_bar`, `overlay`. Key context `Code` on the root. `bind_keys` is called from `CodeScreen::new`.
- [ ] **7. `main.rs`.** Add `mod code;` after `mod actions;`; one line at the end of the screen list; and `impl code::FolderSource for Entity<AppState>` just above `fn show_sessions`, using `config().projects`, `branch()`, `is_worktree_missing()` and `target_worktree()`. Nothing else. `Ctrl+1` and `Ctrl+2` keep their meaning, and Code is `Ctrl+3`.
- [ ] **8. Documents.** All in one commit, few words each:
  - Main spec: the tab in §1 and §7.1; the crate in §2.2 and §2.3; `code.json` in §10.1; a pointer to `.tasks/code_editor/INDEX.md` for keys in §7.6. In §14, replace the first line with "No Git diff viewer, and no language servers in the Code tab."
  - `CLAUDE.md`: this index as a source of truth for the Code tab; the crate in the layout.
  - `architecture.md`: `trlui-code` has the same bans as `trlui-core`; only `CodeState` writes `code.json`.
  - `safety-and-mvp.md`: drop "no editor for project files, diff viewer" in favour of "no diff viewer". After the rule about deleting folders add: "Exception: the Code tab moves files and folders the user picked to the recycle bin, only strictly inside the open folder, and never a `.git`."
  - `.tasks/INDEX.md`: one line pointing here.
- [ ] **9. Independence test** in `code/mod.rs`, modelled on `screens_do_not_know_each_other`: files under `code/` never contain `AppState`, `crate::state` or `crate::database`, and only the shared `crate::ui::` helpers; files outside `code/`, except `main.rs`, never contain `crate::code`.
- [ ] **10. Look at it.** Run the app. Compare the new tab with Database next to it. Open a Claude chat with a code block, see whether it is coloured now, and check that it reads well. Record the size of the release exe before and after the grammars in the notes below.
- [ ] **11. Commit** in logical units (`feat(code): ...`). No version bump. Set C1 to Done in [INDEX.md](./INDEX.md), then **tell the owner this is the moment to merge into master**.

## Verification

Run these at the same time: `cargo test -p trlui-code`, `cargo test -p trlui-app`. Then `cargo clippy --workspace --all-targets`.

## Definition of Done
- [ ] Every test named above exists and passes; clippy is clean.
- [ ] Every shared-file edit in the index's table, except the version, is made.
- [ ] `git diff master --stat` lists no other existing file.
- [ ] AI Sessions and Database behave as before.

## Notes
_Exe size before / after:_
