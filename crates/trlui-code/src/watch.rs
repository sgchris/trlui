//! Watching the worktree for changes made by Claude, Git or anything else.

use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use notify::event::ModifyKind;
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};

/// What happened in one burst. All paths are inside the watched root, spelled as it was given.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Changes {
    /// Folders whose listing may differ.
    pub dirs: BTreeSet<PathBuf>,
    /// Paths that were written, created, renamed or removed.
    pub files: BTreeSet<PathBuf>,
    /// Events were lost: read everything again.
    pub everything: bool,
}

/// How long changes are gathered after the first of a burst.
const DEBOUNCE: Duration = Duration::from_millis(150);

impl Changes {
    fn is_empty(&self) -> bool {
        !self.everything && self.dirs.is_empty() && self.files.is_empty()
    }

    /// Take in one event. `real` is how the system may spell `root`.
    fn add(&mut self, root: &Path, real: &Path, event: notify::Result<Event>) {
        let event = match event {
            Ok(event) if !event.need_rescan() => event,
            _ => {
                self.everything = true;
                return;
            }
        };
        if matches!(event.kind, EventKind::Access(_)) {
            return;
        }
        // A write leaves the folder's listing as it was.
        let listing = !matches!(
            event.kind,
            EventKind::Modify(ModifyKind::Data(_) | ModifyKind::Metadata(_) | ModifyKind::Any)
        );
        for path in event.paths {
            let Ok(below) = path.strip_prefix(root).or_else(|_| path.strip_prefix(real)) else {
                continue;
            };
            if below.as_os_str().is_empty() {
                // The root itself was removed or renamed.
                self.everything |= listing;
                continue;
            }
            // Git writes there all the time, and the tree doesn't show it.
            if below.components().any(|c| c.as_os_str() == ".git") {
                continue;
            }
            let path = root.join(below);
            if listing && let Some(parent) = path.parent() {
                self.dirs.insert(parent.to_path_buf());
            }
            self.files.insert(path);
        }
    }
}

/// Gather each burst into one [`Changes`], until either end is dropped.
fn gather(
    root: PathBuf,
    events: mpsc::Receiver<notify::Result<Event>>,
    changes: smol::channel::Sender<Changes>,
) {
    let real = root.canonicalize().unwrap_or_else(|_| root.clone());
    while let Ok(first) = events.recv() {
        let mut burst = Changes::default();
        burst.add(&root, &real, first);
        let end = Instant::now() + DEBOUNCE;
        while let Some(left) = end.checked_duration_since(Instant::now()) {
            match events.recv_timeout(left) {
                Ok(next) => burst.add(&root, &real, next),
                Err(_) => break,
            }
        }
        if !burst.is_empty() && changes.send_blocking(burst).is_err() {
            break;
        }
    }
}

pub struct FolderWatcher {
    watcher: RecommendedWatcher,
    root: PathBuf,
    /// The folders watched besides the root, where watches are one folder each.
    watched: HashSet<PathBuf>,
}

impl FolderWatcher {
    /// Recursive on Windows and macOS; on Linux only the root until [`Self::set_dirs`].
    pub fn start(root: &Path) -> notify::Result<(Self, smol::channel::Receiver<Changes>)> {
        let (event, events) = mpsc::channel();
        let (change, changes) = smol::channel::unbounded();
        let mut watcher = notify::recommended_watcher(move |result| {
            // Nobody listens once the watcher is being dropped.
            event.send(result).ok();
        })?;
        // A recursive watch of `node_modules` runs inotify out of watches.
        let mode = if cfg!(target_os = "linux") {
            RecursiveMode::NonRecursive
        } else {
            RecursiveMode::Recursive
        };
        watcher.watch(root, mode)?;
        let root = root.to_path_buf();
        let gathered = root.clone();
        std::thread::Builder::new()
            .name("trlui-code-watch".into())
            .spawn(move || gather(gathered, events, change))
            .map_err(notify::Error::io)?;
        let watcher = Self {
            watcher,
            root,
            watched: HashSet::new(),
        };
        Ok((watcher, changes))
    }

    /// Linux watches these; elsewhere it does nothing.
    pub fn set_dirs(&mut self, dirs: Vec<PathBuf>) {
        if !cfg!(target_os = "linux") {
            return;
        }
        let dirs: HashSet<PathBuf> = dirs.into_iter().filter(|d| *d != self.root).collect();
        for gone in self.watched.difference(&dirs) {
            // Already dropped by the system if the folder was deleted.
            self.watcher.unwatch(gone).ok();
        }
        // Again for those watched before: one deleted and made anew has lost its watch.
        for dir in &dirs {
            if let Err(e) = self.watcher.watch(dir, RecursiveMode::NonRecursive) {
                tracing::warn!("can't watch {}: {e}", dir.display());
            }
        }
        self.watched = dirs;
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use notify::event::{CreateKind, DataChange};
    use smol::channel::Receiver;

    use super::*;

    fn started() -> (tempfile::TempDir, FolderWatcher, Receiver<Changes>) {
        let dir = tempfile::tempdir().unwrap();
        let (watcher, changes) = FolderWatcher::start(dir.path()).unwrap();
        // macOS reports what happened just before the watch began.
        std::thread::sleep(Duration::from_millis(200));
        (dir, watcher, changes)
    }

    /// Everything reported until it has been quiet for half a second.
    fn gather(changes: &Receiver<Changes>) -> Vec<Changes> {
        let mut all = Vec::new();
        let mut last = Instant::now();
        while last.elapsed() < Duration::from_millis(500) {
            match changes.try_recv() {
                Ok(next) => {
                    all.push(next);
                    last = Instant::now();
                }
                Err(_) => std::thread::sleep(Duration::from_millis(10)),
            }
        }
        all
    }

    fn seen(all: &[Changes], dir: &Path, file: &Path) -> bool {
        all.iter().any(|c| c.dirs.contains(dir)) && all.iter().any(|c| c.files.contains(file))
    }

    #[test]
    fn create_rename_and_delete_are_seen() {
        let (dir, _watcher, changes) = started();
        let root = dir.path();
        let (a, b) = (root.join("a"), root.join("b"));
        fs::write(&a, "1").unwrap();
        assert!(seen(&gather(&changes), root, &a));
        fs::rename(&a, &b).unwrap();
        let all = gather(&changes);
        assert!(seen(&all, root, &a) && seen(&all, root, &b));
        fs::remove_file(&b).unwrap();
        assert!(seen(&gather(&changes), root, &b));
    }

    #[test]
    fn a_change_arrives_within_half_a_second() {
        let (dir, _watcher, changes) = started();
        let started = Instant::now();
        fs::write(dir.path().join("a"), "1").unwrap();
        while changes.try_recv().is_err() {
            assert!(started.elapsed() < Duration::from_millis(500), "too slow");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn a_burst_gives_few_changes() {
        let (dir, _watcher, changes) = started();
        let started = Instant::now();
        for n in 0..500 {
            fs::write(dir.path().join(n.to_string()), "x").unwrap();
        }
        // One per 150 ms of writing, and one to spare.
        let allowed = started.elapsed().as_millis() / 150 + 2;
        let all = gather(&changes);
        assert!(!all.is_empty());
        assert!(all.len() as u128 <= allowed, "{} > {allowed}", all.len());
    }

    #[test]
    fn what_git_does_inside_dot_git_is_not_reported() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join(".git")).unwrap();
        let (_watcher, changes) = FolderWatcher::start(dir.path()).unwrap();
        std::thread::sleep(Duration::from_millis(200));
        gather(&changes);
        fs::write(dir.path().join(".git/index"), "x").unwrap();
        let all = gather(&changes);
        assert!(
            all.iter()
                .flat_map(|c| c.files.iter().chain(&c.dirs))
                .all(|p| !p.starts_with(dir.path().join(".git"))),
            "{all:?}"
        );
    }

    fn event(kind: EventKind, path: &str) -> notify::Result<Event> {
        Ok(Event::new(kind).add_path(path.into()))
    }

    fn gathered(events: Vec<notify::Result<Event>>) -> Changes {
        let mut changes = Changes::default();
        for event in events {
            changes.add(Path::new("/r"), Path::new("/r"), event);
        }
        changes
    }

    #[test]
    fn a_write_changes_the_file_and_not_the_listing() {
        let data = EventKind::Modify(ModifyKind::Data(DataChange::Content));
        let changes = gathered(vec![event(data, "/r/src/a")]);
        assert!(changes.dirs.is_empty());
        assert_eq!(changes.files.len(), 1);
        let changes = gathered(vec![event(EventKind::Create(CreateKind::File), "/r/src/a")]);
        assert_eq!(changes.dirs.into_iter().next(), Some("/r/src".into()));
    }

    #[test]
    fn lost_events_and_errors_ask_for_everything() {
        let rescan = Event::new(EventKind::Other).set_flag(notify::event::Flag::Rescan);
        assert!(gathered(vec![Ok(rescan)]).everything);
        assert!(gathered(vec![Err(notify::Error::generic("lost"))]).everything);
        // The root itself going.
        let gone = event(EventKind::Remove(notify::event::RemoveKind::Folder), "/r");
        assert!(gathered(vec![gone]).everything);
    }

    #[test]
    fn paths_are_spelled_as_the_root_was_given() {
        let mut changes = Changes::default();
        let data = EventKind::Modify(ModifyKind::Data(DataChange::Content));
        changes.add(
            Path::new("/given"),
            Path::new("/real"),
            event(data, "/real/a"),
        );
        changes.add(Path::new("/given"), Path::new("/real"), event(data, "/x/a"));
        assert_eq!(
            changes.files.into_iter().collect::<Vec<_>>(),
            [PathBuf::from("/given").join("a")]
        );
    }

    #[test]
    fn watched_folder_can_be_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        fs::create_dir_all(root.join("sub")).unwrap();
        fs::write(root.join("sub/a"), "a").unwrap();
        let (mut watcher, changes) = FolderWatcher::start(&root).unwrap();
        watcher.set_dirs(vec![root.clone(), root.join("sub")]);
        fs::remove_dir_all(&root).unwrap();
        assert!(!root.exists());
        // Gone for good, not waiting for the watcher to let go.
        fs::create_dir(&root).unwrap();
        fs::remove_dir(&root).unwrap();
        let all = gather(&changes);
        assert!(all.iter().any(|c| c.everything), "{all:?}");
    }

    #[test]
    fn a_watched_worktree_can_be_removed_by_git() {
        let dir = tempfile::tempdir().unwrap();
        let main = dir.path().join("main");
        let tree = dir.path().join("tree");
        fs::create_dir(&main).unwrap();
        let git = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
                .args(args)
                .current_dir(&main)
                .env("GIT_TERMINAL_PROMPT", "0")
                .output()
                .unwrap();
            assert!(out.status.success(), "git {args:?}: {out:?}");
        };
        git(&["init", "-q"]);
        git(&["commit", "-q", "--allow-empty", "-m", "one"]);
        git(&["worktree", "add", "-q", "../tree"]);
        fs::create_dir(tree.join("sub")).unwrap();
        fs::write(tree.join("sub/a"), "a").unwrap();
        let (mut watcher, _changes) = FolderWatcher::start(&tree).unwrap();
        watcher.set_dirs(vec![tree.clone(), tree.join("sub")]);
        git(&["worktree", "remove", "--force", "../tree"]);
        assert!(!tree.exists());
    }
}
