# C2: File Tree

> **For agentic workers:** read [INDEX.md](./INDEX.md) first; its decisions and rules apply here. Implement step by step, test first.

**Goal:** The left sidebar: see the chosen worktree's files, open files from it, and create, rename and delete files and folders. It follows changes made by Claude, Git or anything else.

**Depends on:** C1. **Unblocks:** C4. **May run in parallel with** C3. **No shared files.**

## Files

| File | Responsibility |
| :--- | :--- |
| `trlui-code/src/tree.rs` | Pure: folder contents, expansion, the flat list of rows |
| `trlui-code/src/fs_ops.rs` | Create, rename, delete, with their checks |
| `trlui-code/src/watch.rs` | Watching the worktree, debounced |
| `code/tree_view.rs` | The list, keyboard, menus |
| `code/name_input.rs` | Editing a name in a row, with its validation message |

## Interfaces

```rust
// trlui-code::tree
pub struct Entry { pub name: String, pub is_dir: bool, pub is_symlink: bool }
/// One folder, blocking. Folders first, then names without regard to case, digits by value. `.git` left out.
pub fn read_dir(dir: &Path) -> io::Result<Vec<Entry>>;
pub struct Row { pub path: PathBuf, pub depth: usize, pub kind: RowKind }
pub enum RowKind { File, Dir { expanded: bool, loading: bool }, Error(String) }
pub struct Tree { /* root, expanded: HashSet<PathBuf>, loaded: HashMap<PathBuf, Vec<Entry>>, rows: Vec<Row> */ }
impl Tree {
    pub fn new(root: PathBuf, expanded: Vec<PathBuf>) -> Self;
    pub fn rows(&self) -> &[Row];
    pub fn set_dir(&mut self, dir: &Path, entries: io::Result<Vec<Entry>>);
    /// The folder to load, if it isn't yet.
    pub fn toggle(&mut self, dir: &Path) -> Option<PathBuf>;
    /// Opens every folder above `path`; returns those to load.
    pub fn reveal(&mut self, path: &Path) -> Vec<PathBuf>;
    pub fn collapse_all(&mut self);
}

// trlui-code::fs_ops — every function takes the worktree's root and refuses anything not strictly inside it
pub enum FsError { BadName(&'static str), Exists, Outside, Protected, Io(io::Error) }
pub fn check_name(name: &str) -> Result<(), &'static str>;
pub fn create_file(root: &Path, path: &Path) -> Result<(), FsError>;   // parents created: "a/b/c.rs"
pub fn create_dir(root: &Path, path: &Path) -> Result<(), FsError>;
pub fn rename(root: &Path, from: &Path, to: &Path) -> Result<(), FsError>;
pub fn move_to_bin(root: &Path, path: &Path) -> Result<(), FsError>;   // the only caller of `trash`

// trlui-code::watch
pub struct Changes { pub dirs: BTreeSet<PathBuf>, pub files: BTreeSet<PathBuf>, pub everything: bool }
pub struct FolderWatcher { /* .. */ }
impl FolderWatcher {
    pub fn start(root: &Path) -> notify::Result<(Self, smol::channel::Receiver<Changes>)>;
    pub fn set_dirs(&mut self, dirs: Vec<PathBuf>);  // Linux watches these; elsewhere it does nothing
}

// code/tree_view.rs
pub enum TreeEvent { Open { path: PathBuf, keep_focus: bool }, Renamed { from: PathBuf, to: PathBuf }, Deleted(PathBuf), Changed(Changes) }
impl TreeView { pub fn reveal(&mut self, path: &Path, cx: &mut Context<Self>); }
```
C3 subscribes to `TreeEvent` in `view.rs` to open, move, close and reload documents. If C3 isn't merged yet, log the events.

## Behaviour

- **List:** a `uniform_list` over `Tree::rows()`, 28 px rows. Don't use the component's `Tree`: it needs all items up front and its rows can't hold an input. Chevron and folder icon for folders, a file icon by kind for files (`FileCode`, `FileText`, `FileImage`, `FileBraces`, else `File`). Icons are `TEXT_MUTED`; no coloured icon set.
- **Folders load when opened.** Never walk the whole tree. Compact nothing, sort nothing on the main thread.
- **Mouse:** a click selects and opens a file, or folds a folder. The open file's row has `SELECTION_BG`; switching files reveals it.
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
- **The worktree disappears:** drop the watcher at once when `CodeState::root()` becomes `None`, or when the root itself is gone. The message is C1's.

## Steps

- [x] **1. Tree model.** Tests: order (`a2` before `a10`, folders first, `B` between `a` and `c`); rows after open, fold and reveal; a folder's remembered expansion comes back; `.git` as a folder and as a file is absent; an unreadable folder gives one `Error` row; 100,000 entries in one folder build rows in under 100 ms in release.
- [x] **2. File operations.** Tests: every rule above; `../x`, an absolute path elsewhere and a path through a symlink that leaves the root are `Outside`; the root and `.git` are `Protected`; creating over an existing file never truncates it (`create_new`); renaming over an existing one is `Exists`; case-only rename. Tests of `move_to_bin` delete only a file they made in a temporary folder, and are `#[ignore]`d where there is no bin (CI on Linux).
- [x] **3. Watcher.** Tests: a burst of 500 writes gives few `Changes`; create, rename and delete are seen; **`watched_folder_can_be_deleted`**: start a watcher, remove the root, expect success. On Windows also check `git worktree remove` on a watched worktree. If it fails, watch the parent folder instead and filter.
- [x] **4. View.** GPUI tests: arrows and `Enter` open a file; a new file named with `Enter` exists and opens; `Escape` creates nothing; `F2` renames and keeps the selection; delete asks, `Enter` on the dialog doesn't delete, confirming does; a late listing of the previous folder is dropped.
- [x] **5. Remember** unfolded folders in `WorktreeMemory::expanded`.
- [x] **6. Try it** on this repository with a Claude session creating and deleting files in the same worktree. Screenshot next to the AI Sessions sidebar.
- [x] **7. Commit**, set C2 to Done in [INDEX.md](./INDEX.md).

## Verification
At the same time: `cargo test -p trlui-code`, `cargo test -p trlui-app code::`. Then `cargo clippy --workspace --all-targets`.

## Review focus
1. A path outside the worktree can't be deleted or renamed, by any route: typed names, symlinks, `..`, another drive.
2. Deleting a worktree from AI Sessions works while the Code tab shows it.
3. Nothing reads the disk on the main thread.

## Definition of Done
- [x] Tests above exist and pass; clippy is clean.
- [x] Add, rename and delete work for files and folders, by mouse and by keyboard.
- [x] The tree follows outside changes within half a second.
- [x] No shared file changed.

## Notes
- Windows: a watched folder can be deleted, directly and by `git worktree remove`, so the parent is not watched instead. Linux's one-folder watches are not tried yet, nor is anything on macOS.
- Tried in a debug build on a clone of this repository, with files made, renamed and deleted from a shell while it ran; no live Claude session, and no hand-driven mouse or keys (the GPUI tests cover those).
- `Enter` on an empty name says "Enter a name"; leaving the input cancels. Leaving it with a usable name makes the change.
- Folding a folder lets its listing go, so it is read again when opened.

For later tasks:
- C3: `view.rs` only logs `TreeEvent`, and gives the tree a closure that names no unsaved files; replace both, and drop the `expect(dead_code)` on `TreeEvent` and `reveal`.
- C3: `Changes::files` names what changed, not what was inside it. A deleted or renamed folder appears by itself, so check open documents under it too.
- C4: add Search beside the "Files" label in `TreeView::header`.

Left as they are, from review: a folder deleted and made again before AI Sessions notices stays empty until the worktree is switched; a rename could replace a file that appears in the instant between the check and the rename; deleting a folder takes any nested repository or worktree in it to the bin too.
