//! Which worktree the tab works on, and what is remembered about each.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use gpui::{App, AppContext as _, Context, EventEmitter, Subscription, Task};
use trlui_code::store::{self, CodeConfig, Loaded, MAX_WORKTREES, WorktreeMemory};
use trlui_core::TrluiPaths;

use super::worktrees::{KnownWorktree, WorktreeSource};
use crate::shell::save::SaveSequencer;
use crate::shell::toast::{Toast, ToastKind};
use crate::theme::{EDITOR_FONT_MAX, EDITOR_FONT_MIN};
use super::themes;

#[derive(Debug, Clone)]
pub enum CodeEvent {
    /// Another worktree was chosen, or the chosen one came or went.
    WorktreeChanged,
    /// The list, or a name in it, changed.
    WorktreesChanged,
    Toast(Toast),
}

/// How long after the last change `code.json` is written.
const SAVE_DEBOUNCE: Duration = Duration::from_millis(500);
/// How long what is found on disk may still revise the choice made at the start.
const STARTUP: Duration = Duration::from_secs(10);

pub struct CodeState {
    paths: TrluiPaths,
    source: Rc<dyn WorktreeSource>,
    config: CodeConfig,
    /// False when `code.json` must be left as it is.
    writable: bool,
    worktrees: Vec<KnownWorktree>,
    /// The chosen worktree, as last listed. Kept after it has left the list.
    selected: Option<KnownWorktree>,
    /// The worktrees holding unsaved files, as last listed.
    held: Vec<KnownWorktree>,
    /// The choice was made here, not by the user, and may still be revised.
    tentative: bool,
    /// Changes made, and the last of them that is on disk.
    changed: u64,
    saved: u64,
    writer: Arc<Mutex<SaveSequencer>>,
    pending: Option<Task<()>>,
    save_error_shown: bool,
    _observe: Subscription,
    _startup: Task<()>,
}

impl EventEmitter<CodeEvent> for CodeState {}

impl CodeState {
    pub fn new(paths: TrluiPaths, source: Rc<dyn WorktreeSource>, cx: &mut Context<Self>) -> Self {
        let (config, writable, notice) = load(&paths);
        if let Some(message) = notice {
            // Whoever wants to hear this subscribes right after `new`.
            let this = cx.weak_entity();
            cx.defer(move |cx| {
                this.update(cx, |_, cx| cx.emit(error(message))).ok();
            });
        }
        let this = cx.weak_entity();
        let observe = source.observe(
            Box::new(move |cx| {
                this.update(cx, |s, cx| s.refresh(cx)).ok();
            }),
            cx,
        );
        let worktrees = source.worktrees(cx);
        let pause = cx.background_executor().timer(STARTUP);
        let startup = cx.spawn(async move |this, cx| {
            pause.await;
            this.update(cx, |s, _| s.tentative = false).ok();
        });
        let mut state = Self {
            paths,
            source,
            config,
            writable,
            worktrees,
            selected: None,
            held: Vec::new(),
            tentative: true,
            changed: 0,
            saved: 0,
            writer: Arc::default(),
            pending: None,
            save_error_shown: false,
            _observe: observe,
            _startup: startup,
        };
        state.selected = state.pick(cx);
        state
    }

    pub fn worktrees(&self) -> &[KnownWorktree] {
        &self.worktrees
    }

    /// The chosen worktree; see [`Self::is_gone`].
    pub fn selected(&self) -> Option<&KnownWorktree> {
        self.selected.as_ref()
    }

    /// The chosen worktree is no longer listed.
    pub fn is_gone(&self) -> bool {
        self.selected
            .as_ref()
            .is_some_and(|w| self.listed(&w.path).is_none())
    }

    /// The folder to work in; `None` when nothing is chosen or it can't be opened.
    pub fn root(&self) -> Option<&Path> {
        let path = &self.selected.as_ref()?.path;
        self.listed(path)
            .filter(|w| !w.missing)
            .map(|w| w.path.as_path())
    }

    /// These worktrees have unsaved files, so they stay within reach.
    pub fn hold(&mut self, unsaved: &HashSet<PathBuf>, cx: &mut Context<Self>) {
        self.held.retain(|w| unsaved.contains(&w.path));
        for worktree in &self.worktrees {
            if unsaved.contains(&worktree.path) && self.held.iter().all(|w| w.path != worktree.path)
            {
                self.held.push(worktree.clone());
            }
        }
        cx.notify();
    }

    /// The worktrees to choose from: those listed, and those that are gone but
    /// hold unsaved files.
    pub fn choices(&self) -> Vec<KnownWorktree> {
        let mut choices = self.worktrees.clone();
        for held in &self.held {
            if self.openable(Some(&held.path)).is_some() {
                continue;
            }
            let mut gone = held.clone();
            gone.missing = false;
            gone.tilde = format!("{} · Gone, has unsaved files", held.tilde).into();
            match choices.iter().position(|w| w.path == held.path) {
                Some(at) => choices[at] = gone,
                None => {
                    // Beside the others of its project.
                    let after = choices.iter().rposition(|w| w.project == gone.project);
                    choices.insert(after.map_or(choices.len(), |at| at + 1), gone);
                }
            }
        }
        choices
    }

    /// Ignores a path that can't be opened and holds nothing unsaved.
    pub fn select(&mut self, path: &Path, cx: &mut Context<Self>) {
        let openable = self.openable(Some(path));
        let remembered = openable.is_some();
        let Some(worktree) = openable.or_else(|| {
            let held = self.held.iter().find(|w| w.path == path)?;
            Some(self.listed(path).unwrap_or(held).clone())
        }) else {
            return;
        };
        let before = self.key();
        self.selected = Some(worktree);
        self.tentative = false;
        if remembered {
            self.config.worktree = Some(path.to_path_buf());
        }
        self.touch(path);
        self.changed(cx);
        self.announce(before, cx);
    }

    /// The tab is on screen, so its worktree is now the last one used.
    pub fn shown(&mut self, cx: &mut Context<Self>) {
        // Never used before: take what AI Sessions has selected now, not at the start.
        if self.config.worktree.is_none()
            && let Some(worktree) = self.pick(cx)
        {
            let before = self.key();
            self.selected = Some(worktree);
            self.announce(before, cx);
        }
        let Some(path) = self.root().map(Path::to_path_buf) else {
            return;
        };
        if self.config.worktree.as_ref() != Some(&path) {
            self.config.worktree = Some(path);
            self.changed(cx);
        }
    }

    pub fn memory(&self) -> Option<&WorktreeMemory> {
        let path = &self.selected.as_ref()?.path;
        self.config.worktrees.iter().find(|m| &m.path == path)
    }

    /// Change what is remembered about the chosen worktree.
    pub fn remember(&mut self, change: impl FnOnce(&mut WorktreeMemory), cx: &mut Context<Self>) {
        let Some(path) = self.selected.as_ref().map(|w| w.path.clone()) else {
            return;
        };
        change(self.touch(&path));
        self.changed(cx);
    }

    /// Change what is remembered about `path`, which need not be the chosen
    /// worktree. Does nothing when `change` leaves it as it was.
    pub fn remember_at(
        &mut self,
        path: &Path,
        change: impl FnOnce(&mut WorktreeMemory),
        cx: &mut Context<Self>,
    ) {
        let known = self.config.worktrees.iter().find(|m| m.path == path);
        let mut memory = known.cloned().unwrap_or_else(|| WorktreeMemory {
            path: path.to_path_buf(),
            ..Default::default()
        });
        let before = memory.clone();
        change(&mut memory);
        if memory != before {
            *self.touch(path) = memory;
            self.changed(cx);
        }
    }

    pub fn sidebar_width(&self) -> f32 {
        self.config.sidebar_width
    }

    pub fn set_sidebar_width(&mut self, width: f32, cx: &mut Context<Self>) {
        if self.config.sidebar_width != width {
            self.config.sidebar_width = width;
            self.changed(cx);
        }
    }

    pub fn wrap(&self) -> bool {
        self.config.wrap
    }

    pub fn toggle_wrap(&mut self, cx: &mut Context<Self>) {
        self.config.wrap = !self.config.wrap;
        self.changed(cx);
    }

    /// The editor's colour theme; `code.json` may hold anything.
    pub fn theme(&self) -> &'static str {
        themes::theme(&self.config.theme).id
    }

    pub fn set_theme(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.theme() != themes::theme(id).id {
            self.config.theme = themes::theme(id).id.to_string();
            self.changed(cx);
        }
    }

    /// Of the editor's text; `code.json` may hold anything.
    pub fn font_size(&self) -> f32 {
        let size = self.config.font_size.round();
        size.clamp(EDITOR_FONT_MIN, EDITOR_FONT_MAX)
    }

    /// Make the editor's text `step` pixels larger, or smaller.
    pub fn change_font_size(&mut self, step: f32, cx: &mut Context<Self>) {
        let size = (self.font_size() + step).clamp(EDITOR_FONT_MIN, EDITOR_FONT_MAX);
        if self.config.font_size != size {
            self.config.font_size = size;
            self.changed(cx);
        }
    }

    /// Save everything now, on this thread.
    pub fn flush_sync(&mut self) {
        if !self.writable || self.saved == self.changed {
            return;
        }
        self.pending = None;
        let generation = lock(&self.writer).next();
        // Waits for a write that is under way.
        let mut writer = lock(&self.writer);
        if writer.should_write(generation)
            && let Err(e) = store::save(&self.paths, &self.config)
        {
            tracing::error!(%e, "code.json save on quit failed");
            return;
        }
        self.saved = self.changed;
    }

    fn listed(&self, path: &Path) -> Option<&KnownWorktree> {
        self.worktrees.iter().find(|w| w.path == path)
    }

    fn openable(&self, path: Option<&Path>) -> Option<KnownWorktree> {
        self.listed(path?).filter(|w| !w.missing).cloned()
    }

    /// The last one used here, else the one of AI Sessions, else the first.
    fn pick(&self, cx: &App) -> Option<KnownWorktree> {
        self.openable(self.config.worktree.as_deref())
            .or_else(|| self.openable(self.source.current(cx).as_deref()))
            .or_else(|| self.worktrees.iter().find(|w| !w.missing).cloned())
    }

    /// What [`CodeEvent::WorktreeChanged`] is about.
    fn key(&self) -> (Option<PathBuf>, bool) {
        let path = self.selected.as_ref().map(|w| w.path.clone());
        (path, self.root().is_some())
    }

    fn announce(&mut self, before: (Option<PathBuf>, bool), cx: &mut Context<Self>) {
        if self.key() != before {
            cx.emit(CodeEvent::WorktreeChanged);
        }
        cx.notify();
    }

    /// Take over the list after AI Sessions may have changed it.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        let worktrees = self.source.worktrees(cx);
        if worktrees == self.worktrees {
            return;
        }
        let before = self.key();
        self.worktrees = worktrees;
        match self.selected.as_ref().map(|w| w.path.clone()) {
            None => self.selected = self.pick(cx),
            Some(path) => {
                if let Some(worktree) = self.listed(&path).cloned() {
                    // What is on disk is only known a moment after the start.
                    let other = (self.tentative && worktree.missing).then(|| self.pick(cx));
                    self.selected = Some(other.flatten().unwrap_or(worktree));
                }
            }
        }
        cx.emit(CodeEvent::WorktreesChanged);
        self.announce(before, cx);
    }

    /// The memory of `path`, moved to the front as the most recently used.
    fn touch(&mut self, path: &Path) -> &mut WorktreeMemory {
        let all = &mut self.config.worktrees;
        let memory = match all.iter().position(|m| m.path == path) {
            Some(at) => all.remove(at),
            None => WorktreeMemory {
                path: path.to_path_buf(),
                ..Default::default()
            },
        };
        all.insert(0, memory);
        all.truncate(MAX_WORKTREES);
        &mut all[0]
    }

    /// Save in 500 ms, replacing any pending save.
    fn changed(&mut self, cx: &mut Context<Self>) {
        if self.writable {
            self.changed += 1;
            let pause = cx.background_executor().timer(SAVE_DEBOUNCE);
            self.pending = Some(cx.spawn(async move |this, cx| {
                pause.await;
                this.update(cx, |s, cx| s.write(cx)).ok();
            }));
        }
        cx.notify();
    }

    fn write(&mut self, cx: &mut Context<Self>) {
        let generation = lock(&self.writer).next();
        let (paths, config) = (self.paths.clone(), self.config.clone());
        let (writer, changed) = (self.writer.clone(), self.changed);
        let written = cx.background_spawn(async move {
            let mut writer = lock(&writer);
            writer
                .should_write(generation)
                .then(|| store::save(&paths, &config))
        });
        cx.spawn(async move |this, cx| {
            let result = written.await;
            this.update(cx, |s, cx| match result {
                None => {}
                Some(Ok(())) => {
                    s.saved = s.saved.max(changed);
                    s.save_error_shown = false;
                }
                Some(Err(e)) => {
                    tracing::error!(%e, "code.json save failed");
                    if !std::mem::replace(&mut s.save_error_shown, true) {
                        cx.emit(error(format!("Couldn't save code.json: {e}")));
                    }
                }
            })
            .ok();
        })
        .detach();
    }
}

fn lock(writer: &Mutex<SaveSequencer>) -> MutexGuard<'_, SaveSequencer> {
    writer.lock().unwrap_or_else(|e| e.into_inner())
}

fn error(message: String) -> CodeEvent {
    CodeEvent::Toast(Toast {
        kind: ToastKind::Error,
        message: message.into(),
    })
}

/// The configuration, whether it may be written, and what to tell the user.
fn load(paths: &TrluiPaths) -> (CodeConfig, bool, Option<String>) {
    match store::load(paths) {
        Ok(Loaded::Ok(config)) => (config, true, None),
        Ok(Loaded::Recovered { backup }) => (
            CodeConfig::default(),
            true,
            Some(format!(
                "code.json was corrupt and was moved to {}. The Code tab started with nothing remembered.",
                backup.display()
            )),
        ),
        Ok(Loaded::Newer { found }) => (
            CodeConfig::default(),
            false,
            Some(format!(
                "code.json is version {found}, from a newer Trlui. The Code tab remembers nothing until you update."
            )),
        ),
        Err(e) => (
            CodeConfig::default(),
            false,
            Some(format!(
                "Couldn't read code.json: {e}. The Code tab won't write it."
            )),
        ),
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::fs;

    use gpui::{Entity, TestAppContext};

    use super::*;
    use crate::code::test_support::{FakeSource, worktree};

    struct Fixture {
        source: FakeSource,
        paths: TrluiPaths,
        _dir: tempfile::TempDir,
    }

    fn three() -> Vec<KnownWorktree> {
        vec![
            worktree("trlui", "master", "/a"),
            worktree("trlui", "editor", "/b"),
            worktree("shop", "main", "/c"),
        ]
    }

    fn fixture(cx: &mut TestAppContext, current: Option<&str>) -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        Fixture {
            source: FakeSource::new(three(), current, cx),
            paths: TrluiPaths::from_base(dir.path().join(".trlui")),
            _dir: dir,
        }
    }

    impl Fixture {
        fn open(&self, cx: &mut TestAppContext) -> Entity<CodeState> {
            let (paths, source) = (self.paths.clone(), Rc::new(self.source.clone()));
            let state = cx.update(|cx| cx.new(|cx| CodeState::new(paths, source, cx)));
            cx.run_until_parked();
            state
        }

        fn saved(&self) -> store::CodeConfig {
            match store::load(&self.paths).unwrap() {
                Loaded::Ok(config) => config,
                other => panic!("{other:?}"),
            }
        }
    }

    fn selected(state: &Entity<CodeState>, cx: &mut TestAppContext) -> Option<String> {
        state.read_with(cx, |s, _| {
            s.selected().map(|w| w.path.to_string_lossy().into_owned())
        })
    }

    fn root(state: &Entity<CodeState>, cx: &mut TestAppContext) -> Option<PathBuf> {
        state.read_with(cx, |s, _| s.root().map(Path::to_path_buf))
    }

    fn select(state: &Entity<CodeState>, path: &str, cx: &mut TestAppContext) {
        state.update(cx, |s, cx| s.select(Path::new(path), cx));
    }

    fn pass(cx: &mut TestAppContext) {
        cx.executor().advance_clock(Duration::from_millis(600));
        cx.run_until_parked();
    }

    #[gpui::test]
    fn the_first_start_opens_the_current_worktree(cx: &mut TestAppContext) {
        let f = fixture(cx, Some("/b"));
        let state = f.open(cx);
        assert_eq!(selected(&state, cx).as_deref(), Some("/b"));
        assert_eq!(root(&state, cx), Some("/b".into()));
    }

    #[gpui::test]
    fn with_nothing_current_the_first_that_exists(cx: &mut TestAppContext) {
        let f = fixture(cx, None);
        f.source.change(cx, |list| list[0].missing = true);
        let state = f.open(cx);
        assert_eq!(selected(&state, cx).as_deref(), Some("/b"));
    }

    #[gpui::test]
    fn later_starts_open_the_saved_worktree(cx: &mut TestAppContext) {
        let f = fixture(cx, Some("/a"));
        let state = f.open(cx);
        select(&state, "/c", cx);
        pass(cx);
        assert_eq!(f.saved().worktree, Some("/c".into()));
        let again = f.open(cx);
        assert_eq!(selected(&again, cx).as_deref(), Some("/c"));
    }

    #[gpui::test]
    fn showing_the_tab_makes_its_worktree_the_last_used(cx: &mut TestAppContext) {
        let f = fixture(cx, Some("/b"));
        let state = f.open(cx);
        pass(cx);
        assert!(!f.paths.base().join("code.json").exists());
        state.update(cx, |s, cx| s.shown(cx));
        pass(cx);
        assert_eq!(f.saved().worktree, Some("/b".into()));
    }

    #[gpui::test]
    fn a_saved_worktree_that_cannot_be_opened_is_passed_over(cx: &mut TestAppContext) {
        let f = fixture(cx, Some("/b"));
        let state = f.open(cx);
        select(&state, "/c", cx);
        pass(cx);
        // Missing.
        f.source.change(cx, |list| list[2].missing = true);
        let again = f.open(cx);
        assert_eq!(selected(&again, cx).as_deref(), Some("/b"));
        // No longer listed.
        f.source.change(cx, |list| {
            list.pop();
        });
        let again = f.open(cx);
        assert_eq!(selected(&again, cx).as_deref(), Some("/b"));
    }

    #[gpui::test]
    fn found_missing_just_after_the_start_it_is_passed_over(cx: &mut TestAppContext) {
        let f = fixture(cx, Some("/b"));
        let state = f.open(cx);
        // What is on disk is only known a moment after the start.
        f.source.change(cx, |list| list[1].missing = true);
        assert_eq!(selected(&state, cx).as_deref(), Some("/a"));
        // Once chosen by hand it stays.
        select(&state, "/c", cx);
        f.source.change(cx, |list| list[2].missing = true);
        assert_eq!(selected(&state, cx).as_deref(), Some("/c"));
        assert_eq!(root(&state, cx), None);
    }

    #[gpui::test]
    fn an_unlisted_or_missing_path_is_not_selected(cx: &mut TestAppContext) {
        let f = fixture(cx, Some("/a"));
        f.source.change(cx, |list| list[1].missing = true);
        let state = f.open(cx);
        for path in ["/nope", "/b"] {
            select(&state, path, cx);
            assert_eq!(selected(&state, cx).as_deref(), Some("/a"), "{path}");
        }
    }

    #[gpui::test]
    fn each_worktree_keeps_its_memory(cx: &mut TestAppContext) {
        let f = fixture(cx, Some("/a"));
        let state = f.open(cx);
        let expand = |state: &Entity<CodeState>, dir: &str, cx: &mut TestAppContext| {
            let dir = PathBuf::from(dir);
            state.update(cx, |s, cx| s.remember(|m| m.expanded = vec![dir], cx));
        };
        let expanded = |state: &Entity<CodeState>, cx: &mut TestAppContext| {
            state.read_with(cx, |s, _| s.memory().map(|m| m.expanded.clone()))
        };
        expand(&state, "one", cx);
        select(&state, "/c", cx);
        assert_eq!(expanded(&state, cx), Some(vec![]));
        expand(&state, "three", cx);
        select(&state, "/a", cx);
        assert_eq!(expanded(&state, cx), Some(vec!["one".into()]));
        pass(cx);
        // Most recently used first.
        let paths: Vec<_> = f.saved().worktrees.into_iter().map(|w| w.path).collect();
        assert_eq!(paths, [PathBuf::from("/a"), PathBuf::from("/c")]);
    }

    #[gpui::test]
    fn choosing_in_ai_sessions_later_does_not_switch(cx: &mut TestAppContext) {
        let f = fixture(cx, Some("/a"));
        let state = f.open(cx);
        state.update(cx, |s, cx| s.shown(cx));
        f.source.set_current(cx, "/c");
        state.update(cx, |s, cx| s.shown(cx));
        assert_eq!(selected(&state, cx).as_deref(), Some("/a"));
    }

    #[gpui::test]
    fn the_first_opening_takes_what_is_current_then(cx: &mut TestAppContext) {
        let f = fixture(cx, Some("/a"));
        let state = f.open(cx);
        // Chosen in AI Sessions after the start, before the tab was ever opened.
        f.source.set_current(cx, "/c");
        state.update(cx, |s, cx| s.shown(cx));
        assert_eq!(selected(&state, cx).as_deref(), Some("/c"));
        pass(cx);
        assert_eq!(f.saved().worktree, Some("/c".into()));
    }

    #[gpui::test]
    fn a_first_opening_after_a_while_takes_what_is_current_then(cx: &mut TestAppContext) {
        let f = fixture(cx, Some("/a"));
        let state = f.open(cx);
        cx.executor().advance_clock(Duration::from_secs(60));
        cx.run_until_parked();
        f.source.set_current(cx, "/c");
        state.update(cx, |s, cx| s.shown(cx));
        assert_eq!(selected(&state, cx).as_deref(), Some("/c"));
    }

    #[gpui::test]
    fn long_after_the_start_nothing_moves_the_choice(cx: &mut TestAppContext) {
        let f = fixture(cx, Some("/b"));
        let state = f.open(cx);
        cx.executor().advance_clock(Duration::from_secs(60));
        cx.run_until_parked();
        f.source.change(cx, |list| list[1].missing = true);
        assert_eq!(selected(&state, cx).as_deref(), Some("/b"));
        assert_eq!(root(&state, cx), None);
    }

    #[gpui::test]
    fn remembering_at_the_start_keeps_the_fallback(cx: &mut TestAppContext) {
        let f = fixture(cx, Some("/b"));
        let state = f.open(cx);
        // As the tree does when it restores itself.
        state.update(cx, |s, cx| {
            s.remember(|m| m.expanded = vec!["src".into()], cx)
        });
        f.source.change(cx, |list| list[1].missing = true);
        assert_eq!(selected(&state, cx).as_deref(), Some("/a"));
    }

    #[gpui::test]
    fn a_removed_worktree_keeps_its_name_and_memory_but_has_no_root(cx: &mut TestAppContext) {
        let f = fixture(cx, Some("/b"));
        let state = f.open(cx);
        state.update(cx, |s, cx| {
            s.remember(|m| m.expanded = vec!["src".into()], cx)
        });
        f.source.change(cx, |list| {
            list.remove(1);
        });
        assert!(state.read_with(cx, |s, _| s.is_gone()));
        assert_eq!(root(&state, cx), None);
        state.read_with(cx, |s, _| {
            assert_eq!(s.selected().unwrap().name, "editor");
            assert_eq!(s.memory().unwrap().expanded, [PathBuf::from("src")]);
            assert_eq!(s.worktrees().len(), 2);
        });
        // Added back, it is there again.
        f.source
            .change(cx, |list| list.push(worktree("trlui", "editor", "/b")));
        assert!(!state.read_with(cx, |s, _| s.is_gone()));
        assert_eq!(root(&state, cx), Some("/b".into()));
    }

    #[gpui::test]
    fn the_first_project_added_is_opened(cx: &mut TestAppContext) {
        let f = fixture(cx, None);
        f.source.change(cx, |list| list.clear());
        let state = f.open(cx);
        assert_eq!(selected(&state, cx), None);
        f.source.change(cx, |list| *list = three());
        assert_eq!(selected(&state, cx).as_deref(), Some("/a"));
    }

    #[gpui::test]
    fn changes_are_followed_and_announced_once(cx: &mut TestAppContext) {
        let f = fixture(cx, Some("/a"));
        let state = f.open(cx);
        let events = Rc::new(RefCell::new(Vec::new()));
        let seen = events.clone();
        cx.update(|cx| {
            cx.subscribe(&state, move |_, event: &CodeEvent, _| {
                seen.borrow_mut().push(format!("{event:?}"));
            })
            .detach();
        });
        // Told of a change when nothing did.
        f.source.change(cx, |_| {});
        assert!(events.borrow().is_empty());
        f.source.change(cx, |list| list[0].name = "fix".into());
        assert_eq!(*events.borrow(), ["WorktreesChanged"]);
        assert_eq!(
            state.read_with(cx, |s, _| s.selected().unwrap().name.clone()),
            "fix"
        );
        events.borrow_mut().clear();
        select(&state, "/c", cx);
        select(&state, "/c", cx);
        assert_eq!(*events.borrow(), ["WorktreeChanged"]);
    }

    #[gpui::test]
    fn wrapping_and_the_text_size_are_remembered(cx: &mut TestAppContext) {
        let f = fixture(cx, Some("/a"));
        let state = f.open(cx);
        state.update(cx, |s, cx| {
            s.toggle_wrap(cx);
            s.change_font_size(2.0, cx);
        });
        pass(cx);
        let again = f.open(cx);
        again.read_with(cx, |s, _| assert_eq!((s.wrap(), s.font_size()), (true, 15.0)));
    }

    #[gpui::test]
    fn the_theme_is_remembered_and_an_unknown_one_is_the_own(cx: &mut TestAppContext) {
        let f = fixture(cx, Some("/a"));
        fs::create_dir_all(f.paths.base()).unwrap();
        fs::write(f.paths.base().join("code.json"), r#"{"theme":"neon"}"#).unwrap();
        let state = f.open(cx);
        state.read_with(cx, |s, _| assert_eq!(s.theme(), "trlui"));
        state.update(cx, |s, cx| s.set_theme("gruvbox-light", cx));
        pass(cx);
        let again = f.open(cx);
        again.read_with(cx, |s, _| assert_eq!(s.theme(), "gruvbox-light"));
    }

    #[gpui::test]
    fn a_text_size_out_of_range_is_brought_in(cx: &mut TestAppContext) {
        let f = fixture(cx, Some("/a"));
        fs::create_dir_all(f.paths.base()).unwrap();
        fs::write(f.paths.base().join("code.json"), r#"{"font_size":400}"#).unwrap();
        let state = f.open(cx);
        state.read_with(cx, |s, _| assert_eq!(s.font_size(), 24.0));
    }

    #[gpui::test]
    fn writes_are_delayed_and_flushed(cx: &mut TestAppContext) {
        let f = fixture(cx, Some("/a"));
        let state = f.open(cx);
        state.update(cx, |s, cx| s.set_sidebar_width(300.0, cx));
        cx.run_until_parked();
        assert!(!f.paths.base().join("code.json").exists());
        pass(cx);
        assert_eq!(f.saved().sidebar_width, 300.0);
        state.update(cx, |s, cx| {
            s.set_sidebar_width(320.0, cx);
            s.flush_sync();
        });
        assert_eq!(f.saved().sidebar_width, 320.0);
    }

    fn toasts_of(
        f: &Fixture,
        cx: &mut TestAppContext,
    ) -> (Entity<CodeState>, Rc<RefCell<Vec<Toast>>>) {
        let (paths, source) = (f.paths.clone(), Rc::new(f.source.clone()));
        let toasts = Rc::new(RefCell::new(Vec::new()));
        let seen = toasts.clone();
        let state = cx.update(|cx| {
            let state = cx.new(|cx| CodeState::new(paths, source, cx));
            cx.subscribe(&state, move |_, event: &CodeEvent, _| {
                if let CodeEvent::Toast(toast) = event {
                    seen.borrow_mut().push(toast.clone());
                }
            })
            .detach();
            state
        });
        cx.run_until_parked();
        (state, toasts)
    }

    #[gpui::test]
    fn a_newer_file_is_never_written(cx: &mut TestAppContext) {
        let f = fixture(cx, Some("/a"));
        fs::create_dir_all(f.paths.base()).unwrap();
        let file = f.paths.base().join("code.json");
        fs::write(&file, r#"{"version":2}"#).unwrap();
        let (state, toasts) = toasts_of(&f, cx);
        assert_eq!(toasts.borrow().len(), 1);
        assert!(toasts.borrow()[0].message.contains("newer"));
        // The tab works for this run.
        select(&state, "/c", cx);
        assert_eq!(selected(&state, cx).as_deref(), Some("/c"));
        pass(cx);
        state.update(cx, |s, _| s.flush_sync());
        assert_eq!(fs::read_to_string(&file).unwrap(), r#"{"version":2}"#);
    }

    #[gpui::test]
    fn a_corrupt_file_is_reported(cx: &mut TestAppContext) {
        let f = fixture(cx, Some("/a"));
        fs::create_dir_all(f.paths.base()).unwrap();
        fs::write(f.paths.base().join("code.json"), "{ nope").unwrap();
        let (_state, toasts) = toasts_of(&f, cx);
        assert_eq!(toasts.borrow().len(), 1);
        assert_eq!(toasts.borrow()[0].kind, ToastKind::Error);
        assert!(toasts.borrow()[0].message.contains("corrupt"));
    }
}
