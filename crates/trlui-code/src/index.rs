//! The worktree's files by relative path, and fuzzy ranking over them.

use std::cmp::Reverse;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use ignore::{DirEntry, WalkBuilder, WalkState};
use nucleo_matcher::pattern::{AtomKind, CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};

/// Sorted by bytes.
#[derive(Debug, Clone, Default)]
pub struct FileIndex {
    /// Relative, `/` separated.
    pub files: Vec<Box<str>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Query<'a> {
    pub pattern: &'a str,
    pub line: Option<u32>,
    pub column: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    pub file: usize,
    pub score: u32,
    /// Character positions in the path, for bold.
    pub matched: Vec<u32>,
}

/// Above this many files, ranking is split over threads.
const PARALLEL: usize = 20_000;
/// How often a ranking looks whether it was cancelled.
const CHECKED: usize = 512;
/// How many files the walk gathers before handing them over.
const BATCH: usize = 256;

/// Added to a file whose name holds the whole pattern, or starts with it.
const IN_NAME: u32 = 48;
const NAME_START: u32 = 96;
const RECENT: u32 = 12;

pub(crate) fn walker(root: &Path) -> WalkBuilder {
    let mut walk = WalkBuilder::new(root);
    walk.hidden(false)
        .parents(false)
        // Also in a folder that isn't a repository.
        .require_git(false)
        .follow_links(false)
        .filter_entry(|entry| !is_skipped(entry));
    walk
}

/// `.git`, and another worktree of a repository that lies inside this one.
fn is_skipped(entry: &DirEntry) -> bool {
    if entry.file_name().eq_ignore_ascii_case(".git") {
        return true;
    }
    entry.depth() > 0
        && entry.file_type().is_some_and(|kind| kind.is_dir())
        && is_worktree(entry.path())
}

/// Its `.git` file points into a repository's `worktrees`; a submodule's
/// points into `modules`.
fn is_worktree(dir: &Path) -> bool {
    fs::read_to_string(dir.join(".git")).is_ok_and(|text| {
        text.strip_prefix("gitdir:").is_some_and(|git| {
            Path::new(git.trim())
                .parent()
                .and_then(Path::file_name)
                .is_some_and(|name| name == "worktrees")
        })
    })
}

/// The path below `root`, `/` separated; `None` outside it or when it isn't UTF-8.
fn relative(root: &Path, path: &Path) -> Option<String> {
    let below = path.strip_prefix(root).ok()?;
    let mut out = String::new();
    for part in below.components() {
        if !out.is_empty() {
            out.push('/');
        }
        out.push_str(part.as_os_str().to_str()?);
    }
    (!out.is_empty()).then_some(out)
}

/// A file, or a link to one.
fn is_file(entry: &DirEntry) -> bool {
    entry
        .file_type()
        .is_some_and(|kind| kind.is_file() || (kind.is_symlink() && entry.path().is_file()))
}

/// Walks with .gitignore rules, hidden files included, `.git` left out.
/// Stops when `cancel` is set.
pub fn build(root: &Path, cancel: &AtomicBool) -> FileIndex {
    let found = Mutex::new(Vec::new());
    build_into(root, cancel, &found);
    let mut files = found.into_inner().unwrap_or_else(|e| e.into_inner());
    files.sort_unstable();
    FileIndex { files }
}

/// What one thread of the walk found and hasn't handed over yet.
struct Batch<'a> {
    files: Vec<Box<str>>,
    found: &'a Mutex<Vec<Box<str>>>,
}

impl Batch<'_> {
    fn hand_over(&mut self) {
        lock(self.found).append(&mut self.files);
    }
}

impl Drop for Batch<'_> {
    fn drop(&mut self) {
        self.hand_over();
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// As [`build`], putting what is found in `found` as it goes, unsorted.
pub fn build_into(root: &Path, cancel: &AtomicBool, found: &Mutex<Vec<Box<str>>>) {
    walker(root).build_parallel().run(|| {
        let mut batch = Batch {
            files: Vec::new(),
            found,
        };
        Box::new(move |entry| {
            if cancel.load(Ordering::Relaxed) {
                return WalkState::Quit;
            }
            if let Ok(entry) = entry
                && is_file(&entry)
                && let Some(path) = relative(root, entry.path())
            {
                batch.files.push(path.into());
                if batch.files.len() >= BATCH {
                    batch.hand_over();
                }
            }
            WalkState::Continue
        })
    });
}

/// Where `prefix`'s files are in the sorted list; `prefix` ends with `/`.
fn under(files: &[Box<str>], prefix: &str) -> std::ops::Range<usize> {
    let start = files.partition_point(|f| &**f < prefix);
    let len = files[start..].partition_point(|f| f.starts_with(prefix));
    start..start + len
}

/// What a walk for changed paths has to look at.
struct Wanted {
    /// The changed paths.
    paths: HashSet<String>,
    /// The folders above them.
    above: HashSet<String>,
    /// Changed folders that are listed already: only their own files are read.
    known: HashSet<String>,
    /// The folders that hold listed files.
    listed: HashSet<String>,
}

impl Wanted {
    fn wants(&self, path: &str, is_dir: bool) -> bool {
        if self.paths.contains(path) || (is_dir && self.above.contains(path)) {
            return true;
        }
        let mut dir = path;
        let mut direct = true;
        while let Some((above, _)) = dir.rsplit_once('/') {
            if self.paths.contains(above) {
                if !self.known.contains(above) {
                    return true;
                }
                // A listed folder under it reports its own changes.
                return direct && !(is_dir && self.listed.contains(path));
            }
            (dir, direct) = (above, false);
        }
        false
    }
}

/// Add and remove what changed. `changed` holds absolute paths inside `root`.
pub fn update(
    index: &mut FileIndex,
    root: &Path,
    changed: &BTreeSet<PathBuf>,
    cancel: &AtomicBool,
) {
    let mut wanted = Wanted {
        paths: HashSet::new(),
        above: HashSet::new(),
        known: HashSet::new(),
        listed: HashSet::new(),
    };
    for path in &index.files {
        let mut dir: &str = path;
        while let Some((above, _)) = dir.rsplit_once('/') {
            if !wanted.listed.insert(above.to_string()) {
                break;
            }
            dir = above;
        }
    }
    let mut stale = vec![false; index.files.len()];
    let exact = |files: &[Box<str>], path: &str, stale: &mut [bool]| {
        if let Ok(at) = files.binary_search_by(|f| (**f).cmp(path)) {
            stale[at] = true;
        }
    };
    // Where case doesn't count, two changed paths that differ in nothing else
    // are one renamed: neither says what is still there under the other.
    let mut spellings: HashMap<String, usize> = HashMap::new();
    let fold = cfg!(any(windows, target_os = "macos"));
    if fold {
        for rel in changed.iter().filter_map(|path| relative(root, path)) {
            *spellings.entry(rel.to_lowercase()).or_default() += 1;
        }
    }
    for path in changed {
        let Some(rel) = relative(root, path) else {
            continue;
        };
        if rel.split('/').any(|part| part.eq_ignore_ascii_case(".git")) {
            continue;
        }
        let prefix = format!("{rel}/");
        exact(&index.files, &rel, &mut stale);
        let Ok(metadata) = fs::metadata(path) else {
            stale[under(&index.files, &prefix)].fill(true);
            continue;
        };
        let renamed = fold && spellings.get(&rel.to_lowercase()).is_some_and(|&n| n > 1);
        if metadata.is_dir() && wanted.listed.contains(&rel) && !renamed {
            wanted.known.insert(rel.clone());
            let range = under(&index.files, &prefix);
            let mut gone: HashMap<&str, bool> = HashMap::new();
            for at in range {
                match index.files[at][prefix.len()..].split_once('/') {
                    None => stale[at] = true,
                    Some((sub, _)) => {
                        stale[at] = *gone.entry(sub).or_insert_with(|| !path.join(sub).is_dir());
                    }
                }
            }
        } else {
            stale[under(&index.files, &prefix)].fill(true);
        }
        let mut dir = rel.as_str();
        while let Some((above, _)) = dir.rsplit_once('/') {
            wanted.above.insert(above.to_string());
            dir = above;
        }
        wanted.paths.insert(rel);
    }
    let mut found = Vec::new();
    if !wanted.paths.is_empty() {
        let (base, wanted) = (root.to_path_buf(), Arc::new(wanted));
        let mut walk = walker(root);
        walk.filter_entry(move |entry| {
            let is_dir = entry.file_type().is_some_and(|kind| kind.is_dir());
            !is_skipped(entry)
                && relative(&base, entry.path()).is_some_and(|p| wanted.wants(&p, is_dir))
        });
        for entry in walk.build() {
            if cancel.load(Ordering::Relaxed) {
                return;
            }
            if let Ok(entry) = entry
                && is_file(&entry)
                && let Some(path) = relative(root, entry.path())
            {
                found.push(path.into_boxed_str());
            }
        }
    }
    let mut stale = stale.into_iter();
    index.files.retain(|_| !stale.next().unwrap_or(false));
    index.files.append(&mut found);
    index.files.sort_unstable();
    index.files.dedup();
}

/// `main.rs:12:4`, `main.rs:12`, `:12`.
pub fn parse_query(text: &str) -> Query<'_> {
    /// The number at the end, and what is before its colon.
    fn number(text: &str) -> Option<(&str, u32)> {
        let (before, digits) = text.rsplit_once(':')?;
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        Some((before, digits.parse().unwrap_or(u32::MAX)))
    }
    // A colon just typed says nothing yet.
    let text = text.strip_suffix(':').unwrap_or(text);
    let mut query = Query {
        pattern: text,
        line: None,
        column: None,
    };
    if let Some((before, last)) = number(text) {
        match number(before) {
            Some((pattern, line)) => {
                query = Query {
                    pattern,
                    line: Some(line),
                    column: Some(last),
                };
            }
            None => {
                query = Query {
                    pattern: before,
                    line: Some(last),
                    column: None,
                };
            }
        }
    }
    query
}

/// One thread's share of a ranking.
struct Ranker<'a> {
    pattern: &'a Pattern,
    text: &'a str,
    recent: &'a HashSet<&'a str>,
    matcher: Matcher,
    buffer: Vec<char>,
}

fn name_of(path: &str) -> &str {
    path.rsplit_once('/').map_or(path, |(_, name)| name)
}

/// Without regard to case unless the pattern has capitals.
fn starts_with(name: &str, pattern: &str) -> bool {
    if pattern.chars().any(char::is_uppercase) {
        return name.starts_with(pattern);
    }
    let mut name = name.chars().flat_map(char::to_lowercase);
    pattern.chars().all(|c| name.next() == Some(c))
}

impl<'a> Ranker<'a> {
    fn new(pattern: &'a Pattern, text: &'a str, recent: &'a HashSet<&'a str>) -> Self {
        Self {
            pattern,
            text,
            recent,
            matcher: Matcher::new(Config::DEFAULT.match_paths()),
            buffer: Vec::new(),
        }
    }

    fn score(&mut self, path: &str) -> Option<u32> {
        let text = Utf32Str::new(path, &mut self.buffer);
        let mut score = self.pattern.score(text, &mut self.matcher)?;
        let name = name_of(path);
        if starts_with(name, self.text) {
            score += NAME_START;
        } else if self
            .pattern
            .score(Utf32Str::new(name, &mut self.buffer), &mut self.matcher)
            .is_some()
        {
            score += IN_NAME;
        }
        if self.recent.contains(path) {
            score += RECENT;
        }
        Some(score)
    }

    /// The letters to make bold: in the name if it holds them all.
    fn matched(&mut self, path: &str) -> Vec<u32> {
        let name = name_of(path);
        let mut matched = Vec::new();
        let text = Utf32Str::new(name, &mut self.buffer);
        if self
            .pattern
            .indices(text, &mut self.matcher, &mut matched)
            .is_some()
        {
            let folder = path[..path.len() - name.len()].chars().count() as u32;
            matched.iter_mut().for_each(|at| *at += folder);
        } else {
            matched.clear();
            let text = Utf32Str::new(path, &mut self.buffer);
            self.pattern.indices(text, &mut self.matcher, &mut matched);
        }
        matched.sort_unstable();
        matched.dedup();
        matched
    }

    /// The best of `files`, which start at `first` in the index, as
    /// (score, length, place).
    fn best(
        &mut self,
        files: &[Box<str>],
        first: usize,
        limit: usize,
        cancel: &AtomicBool,
    ) -> Option<Vec<(Reverse<u32>, usize, usize)>> {
        let mut found = Vec::new();
        for (i, path) in files.iter().enumerate() {
            if i % CHECKED == 0 && cancel.load(Ordering::Relaxed) {
                return None;
            }
            if let Some(score) = self.score(path) {
                found.push((Reverse(score), path.len(), first + i));
            }
        }
        keep_best(&mut found, limit);
        Some(found)
    }
}

fn keep_best(found: &mut Vec<(Reverse<u32>, usize, usize)>, limit: usize) {
    if found.len() > limit {
        found.select_nth_unstable(limit);
        found.truncate(limit);
    }
    found.sort_unstable();
}

fn pattern_of(text: &str) -> Pattern {
    Pattern::new(
        text,
        CaseMatching::Smart,
        Normalization::Smart,
        AtomKind::Fuzzy,
    )
}

/// Those of `recent` that match `pattern`, in their order: the place of each in
/// `recent` and the letters to make bold. Nothing for no pattern.
pub fn match_recent(pattern: &str, recent: &[String]) -> Vec<(usize, Vec<u32>)> {
    let text = pattern.trim().replace('\\', "/");
    if text.is_empty() {
        return Vec::new();
    }
    let pattern = pattern_of(&text);
    let none = HashSet::new();
    let mut ranker = Ranker::new(&pattern, &text, &none);
    recent
        .iter()
        .enumerate()
        .filter_map(|(at, path)| {
            ranker.score(path)?;
            Some((at, ranker.matched(path)))
        })
        .collect()
}

/// The best `limit` files for `pattern`, best first; `None` when cancelled.
/// With no pattern, the recent files that are in the index, latest first.
pub fn rank(
    index: &FileIndex,
    pattern: &str,
    recent: &[String],
    limit: usize,
    cancel: &AtomicBool,
) -> Option<Vec<Hit>> {
    if cancel.load(Ordering::Relaxed) {
        return None;
    }
    let text = pattern.trim().replace('\\', "/");
    if text.is_empty() {
        let hit = |path: &String| {
            let file = index.files.binary_search_by(|f| (**f).cmp(path.as_str()));
            Some(Hit {
                file: file.ok()?,
                score: 0,
                matched: Vec::new(),
            })
        };
        return Some(recent.iter().filter_map(hit).take(limit).collect());
    }
    let pattern = pattern_of(&text);
    let recent: HashSet<&str> = recent.iter().map(String::as_str).collect();
    let threads = if index.files.len() > PARALLEL {
        std::thread::available_parallelism().map_or(1, |n| n.get())
    } else {
        1
    };
    let share = index.files.len().div_ceil(threads).max(1);
    let mut found = if threads == 1 {
        Ranker::new(&pattern, &text, &recent).best(&index.files, 0, limit, cancel)?
    } else {
        let parts: Vec<_> = std::thread::scope(|scope| {
            let parts: Vec<_> = index
                .files
                .chunks(share)
                .enumerate()
                .map(|(n, files)| {
                    let (pattern, text, recent) = (&pattern, &text, &recent);
                    scope.spawn(move || {
                        Ranker::new(pattern, text, recent).best(files, n * share, limit, cancel)
                    })
                })
                .collect();
            parts.into_iter().map(|part| part.join()).collect()
        });
        let mut all = Vec::new();
        for part in parts {
            all.extend(part.unwrap_or_else(|e| std::panic::resume_unwind(e))?);
        }
        all
    };
    keep_best(&mut found, limit);
    let mut ranker = Ranker::new(&pattern, &text, &recent);
    Some(
        found
            .into_iter()
            .map(|(Reverse(score), _, file)| Hit {
                file,
                score,
                matched: ranker.matched(&index.files[file]),
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;

    fn query(pattern: &str, line: Option<u32>, column: Option<u32>) -> Query<'_> {
        Query {
            pattern,
            line,
            column,
        }
    }

    #[test]
    fn a_query_may_name_a_line_and_a_column() {
        for (text, expected) in [
            ("main.rs", query("main.rs", None, None)),
            ("a:12", query("a", Some(12), None)),
            ("a:12:4", query("a", Some(12), Some(4))),
            (":12", query("", Some(12), None)),
            (":12:", query("", Some(12), None)),
            ("a:", query("a", None, None)),
            (":", query("", None, None)),
            ("a:12:", query("a", Some(12), None)),
            (r"C:\x", query(r"C:\x", None, None)),
            ("a:b:3", query("a:b", Some(3), None)),
            ("a:99999999999", query("a", Some(u32::MAX), None)),
            ("", query("", None, None)),
        ] {
            assert_eq!(parse_query(text), expected, "{text:?}");
        }
    }

    fn write(root: &Path, path: &str, text: &str) {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    /// A folder that isn't a repository, with ignore files at two depths.
    fn tree() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(root, ".gitignore", "target/\n*.log\n");
        write(root, "a.rs", "");
        write(root, "a.log", "");
        write(root, ".env", "");
        write(root, ".git/config", "");
        write(root, "target/x.rs", "");
        write(root, "src/.gitignore", "gen.rs\n!keep.log\n");
        write(root, "src/gen.rs", "");
        write(root, "src/keep.log", "");
        write(root, "src/lib.rs", "");
        write(root, "src/.git", "gitdir: elsewhere");
        dir
    }

    fn built(root: &Path) -> Vec<String> {
        let index = build(root, &AtomicBool::new(false));
        index.files.iter().map(|f| f.to_string()).collect()
    }

    const TREE: [&str; 6] = [
        ".env",
        ".gitignore",
        "a.rs",
        "src/.gitignore",
        "src/keep.log",
        "src/lib.rs",
    ];

    #[test]
    fn ignore_rules_apply_and_hidden_files_are_in() {
        let dir = tree();
        assert_eq!(built(dir.path()), TREE);
    }

    #[test]
    fn a_cancelled_walk_stops() {
        let dir = tree();
        let index = build(dir.path(), &AtomicBool::new(true));
        assert!(index.files.is_empty());
    }

    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn a_folder_renamed_in_case_only_is_listed_once() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(root, "src/deep/x.rs", "");
        let mut index = build(root, &AtomicBool::new(false));
        fs::rename(root.join("src"), root.join("Src")).unwrap();
        let changed = [root.join("src"), root.join("Src")].into();
        update(&mut index, root, &changed, &AtomicBool::new(false));
        let files: Vec<&str> = index.files.iter().map(|f| &**f).collect();
        assert_eq!(files, ["Src/deep/x.rs"]);
    }

    #[test]
    fn what_changed_is_added_and_removed() {
        let dir = tree();
        let root = dir.path();
        let mut index = build(root, &AtomicBool::new(false));
        let mut apply = |changed: &[&str]| {
            let changed = changed.iter().map(|p| root.join(p)).collect();
            update(&mut index, root, &changed, &AtomicBool::new(false));
            index
                .files
                .iter()
                .map(|f| f.to_string())
                .collect::<Vec<_>>()
        };
        write(root, "new.rs", "");
        write(root, "new.log", "");
        write(root, "src/gen.rs", "again");
        write(root, "made/deep/b.rs", "");
        write(root, "target/y.rs", "");
        let after = apply(&["new.rs", "new.log", "src/gen.rs", "made", "target/y.rs"]);
        let mut expected: Vec<&str> = TREE.to_vec();
        expected.extend(["made/deep/b.rs", "new.rs"]);
        expected.sort();
        assert_eq!(after, expected);

        // A whole folder goes; a folder that is listed again loses what is gone.
        fs::remove_dir_all(root.join("made")).unwrap();
        fs::remove_file(root.join("src/lib.rs")).unwrap();
        write(root, "src/z.rs", "");
        let after = apply(&["made", "src"]);
        let mut expected: Vec<&str> = TREE.to_vec();
        expected.retain(|f| *f != "src/lib.rs");
        expected.extend(["new.rs", "src/z.rs"]);
        expected.sort();
        assert_eq!(after, expected);
    }

    fn index_of(files: &[&str]) -> FileIndex {
        let mut files: Vec<Box<str>> = files.iter().map(|&f| f.into()).collect();
        files.sort();
        FileIndex { files }
    }

    /// The files of this repository, and one `domain.rs`.
    fn repository() -> FileIndex {
        let mut files: Vec<&str> = include_str!("../tests/fixtures/repo_files.txt")
            .lines()
            .collect();
        files.push("crates/trlui-core/src/domain.rs");
        index_of(&files)
    }

    fn best<'a>(index: &'a FileIndex, pattern: &str, recent: &[String]) -> Vec<&'a str> {
        rank(index, pattern, recent, 12, &AtomicBool::new(false))
            .unwrap()
            .iter()
            .map(|hit| &*index.files[hit.file])
            .collect()
    }

    #[test]
    fn main_files_come_above_domain() {
        let index = repository();
        let found = best(&index, "main", &[]);
        let at = |path: &str| found.iter().position(|f| *f == path);
        let domain = at("crates/trlui-core/src/domain.rs").unwrap_or(found.len());
        for main in [
            "crates/trlui-app/src/main.rs",
            "crates/trlui-cli/src/main.rs",
        ] {
            assert!(at(main).unwrap() < domain, "{found:?}");
        }
    }

    #[test]
    fn the_wanted_file_of_this_repository_comes_first() {
        let index = repository();
        for (pattern, expected) in [
            ("sesscr", "crates/trlui-app/src/ui/sessions_screen.rs"),
            ("cargo.toml", "Cargo.toml"),
            ("treeview", "crates/trlui-app/src/code/tree_view.rs"),
            ("appstate", "crates/trlui-app/src/state/app_state.rs"),
            ("theme", "crates/trlui-app/src/theme.rs"),
            ("documents", "crates/trlui-app/src/code/documents.rs"),
            ("dbscreen", "crates/trlui-app/src/database/screen.rs"),
            ("code/state", "crates/trlui-app/src/code/state.rs"),
            ("headwatch", "crates/trlui-app/src/state/head_watcher.rs"),
            ("fsops", "crates/trlui-code/src/fs_ops.rs"),
            ("uistyle", ".claude/rules/ui-style.md"),
            ("CLAUDE", "CLAUDE.md"),
        ] {
            let found = best(&index, pattern, &[]);
            assert_eq!(found.first(), Some(&expected), "{pattern}: {found:?}");
        }
    }

    #[test]
    fn a_recent_file_wins_between_equals() {
        let index = index_of(&["a/view.rs", "b/view.rs"]);
        assert_eq!(best(&index, "view", &[])[0], "a/view.rs");
        let recent = ["b/view.rs".to_string()];
        assert_eq!(best(&index, "view", &recent)[0], "b/view.rs");
    }

    #[test]
    fn matching_recent_files_keep_their_order() {
        let recent = ["src/b_view.rs", "gone.rs", "view.rs"].map(str::to_string);
        let found = match_recent("view", &recent);
        let at: Vec<usize> = found.iter().map(|hit| hit.0).collect();
        assert_eq!(at, [0, 2]);
        // The letters to make bold, counted from the start of the path.
        assert_eq!(found[0].1, [6, 7, 8, 9]);
        assert!(match_recent("", &recent).is_empty());
        assert_eq!(match_recent("src\\view", &recent).len(), 1);
    }

    #[test]
    fn no_pattern_lists_the_recent_files() {
        let index = index_of(&["a", "b", "c"]);
        let recent = ["c".to_string(), "gone".to_string(), "a".to_string()];
        assert_eq!(best(&index, "", &recent), ["c", "a"]);
    }

    #[test]
    fn matched_letters_are_in_the_name_when_it_holds_them_all() {
        let index = index_of(&["ab/é_main.rs", "main/x.rs"]);
        let hits = rank(&index, "main", &[], 12, &AtomicBool::new(false)).unwrap();
        assert_eq!(&*index.files[hits[0].file], "ab/é_main.rs");
        // Counted in characters.
        assert_eq!(hits[0].matched, [5, 6, 7, 8]);
        // Only the path holds them: the letters are where they are.
        assert_eq!(hits[1].matched, [0, 1, 2, 3]);
    }

    #[test]
    fn a_backslash_is_a_separator() {
        let index = index_of(&["code/state.rs", "state.rs"]);
        assert_eq!(best(&index, r"code\state", &[]), ["code/state.rs"]);
    }

    fn many(count: usize) -> FileIndex {
        let files: Vec<Box<str>> = (0..count)
            .map(|n| {
                format!(
                    "pkg{}/module{}/sub{}/some_file_name_{n}.rs",
                    n % 37,
                    n % 411,
                    n % 7
                )
                .into()
            })
            .collect();
        FileIndex { files }
    }

    #[test]
    fn many_files_are_ranked_alike_in_parts() {
        let index = many(45_000);
        let found = best(&index, "name_44999", &[]);
        assert!(found[0].ends_with("_44999.rs"), "{found:?}");
    }

    #[test]
    fn a_cancelled_ranking_returns_at_once() {
        let index = many(100_000);
        let started = Instant::now();
        assert!(rank(&index, "sfn", &[], 12, &AtomicBool::new(true)).is_none());
        assert!(started.elapsed().as_millis() < 200);
    }

    #[test]
    #[ignore = "a benchmark; run in release"]
    fn bench_rank_100_000_paths() {
        let index = many(100_000);
        let recent = vec![index.files[7].to_string()];
        for pattern in ["s", "sfn", "module3file", "pkg1/sub2name99"] {
            let started = Instant::now();
            rank(&index, pattern, &recent, 12, &AtomicBool::new(false)).unwrap();
            let took = started.elapsed();
            println!("{pattern}: {took:?}");
            assert!(took.as_millis() < 50, "{pattern}: {took:?}");
        }
    }

    #[test]
    fn another_worktree_inside_is_left_out_and_a_submodule_is_not() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(root, "a", "");
        write(root, "wt/.git", "gitdir: C:/r/.git/worktrees/wt\n");
        write(root, "wt/b", "");
        write(root, "sub/.git", "gitdir: ../.git/modules/sub\n");
        write(root, "sub/c", "");
        assert_eq!(built(root), ["a", "sub/c"]);
        let mut index = build(root, &AtomicBool::new(false));
        let changed = [root.join("wt"), root.join("wt/b")].into();
        update(&mut index, root, &changed, &AtomicBool::new(false));
        assert_eq!(index.files.len(), 2);
    }
}
