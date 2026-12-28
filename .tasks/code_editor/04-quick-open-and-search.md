# C4: Quick Open, Find and Replace in Files

> **For agentic workers:** read [INDEX.md](./INDEX.md) first; its decisions and rules apply here. Implement step by step, test first.

**Goal:** Reach any file in a few keystrokes, and find or replace text across the chosen worktree. Both feel instant, and replacing is safe.

**Depends on:** C2, C3. **Unblocks:** C5. **No shared files.**

## Files

| File | Responsibility |
| :--- | :--- |
| `trlui-code/src/index.rs` | List of files, fuzzy ranking |
| `trlui-code/src/search.rs` | Search and replace |
| `code/quick_open.rs` | The box over the editor |
| `code/search_view.rs` | The Search side of the sidebar |

## Interfaces

```rust
// trlui-code::index
pub struct FileIndex { pub files: Vec<Box<str>> }   // relative, `/` separated
/// Walks with .gitignore rules, hidden files included, `.git` left out. Stops when `cancel` is set.
pub fn build(root: &Path, cancel: &AtomicBool) -> FileIndex;
pub struct Query<'a> { pub pattern: &'a str, pub line: Option<u32>, pub column: Option<u32> } // "main.rs:12:4", ":12"
pub fn parse_query(text: &str) -> Query<'_>;
pub struct Hit { pub file: usize, pub score: u32, pub matched: Vec<u32> }  // character positions, for bold
pub fn rank(index: &FileIndex, pattern: &str, recent: &[String], limit: usize, cancel: &AtomicBool) -> Option<Vec<Hit>>;

// trlui-code::search
pub struct SearchOptions { pub text: String, pub case: bool, pub word: bool, pub regex: bool, pub include: String, pub exclude: String }
pub struct Matcher; impl Matcher { pub fn new(o: &SearchOptions) -> Result<Self, String>; }  // the error is shown under the input
pub struct LineMatch { pub line: u32, pub text: String, pub ranges: Vec<Range<usize>>, pub start: usize } // `text` cut to 300 characters around the first match
pub struct FileMatches { pub path: PathBuf, pub lines: Vec<LineMatch>, pub stamp: Stamp }
pub enum SearchEvent { File(FileMatches), Done { files: usize, matches: usize, cut: bool } }
/// `open`: text of open files, searched instead of the disk.
pub fn search(root: &Path, m: &Matcher, open: &HashMap<PathBuf, String>, tx: Sender<SearchEvent>, cancel: Arc<AtomicBool>);
pub const MAX_MATCHES: usize = 10_000;
pub fn replace_edits(text: &str, m: &Matcher, with: &str) -> Vec<(Range<usize>, String)>; // `$1` only with regex
pub struct Replaced { pub path: PathBuf, pub before: Vec<u8>, pub after: Stamp }
pub struct ReplaceReport { pub done: Vec<Replaced>, pub skipped: Vec<(PathBuf, String)> }
pub fn replace_on_disk(files: &[(PathBuf, Stamp)], m: &Matcher, with: &str) -> ReplaceReport;
pub fn undo_replace(done: &[Replaced]) -> Vec<(PathBuf, String)>;   // returns those not restored, with the reason
```

## Quick open

- `Mod+P` shows a box over the top of the editor area: 600 px wide, 12 px from the top, `SURFACE`, 1 px `BORDER`, radius 12, one input and up to 12 rows of 32 px. The input has the focus. `Escape`, a click outside, or `Mod+P` again closes it and gives the focus back.
- **Row:** file icon, name in `TEXT` with matched letters in semibold, folder in `TEXT_MUTED` cut on the left. No path is ever shown twice.
- **Empty input:** recent files, latest first, without the current one, so `Mod+P`, `Enter` goes back to the previous file.
- **Ranking:** `nucleo-matcher` with `Config::DEFAULT.match_paths()`, `CaseMatching::Smart`. Then a bonus when the whole pattern matches inside the file name, a larger one when the name starts with it, and a small one for recent files. Ties: shorter path. `sesscr` must find `sessions_screen.rs` first in this repository, and `main` must put `main.rs` files above `domain.rs`.
- **Line:** `main.rs:120` opens at the line; `:120` goes there in the current file. `Ctrl+G` opens the box with `:`.
- **Speed:** the index is built in the background when a worktree is chosen, and kept while it is. Quick open, recent files and search only ever cover that worktree. Search results are cleared on a switch. File changes from the watcher add and remove entries; `everything`, or a changed `.gitignore`, rebuilds it. While it is being built, results come from what is there, with "Indexing…" at the bottom. Each keystroke cancels the ranking before it, and ranking runs in the background, split over threads above 20,000 files. Old results stay on screen until new ones arrive, so nothing flickers. Compute `matched` only for the rows returned.
- **Enter pressed before results arrive** waits for the ranking of the current text; it never opens a hit of the text before.

## Find in files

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
- Results stream in per file, in path order within what has arrived, and rows never move under the pointer: new files are added below. They are a `uniform_list`, 28 px, grouped by file and foldable. Matches have `WARNING_BG`. Clicking opens the file with the match selected; `Up`, `Down`, `Enter`, and `F4` / `Shift+F4` for next and previous match from anywhere in the tab.
- Files are read once, skipped above 5 MB or when not text, and searched with `regex` in parallel by the `ignore` walker. Line numbers are counted only for files that match. Matching works on lines, so `\n` in a pattern isn't supported and says so.
- Open files are searched as they are in the editor, saved or not.
- More than 10,000 matches: "Showing the first 10,000 matches", and Replace all is disabled with the tooltip "Narrow the search first".
- Results are kept when the sidebar shows Files. When a listed file changes, its matches are searched again.

## Replace in files

- With the replace row open, each line shows the old text struck through and the new one after it. Each line, file and the whole list has a replace button; lines and files can also be left out with ×.
- **Replace all** asks: "Replace 42 matches in 7 files?", button "Replace". The dialog names the replacement text.
- **Open files** are changed in the editor through `Documents::apply_edits`: undoable there, and left unsaved so the user can look first. **Other files** are written with `file::save` and the stamp from the search, so a file that changed since is skipped and listed: "2 files changed since the search and were left alone."
- Line endings, BOM and everything outside the matches stay byte for byte.
- After it: "Replaced 42 matches in 7 files" with **Undo**, until the next search or replace. Undo writes the old bytes back only where the file still is what the replacement wrote. Files over 50 MB in total are not kept; the confirmation then says "This can't be undone."
- An empty replacement deletes the matches and is allowed; the dialog says "Delete 42 matches in 7 files?".

## Steps

- [x] **1. Index and ranking.** Tests: `parse_query` table (`a:12`, `a:12:4`, `:12`, `C:\x`, `a:`); ignore rules, nested `.gitignore`, hidden files in, `.git` out, a folder that isn't a repository; the two ranking examples plus ten more over this repository's real file list, stored as a fixture; cancelling returns `None` quickly. Benchmark, `#[ignore]`d and run in release: 100,000 generated paths under 50 ms.
- [x] **2. Quick open.** GPUI tests: open, type, `Enter`; previous file by `Mod+P`, `Enter`; `enter_waits_for_the_current_text`; `Escape` restores the focus; `:12`.
- [x] **3. Search.** Tests: case, word (also `é` at the edges), regex, a bad regex, include `*.rs,src/**`, exclude; CRLF lines have no `\r` in `text`; matches on a very long line; unsaved text; cancel; the limit; positions agree with the file.
- [x] **4. Replace.** Tests: `$1` with regex and literally without; a CRLF file with a BOM changes only at the matches; a file changed since the search is untouched and reported; a read-only file is reported and the others are done; undo restores all, except a file edited since; zero-length regex matches such as `x*` don't loop.
- [x] **5. Search view.** GPUI tests: click selects the match in the editor; replacing in an open file is one undo step and leaves it dirty; `Enter` in the confirmation replaces, `Escape` doesn't.
- [x] **6. Fill in** the empty state's key hints from C1.
- [ ] **7. Try both** on a large repository. Screenshot of the box and the results. *Not done: the app wasn't driven by hand. Timed headless instead; C5 step 5 takes the screenshots.*
- [x] **8. Commit**, set C4 to Done in [INDEX.md](./INDEX.md).

## Verification
At the same time: `cargo test -p trlui-code`, `cargo test -p trlui-app code::`, and in a separate target folder the release benchmarks. Then `cargo clippy --workspace --all-targets`.

## Review focus
1. Replace never touches a file the user didn't see in the results, one that changed since, or one in another worktree.
2. No result of an old query appears under a new one.
3. Switching worktree or quitting stops a running walk at once.

## Definition of Done
- [x] Tests above exist and pass; clippy is clean.
- [x] Speed targets for quick open and search are met; numbers are written in C5's table.
- [x] No shared file changed.

## As built
- `replace_on_disk` takes `Chosen { path, stamp, lines }`, so that lines can be left out.
- Recent files are kept in `code.json` as `recent`, per worktree.
- Another worktree inside the chosen one, such as under `.claude/worktrees/`, is left out of quick open and search; submodules are in.
- Replace on a line cut at the 10,000 limit replaces the whole line.
- Code: `code/indexer.rs`, `code/search_view/{render,replace}.rs` and `code/replace_dialog.rs` beside the files listed above.

Left for C5 to judge (from the C4 review):
- F4 starts over from the first match once the current one is edited away or its line moves.
- A listed file that has no match for a moment, or can't be read once, leaves the list until the next search.
- Switching worktree during a replacement hides what it skipped, and its Undo.
- A long replacement shows no progress; its buttons only disappear.
- `SearchView::left_files` is written and never read.
- An index update that started before a rebuild can, finishing after it, put the older list back.
- On Linux only watched folders report changes; quick open rebuilds its list when opened.
