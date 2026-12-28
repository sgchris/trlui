//! The file tree: one folder's contents, what is unfolded, and the rows to show.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub is_dir: bool,
    pub is_symlink: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub path: PathBuf,
    pub depth: usize,
    pub kind: RowKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RowKind {
    File,
    Dir { expanded: bool, loading: bool },
    Error(String),
}

/// One folder, blocking. Folders first, then names without regard to case, digits by value.
/// `.git` is left out.
pub fn read_dir(dir: &Path) -> io::Result<Vec<Entry>> {
    let mut entries = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.eq_ignore_ascii_case(".git") {
            continue;
        }
        let kind = entry.file_type()?;
        let is_symlink = kind.is_symlink();
        // A link is listed as what it points to.
        let is_dir = if is_symlink {
            fs::metadata(entry.path()).is_ok_and(|m| m.is_dir())
        } else {
            kind.is_dir()
        };
        entries.push(Entry {
            name,
            is_dir,
            is_symlink,
        });
    }
    entries.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| natural(&a.name, &b.name))
    });
    Ok(entries)
}

/// Without regard to case, and runs of digits by their value.
fn natural(a: &str, b: &str) -> Ordering {
    let mut left = a.chars().flat_map(char::to_lowercase).peekable();
    let mut right = b.chars().flat_map(char::to_lowercase).peekable();
    loop {
        let order = match (left.peek(), right.peek()) {
            (None, None) => return a.cmp(b),
            (Some(x), Some(y)) if x.is_ascii_digit() && y.is_ascii_digit() => {
                let digits = |it: &mut std::iter::Peekable<_>| {
                    let mut run = String::new();
                    while let Some(c) = it.next_if(char::is_ascii_digit) {
                        if !(run.is_empty() && c == '0') {
                            run.push(c);
                        }
                    }
                    run
                };
                let (x, y) = (digits(&mut left), digits(&mut right));
                x.len().cmp(&y.len()).then_with(|| x.cmp(&y))
            }
            _ => left.next().cmp(&right.next()),
        };
        if order != Ordering::Equal {
            return order;
        }
    }
}

/// What is unfolded and listed. All paths it takes and gives are absolute, except where said.
pub struct Tree {
    root: PathBuf,
    expanded: HashSet<PathBuf>,
    /// The root and the unfolded folders that have been listed.
    loaded: HashMap<PathBuf, Result<Vec<Entry>, String>>,
    rows: Vec<Row>,
}

impl Tree {
    /// `expanded` is relative to `root`.
    pub fn new(root: PathBuf, expanded: Vec<PathBuf>) -> Self {
        let expanded = expanded.iter().map(|dir| root.join(dir)).collect();
        Self {
            root,
            expanded,
            loaded: HashMap::new(),
            rows: Vec::new(),
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    /// Take over a listing. One for a folder that isn't unfolded any more is dropped.
    /// False when nothing changed.
    pub fn set_dir(&mut self, dir: &Path, entries: io::Result<Vec<Entry>>) -> bool {
        if dir != self.root && !(self.expanded.contains(dir) && self.lists_dir(dir)) {
            return false;
        }
        let entries = entries.map_err(|e| e.to_string());
        if self.loaded.get(dir) == Some(&entries) {
            return false;
        }
        self.loaded.insert(dir.to_path_buf(), entries);
        self.forget_unlisted();
        self.rebuild();
        true
    }

    /// The folder to load, if it isn't yet.
    pub fn toggle(&mut self, dir: &Path) -> Option<PathBuf> {
        let load = if self.expanded.remove(dir) {
            // Read again when next opened, as it may not be watched meanwhile.
            self.loaded.retain(|loaded, _| !loaded.starts_with(dir));
            None
        } else {
            self.expanded.insert(dir.to_path_buf());
            (!self.loaded.contains_key(dir)).then(|| dir.to_path_buf())
        };
        self.rebuild();
        load
    }

    /// Opens every folder above `path`; returns those to load.
    pub fn reveal(&mut self, path: &Path) -> Vec<PathBuf> {
        let Ok(below) = path.strip_prefix(&self.root) else {
            return Vec::new();
        };
        let mut dir = self.root.clone();
        let mut load = Vec::new();
        let above = below.parent().map(Path::components);
        for part in above.into_iter().flatten() {
            dir.push(part);
            self.expanded.insert(dir.clone());
            if !self.loaded.contains_key(&dir) {
                load.push(dir.clone());
            }
        }
        self.rebuild();
        load
    }

    pub fn collapse_all(&mut self) {
        self.expanded.clear();
        self.loaded.retain(|dir, _| *dir == self.root);
        self.rebuild();
    }

    /// The folders shown as unfolded but not listed yet.
    pub fn to_load(&self) -> Vec<PathBuf> {
        if !self.loaded.contains_key(&self.root) {
            return vec![self.root.clone()];
        }
        self.rows
            .iter()
            .filter(|row| matches!(row.kind, RowKind::Dir { loading: true, .. }))
            .map(|row| row.path.clone())
            .collect()
    }

    /// The unfolded folders, relative to the root, to be remembered.
    pub fn expanded(&self) -> Vec<PathBuf> {
        let mut dirs: Vec<PathBuf> = self
            .expanded
            .iter()
            .filter_map(|dir| dir.strip_prefix(&self.root).ok())
            .map(Path::to_path_buf)
            .collect();
        dirs.sort();
        dirs
    }

    pub fn loaded_dirs(&self) -> Vec<PathBuf> {
        let mut dirs: Vec<PathBuf> = self.loaded.keys().cloned().collect();
        dirs.sort();
        dirs
    }

    /// What a listed folder holds.
    pub fn entries(&self, dir: &Path) -> Option<&[Entry]> {
        self.loaded.get(dir)?.as_deref().ok()
    }

    /// A folder or file was renamed: what was unfolded in it stays unfolded.
    pub fn moved(&mut self, from: &Path, to: &Path) {
        let moved: Vec<PathBuf> = self
            .expanded
            .iter()
            .filter(|dir| dir.starts_with(from))
            .cloned()
            .collect();
        for dir in moved {
            self.expanded.remove(&dir);
            if let Ok(rest) = dir.strip_prefix(from) {
                // Joining an empty rest would leave a trailing separator.
                let new = if rest.as_os_str().is_empty() {
                    to.to_path_buf()
                } else {
                    to.join(rest)
                };
                self.expanded.insert(new);
            }
        }
        self.loaded.retain(|dir, _| !dir.starts_with(from));
        self.rebuild();
    }

    /// Gone from disk, on the user's word; its row goes at once.
    pub fn removed(&mut self, path: &Path) {
        self.expanded.retain(|dir| !dir.starts_with(path));
        self.loaded.retain(|dir, _| !dir.starts_with(path));
        if let (Some(parent), Some(name)) = (path.parent(), path.file_name())
            && let Some(Ok(entries)) = self.loaded.get_mut(parent)
        {
            entries.retain(|entry| name != entry.name.as_str());
        }
        self.rebuild();
    }

    /// Whether the listing above `dir` has it as a folder.
    fn lists_dir(&self, dir: &Path) -> bool {
        let (Some(parent), Some(name)) = (dir.parent(), dir.file_name()) else {
            return false;
        };
        self.entries(parent)
            .is_some_and(|all| all.iter().any(|e| e.is_dir && name == e.name.as_str()))
    }

    fn forget_unlisted(&mut self) {
        let mut dirs = self.loaded_dirs();
        // Parents first, so that what is below a forgotten folder goes too.
        dirs.sort_by_key(|dir| dir.components().count());
        for dir in dirs {
            if dir != self.root && !self.lists_dir(&dir) {
                self.loaded.remove(&dir);
            }
        }
    }

    fn rebuild(&mut self) {
        let mut rows = Vec::with_capacity(self.rows.len());
        self.push_rows(&self.root, 0, &mut rows);
        self.rows = rows;
    }

    fn push_rows(&self, dir: &Path, depth: usize, rows: &mut Vec<Row>) {
        let entries = match self.loaded.get(dir) {
            None => return,
            Some(Err(error)) => {
                rows.push(Row {
                    path: dir.to_path_buf(),
                    depth,
                    kind: RowKind::Error(error.clone()),
                });
                return;
            }
            Some(Ok(entries)) => entries,
        };
        rows.reserve(entries.len());
        for entry in entries {
            let path = dir.join(&entry.name);
            let kind = if entry.is_dir {
                let expanded = self.expanded.contains(&path);
                RowKind::Dir {
                    expanded,
                    loading: expanded && !self.loaded.contains_key(&path),
                }
            } else {
                RowKind::File
            };
            let open = matches!(kind, RowKind::Dir { expanded: true, .. });
            rows.push(Row {
                path: path.clone(),
                depth,
                kind,
            });
            if open {
                self.push_rows(&path, depth + 1, rows);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;

    fn entry(name: &str, is_dir: bool) -> Entry {
        Entry {
            name: name.into(),
            is_dir,
            is_symlink: false,
        }
    }

    fn names(entries: &[Entry]) -> Vec<&str> {
        entries.iter().map(|e| e.name.as_str()).collect()
    }

    /// Each row as its path below `/r`, indented by depth, with its state.
    fn shown(tree: &Tree) -> Vec<String> {
        tree.rows()
            .iter()
            .map(|r| {
                let name = r
                    .path
                    .strip_prefix("/r")
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                let mark = match &r.kind {
                    RowKind::File => "",
                    RowKind::Dir { loading: true, .. } => " …",
                    RowKind::Dir { expanded: true, .. } => " v",
                    RowKind::Dir { .. } => " >",
                    RowKind::Error(_) => " !",
                };
                format!("{}{name}{mark}", " ".repeat(r.depth))
            })
            .collect()
    }

    fn r(below: &str) -> PathBuf {
        Path::new("/r").join(below)
    }

    /// `/r` with `src/{a.rs, deep/x}` and `README`.
    fn tree(expanded: Vec<PathBuf>) -> Tree {
        let mut tree = Tree::new("/r".into(), expanded);
        tree.set_dir(
            Path::new("/r"),
            Ok(vec![entry("src", true), entry("README", false)]),
        );
        tree
    }

    fn load_src(tree: &mut Tree) {
        tree.set_dir(
            &r("src"),
            Ok(vec![entry("deep", true), entry("a.rs", false)]),
        );
    }

    #[test]
    fn an_unchanged_listing_changes_nothing() {
        let mut t = Tree::new("/r".into(), Vec::new());
        let listed = || Ok(vec![entry("a", false)]);
        assert!(t.set_dir(Path::new("/r"), listed()));
        assert!(!t.set_dir(Path::new("/r"), listed()));
        assert!(t.set_dir(Path::new("/r"), Ok(vec![entry("b", false)])));
    }

    #[test]
    fn folders_come_first_and_names_are_in_natural_order() {
        let dir = tempfile::tempdir().unwrap();
        for file in ["c", "a10", "B", "a2", "a"] {
            fs::write(dir.path().join(file), "").unwrap();
        }
        for folder in ["z", "Y10", "y9"] {
            fs::create_dir(dir.path().join(folder)).unwrap();
        }
        let entries = read_dir(dir.path()).unwrap();
        assert_eq!(
            names(&entries),
            ["y9", "Y10", "z", "a", "a2", "a10", "B", "c"]
        );
        assert!(entries[0].is_dir && !entries[3].is_dir);
    }

    #[test]
    fn git_is_left_out_as_a_folder_and_as_a_file() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join(".git")).unwrap();
        fs::write(dir.path().join(".gitignore"), "").unwrap();
        assert_eq!(names(&read_dir(dir.path()).unwrap()), [".gitignore"]);
        let linked = tempfile::tempdir().unwrap();
        fs::write(linked.path().join(".git"), "gitdir: elsewhere").unwrap();
        assert!(read_dir(linked.path()).unwrap().is_empty());
    }

    #[test]
    fn a_linked_folder_counts_as_a_folder() {
        let dir = tempfile::tempdir().unwrap();
        let target = tempfile::tempdir().unwrap();
        #[cfg(unix)]
        let linked = std::os::unix::fs::symlink(target.path(), dir.path().join("l")).is_ok();
        #[cfg(windows)]
        let linked = std::os::windows::fs::symlink_dir(target.path(), dir.path().join("l")).is_ok();
        if !linked {
            eprintln!("skipping: cannot create symlinks");
            return;
        }
        let entries = read_dir(dir.path()).unwrap();
        assert!(entries[0].is_dir && entries[0].is_symlink);
    }

    #[test]
    fn rows_follow_opening_and_folding() {
        let t = Tree::new("/r".into(), vec![]);
        assert!(t.rows().is_empty());
        assert_eq!(t.to_load(), [PathBuf::from("/r")]);
        let mut t = tree(vec![]);
        assert_eq!(shown(&t), ["src >", "README"]);
        assert_eq!(t.toggle(&r("src")), Some(r("src")));
        assert_eq!(shown(&t), ["src …", "README"]);
        load_src(&mut t);
        assert_eq!(shown(&t), ["src v", " src/deep >", " src/a.rs", "README"]);
        assert_eq!(t.toggle(&r("src")), None);
        assert_eq!(shown(&t), ["src >", "README"]);
        // Read again when it is opened again.
        assert_eq!(t.toggle(&r("src")), Some(r("src")));
    }

    #[test]
    fn a_folder_remembers_what_was_unfolded_in_it() {
        let mut t = tree(vec![]);
        t.toggle(&r("src"));
        load_src(&mut t);
        t.toggle(&r("src/deep"));
        t.set_dir(&r("src/deep"), Ok(vec![entry("x", false)]));
        t.toggle(&r("src"));
        assert_eq!(t.expanded(), [PathBuf::from("src/deep")]);
        assert_eq!(t.toggle(&r("src")), Some(r("src")));
        load_src(&mut t);
        assert_eq!(t.to_load(), [r("src/deep")]);
    }

    #[test]
    fn the_remembered_folders_are_opened_again() {
        let mut t = tree(vec!["src".into(), "src/deep".into(), "gone".into()]);
        assert_eq!(t.to_load(), [r("src")]);
        load_src(&mut t);
        assert_eq!(t.to_load(), [r("src/deep")]);
        t.set_dir(&r("src/deep"), Ok(vec![entry("x", false)]));
        assert!(t.to_load().is_empty());
        assert_eq!(
            shown(&t),
            [
                "src v",
                " src/deep v",
                "  src/deep/x",
                " src/a.rs",
                "README"
            ]
        );
        // One that isn't there now is kept for when it comes back.
        assert_eq!(t.expanded().len(), 3);
    }

    #[test]
    fn revealing_opens_every_folder_above() {
        let mut t = tree(vec![]);
        assert_eq!(t.reveal(&r("src/deep/x")), [r("src"), r("src/deep")]);
        load_src(&mut t);
        t.set_dir(&r("src/deep"), Ok(vec![entry("x", false)]));
        assert!(shown(&t).contains(&"  src/deep/x".to_string()));
        assert!(t.reveal(&r("src/deep/x")).is_empty());
        assert!(t.reveal(Path::new("/elsewhere/x")).is_empty());
        t.collapse_all();
        assert_eq!(shown(&t), ["src >", "README"]);
        assert!(t.expanded().is_empty());
    }

    #[test]
    fn an_unreadable_folder_gives_one_error_row() {
        let mut t = tree(vec![]);
        t.toggle(&r("src"));
        t.set_dir(&r("src"), Err(io::Error::other("no access")));
        assert_eq!(shown(&t), ["src v", " src !", "README"]);
        assert!(matches!(&t.rows()[1].kind, RowKind::Error(e) if e.contains("no access")));
        assert!(t.to_load().is_empty());
        let mut t = Tree::new("/r".into(), vec![]);
        t.set_dir(Path::new("/r"), Err(io::Error::other("no access")));
        assert_eq!(t.rows().len(), 1);
    }

    #[test]
    fn a_folder_that_has_left_its_parent_is_forgotten() {
        let mut t = tree(vec!["src".into()]);
        load_src(&mut t);
        t.set_dir(Path::new("/r"), Ok(vec![entry("README", false)]));
        assert_eq!(t.loaded_dirs(), [PathBuf::from("/r")]);
        assert_eq!(shown(&t), ["README"]);
        // Back again, it is read again and still unfolded.
        t.set_dir(Path::new("/r"), Ok(vec![entry("src", true)]));
        assert_eq!(t.to_load(), [r("src")]);
        // A listing for a folder that isn't unfolded is dropped.
        t.collapse_all();
        load_src(&mut t);
        assert_eq!(t.loaded_dirs(), [PathBuf::from("/r")]);
    }

    #[test]
    fn unfolding_follows_a_rename_and_ends_with_a_delete() {
        let mut t = tree(vec!["src".into(), "src/deep".into()]);
        load_src(&mut t);
        t.moved(&r("src"), &r("lib"));
        assert_eq!(
            t.expanded(),
            [PathBuf::from("lib"), PathBuf::from("lib").join("deep")]
        );
        t.removed(&r("lib"));
        assert!(t.expanded().is_empty());
    }

    #[test]
    fn a_huge_folder_builds_its_rows_quickly() {
        let entries: Vec<Entry> = (0..100_000)
            .map(|n| entry(&format!("file-{n:06}"), false))
            .collect();
        let mut t = Tree::new("/r".into(), vec![]);
        let started = Instant::now();
        t.set_dir(Path::new("/r"), Ok(entries));
        let took = started.elapsed().as_millis();
        assert_eq!(t.rows().len(), 100_000);
        let allowed = if cfg!(debug_assertions) { 1000 } else { 100 };
        assert!(took < allowed, "{took} ms");
    }
}
