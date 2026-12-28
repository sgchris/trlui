//! The file list of the chosen worktree, built in the background and kept up
//! to date.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gpui::{AppContext as _, Context, Entity, Subscription, Task};
use trlui_code::index::{self, FileIndex};
use trlui_code::watch::Changes;

use super::state::CodeState;

/// How often a first build hands over what it has.
const PROGRESS: Duration = Duration::from_millis(200);
/// The least pause between two walks.
const PAUSE: Duration = Duration::from_secs(2);
/// A change to one of these changes what is skipped.
const IGNORE_FILES: [&str; 2] = [".gitignore", ".ignore"];

pub struct Indexer {
    root: Option<PathBuf>,
    index: Arc<FileIndex>,
    building: bool,
    updating: bool,
    /// Build once more when the running build is done.
    again: bool,
    /// Goes up with every walk; an update begun before one is out of date.
    builds: u64,
    /// The pause after a walk, so that a storm of changes walks once more,
    /// not once each.
    cooling: Option<Task<()>>,
    /// Changes not yet taken in.
    changed: BTreeSet<PathBuf>,
    /// Set when another root is chosen; what runs for this one stops.
    cancel: Arc<AtomicBool>,
    progress: Option<Task<()>>,
    _observe: Subscription,
}

fn sorted(mut files: Vec<Box<str>>) -> FileIndex {
    files.sort_unstable();
    FileIndex { files }
}

impl Indexer {
    pub fn new(state: Entity<CodeState>, cx: &mut Context<Self>) -> Self {
        let observe = cx.observe(&state, |this, state, cx| {
            let root = state.read(cx).root().map(PathBuf::from);
            this.follow(root, cx);
        });
        let mut indexer = Self {
            root: None,
            index: Arc::default(),
            building: false,
            updating: false,
            again: false,
            builds: 0,
            cooling: None,
            changed: BTreeSet::new(),
            cancel: Arc::default(),
            progress: None,
            _observe: observe,
        };
        let root = state.read(cx).root().map(PathBuf::from);
        indexer.follow(root, cx);
        indexer
    }

    pub fn root(&self) -> Option<&PathBuf> {
        self.root.as_ref()
    }

    pub fn index(&self) -> &Arc<FileIndex> {
        &self.index
    }

    pub fn is_building(&self) -> bool {
        self.building
    }

    /// Stop whatever runs, such as before quitting.
    pub fn stop(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    /// How many walks have been started.
    #[cfg(test)]
    pub fn builds(&self) -> u64 {
        self.builds
    }

    fn follow(&mut self, root: Option<PathBuf>, cx: &mut Context<Self>) {
        if root == self.root {
            return;
        }
        self.stop();
        self.cancel = Arc::default();
        self.root = root;
        self.index = Arc::default();
        self.building = false;
        self.updating = false;
        self.again = false;
        self.cooling = None;
        self.changed.clear();
        self.progress = None;
        self.rebuild(cx);
        cx.notify();
    }

    /// Walk the whole worktree. The old list stays until the new one is there.
    pub fn rebuild(&mut self, cx: &mut Context<Self>) {
        let Some(root) = self.root.clone() else {
            return;
        };
        if self.building || self.cooling.is_some() {
            self.again = true;
            return;
        }
        self.building = true;
        self.builds += 1;
        // What changed before now will be found by the walk.
        self.changed.clear();
        self.again = false;
        let started = cx.background_executor().now();
        let cancel = self.cancel.clone();
        let found: Arc<Mutex<Vec<Box<str>>>> = Arc::default();
        let walked = {
            let (cancel, found) = (cancel.clone(), found.clone());
            cx.background_spawn(async move {
                index::build_into(&root, &cancel, &found);
                let files = std::mem::take(&mut *found.lock().unwrap_or_else(|e| e.into_inner()));
                sorted(files)
            })
        };
        // With nothing to show yet, show what has been found so far.
        if self.index.files.is_empty() {
            let found = found.clone();
            self.progress = Some(cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(PROGRESS).await;
                    let so_far = found.clone();
                    let so_far = cx
                        .background_spawn(async move {
                            sorted(so_far.lock().unwrap_or_else(|e| e.into_inner()).clone())
                        })
                        .await;
                    let went_on = this.update(cx, |this, cx| {
                        if this.building && !so_far.files.is_empty() {
                            this.index = Arc::new(so_far);
                            cx.notify();
                        }
                        this.building
                    });
                    if !went_on.unwrap_or(false) {
                        return;
                    }
                }
            }));
        }
        cx.spawn(async move |this, cx| {
            let index = walked.await;
            this.update(cx, |this, cx| {
                if !Arc::ptr_eq(&this.cancel, &cancel) {
                    return;
                }
                this.building = false;
                this.progress = None;
                this.index = Arc::new(index);
                let pause = cx.background_executor().now() - started;
                this.cool(PAUSE.max(pause * 5), cx);
                this.update_changed(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Walk again only after a while, if it is still asked for.
    fn cool(&mut self, pause: Duration, cx: &mut Context<Self>) {
        let pause = cx.background_executor().timer(pause);
        self.cooling = Some(cx.spawn(async move |this, cx| {
            pause.await;
            this.update(cx, |this, cx| {
                this.cooling = None;
                if this.again {
                    this.rebuild(cx);
                }
            })
            .ok();
        }));
    }

    /// Follow what the watcher saw.
    pub fn disk_changed(&mut self, changes: &Changes, cx: &mut Context<Self>) {
        if self.root.is_none() {
            return;
        }
        let skipped_changed = changes.files.iter().any(|path| {
            path.file_name()
                .is_some_and(|name| IGNORE_FILES.iter().any(|file| name == *file))
        });
        if changes.everything || skipped_changed {
            self.rebuild(cx);
            return;
        }
        self.changed.extend(changes.files.iter().cloned());
        self.update_changed(cx);
    }

    fn update_changed(&mut self, cx: &mut Context<Self>) {
        let Some(root) = self.root.clone() else {
            return;
        };
        if self.building || self.updating || self.changed.is_empty() {
            return;
        }
        self.updating = true;
        let changed = std::mem::take(&mut self.changed);
        let (old, cancel, builds) = (self.index.clone(), self.cancel.clone(), self.builds);
        let updated = {
            let cancel = cancel.clone();
            cx.background_spawn(async move {
                let mut index = (*old).clone();
                index::update(&mut index, &root, &changed, &cancel);
                (index.files != old.files).then_some(index)
            })
        };
        cx.spawn(async move |this, cx| {
            let index = updated.await;
            this.update(cx, |this, cx| {
                if !Arc::ptr_eq(&this.cancel, &cancel) {
                    return;
                }
                this.updating = false;
                // A rebuild started meanwhile knows better.
                if this.builds == builds
                    && let Some(index) = index
                {
                    this.index = Arc::new(index);
                    cx.notify();
                }
                this.update_changed(cx);
            })
            .ok();
        })
        .detach();
    }
}

impl Drop for Indexer {
    fn drop(&mut self) {
        self.stop();
    }
}
