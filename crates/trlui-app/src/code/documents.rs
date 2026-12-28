//! The open files: a set of tabs for each worktree, saving and following the disk.
//! Everything that reads or changes an open file goes through here.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::{Component, Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    AnyWindowHandle, App, AppContext as _, Context, Entity, EventEmitter, SharedString,
    Subscription, Task, Window,
};
use gpui_component::input::{InputEvent, Position, Rope, RopeExt as _};
use trlui_code::complete::WordIndex;
use trlui_code::edit::{Indent, carry_offset, detect_indent};
use trlui_code::file::{self, Eol, FULL_LIMIT, LoadError, SaveError, TextFile};
use trlui_code::language::{Language, detect};
use trlui_code::store::{OpenFile, WorktreeMemory};
use trlui_code::watch::Changes;

use super::bars;
use super::close_dialog;
use super::completion::WordCompletion;
use super::document::{Content, DiskState, Document, Goal};
use super::editor;
use super::state::CodeState;
use crate::shell::UnfinishedWork;
use crate::shell::toast::{Toast, ToastKind};

/// How long after the last edit the words are collected again.
const INDEX_DELAY: Duration = Duration::from_millis(300);
/// How often, and how far apart, a new editor is looked at for its first layout.
const LAYOUT_LOOKS: u32 = 30;
const LAYOUT_PAUSE: Duration = Duration::from_millis(16);
/// How many closed files of a worktree can be opened again.
const CLOSED: usize = 20;
/// How many recent files of a worktree are remembered.
const RECENT: usize = 50;

#[derive(Debug, Clone)]
pub enum Close {
    One(PathBuf),
    Others(PathBuf),
    ToTheRight(PathBuf),
    Saved,
    All,
}

#[derive(Debug, Clone)]
pub enum DocumentsEvent {
    ActiveChanged,
    DirtyChanged,
    /// The text of an open file changed.
    Edited(PathBuf),
    // Nothing looks at it yet.
    Saved(#[allow(dead_code)] PathBuf),
    Toast(Toast),
}

/// The tabs of one worktree.
#[derive(Default)]
struct Tabs {
    order: Vec<PathBuf>,
    active: Option<PathBuf>,
    /// Most recently closed last.
    closed: Vec<(PathBuf, (usize, usize))>,
    /// Files shown, latest first.
    recent: Vec<PathBuf>,
}

/// What a background load found.
struct Loaded {
    result: Result<TextFile, LoadError>,
    real: Option<PathBuf>,
    language: &'static Language,
    large: bool,
    indent: Indent,
    words: WordIndex,
}

fn read(path: &Path) -> Loaded {
    let result = file::load(path);
    let first = match &result {
        Ok(file) => file.text.lines().next().unwrap_or_default(),
        Err(_) => "",
    };
    let language = detect(path, first);
    let large = result.as_ref().is_ok_and(|f| f.stamp.len > FULL_LIMIT);
    let (indent, words) = match &result {
        Ok(file) => (
            detect_indent(&file.text, language),
            if large {
                WordIndex::default()
            } else {
                WordIndex::of(&file.text)
            },
        ),
        Err(_) => (Indent::Spaces(4), WordIndex::default()),
    };
    let real = result.is_ok().then(|| path.canonicalize().ok()).flatten();
    Loaded {
        result,
        real,
        language,
        large,
        indent,
        words,
    }
}

/// The part of `old` to replace, and with what, to make it `new`. Neither end
/// of the part is inside a character or a CRLF pair.
fn middle<'a>(old: &str, new: &'a str) -> (Range<usize>, &'a str) {
    let (a, b) = (old.as_bytes(), new.as_bytes());
    let mut start = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    while !old.is_char_boundary(start) || old[..start].ends_with('\r') {
        start -= 1;
    }
    let most = a.len().min(b.len()) - start;
    let tails = a.iter().rev().zip(b.iter().rev());
    let mut end = tails.take(most).take_while(|(x, y)| x == y).count();
    while !old.is_char_boundary(old.len() - end) || old[old.len() - end..].starts_with('\n') {
        end -= 1;
    }
    (start..old.len() - end, &new[start..new.len() - end])
}

/// Without `.` and with the separators of this system.
fn normalized(path: &Path) -> PathBuf {
    path.components().collect()
}

/// A name of a path as the system compares it.
fn folded(name: &std::ffi::OsStr) -> String {
    let name = name.to_string_lossy();
    if cfg!(any(windows, target_os = "macos")) {
        name.to_lowercase()
    } else {
        name.into_owned()
    }
}

/// What is left of `path` below `dir`; empty when they are the same.
fn below(path: &Path, dir: &Path) -> Option<PathBuf> {
    let mut rest = path.components();
    for wanted in dir.components() {
        let found = rest.next()?;
        if folded(found.as_os_str()) != folded(wanted.as_os_str()) {
            return None;
        }
    }
    Some(rest.as_path().to_path_buf())
}

fn same(a: &Path, b: &Path) -> bool {
    below(a, b).is_some_and(|rest| rest.as_os_str().is_empty())
}

fn name_of(path: &Path) -> String {
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

fn toast(message: impl Into<SharedString>) -> DocumentsEvent {
    DocumentsEvent::Toast(Toast {
        kind: ToastKind::Error,
        message: message.into(),
    })
}

/// One toast for every file that wasn't saved.
fn not_saved(paths: &[PathBuf]) -> DocumentsEvent {
    let names: Vec<String> = paths.iter().map(|p| name_of(p)).collect();
    let they = if names.len() == 1 {
        "It is still unsaved."
    } else {
        "They are still unsaved."
    };
    toast(format!("Couldn't save {}. {they}", names.join(", ")))
}

fn failure(error: &LoadError) -> SharedString {
    let text = error.to_string();
    let mut chars = text.chars();
    let first = chars.next().map(char::to_uppercase);
    let text: String = first.into_iter().flatten().chain(chars).collect();
    text.into()
}

pub struct Documents {
    state: Entity<CodeState>,
    window: AnyWindowHandle,
    docs: HashMap<PathBuf, Entity<Document>>,
    sets: HashMap<PathBuf, Tabs>,
    /// The worktree whose tabs are shown.
    root: Option<PathBuf>,
    /// Worktrees found to be no longer on disk.
    gone: HashSet<PathBuf>,
    /// Focus this one's editor once it has loaded.
    focus_wanted: Option<PathBuf>,
    /// The worktree list as last seen, to know when to look at the disk again.
    listed: usize,
    _observe: Subscription,
}

impl EventEmitter<DocumentsEvent> for Documents {}

impl Documents {
    pub fn new(state: Entity<CodeState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let observe = cx.observe(&state, |this, _, cx| this.sync(cx));
        let mut documents = Self {
            state,
            window: window.window_handle(),
            docs: HashMap::new(),
            sets: HashMap::new(),
            root: None,
            gone: HashSet::new(),
            focus_wanted: None,
            listed: 0,
            _observe: observe,
        };
        documents.sync(cx);
        documents
    }

    fn tabs(&self) -> Option<&Tabs> {
        self.sets.get(self.root.as_ref()?)
    }

    /// As the tabs show them.
    pub fn order(&self) -> &[PathBuf] {
        self.tabs().map_or(&[], |t| &t.order)
    }

    /// The files of this worktree that were shown, latest first.
    pub fn recent(&self) -> &[PathBuf] {
        self.tabs().map_or(&[], |t| &t.recent)
    }

    /// The text of an open file, as its editor holds it.
    /// `path` is spelt as a listing of the worktree spells it, which is
    /// looked up at once however many files are asked about.
    pub fn text_of(&self, path: &Path, cx: &App) -> Option<String> {
        let editor = self.docs.get(path)?.read(cx).editor.as_ref()?;
        Some(editor.read(cx).value().to_string())
    }

    /// Whether the file's text is in an editor.
    pub fn is_loaded(&self, path: &Path, cx: &App) -> bool {
        let doc = self.docs.get(path);
        doc.is_some_and(|doc| doc.read(cx).editor.is_some())
    }

    /// The open files whose text isn't what is on disk, with that text.
    pub fn differing_texts(&self, cx: &App) -> HashMap<PathBuf, String> {
        self.order()
            .iter()
            .filter(|path| {
                self.docs.get(*path).is_some_and(|doc| {
                    let doc = doc.read(cx);
                    doc.dirty || doc.disk != DiskState::Same
                })
            })
            .filter_map(|path| Some((path.clone(), self.text_of(path, cx)?)))
            .collect()
    }

    pub fn active_path(&self) -> Option<&Path> {
        self.tabs()?.active.as_deref()
    }

    pub fn active(&self) -> Option<&Entity<Document>> {
        self.docs.get(self.active_path()?)
    }

    pub fn get(&self, path: &Path) -> Option<&Entity<Document>> {
        self.docs.get(&self.spelt(path)?)
    }

    /// The worktree whose tabs are shown.
    pub fn root(&self) -> Option<&Path> {
        self.root.as_deref()
    }

    pub fn is_root_gone(&self, root: &Path) -> bool {
        self.gone.contains(root)
    }

    /// The path under which the file at `path` is open.
    fn spelt(&self, path: &Path) -> Option<PathBuf> {
        if self.docs.contains_key(path) {
            return Some(path.to_path_buf());
        }
        let path = normalized(path);
        self.docs.keys().find(|open| same(open, &path)).cloned()
    }

    /// The worktree among whose tabs `path` is.
    fn root_of(&self, path: &Path) -> Option<PathBuf> {
        let mine = self.root.iter().chain(self.sets.keys());
        mine.into_iter()
            .find(|root| {
                self.sets
                    .get(*root)
                    .is_some_and(|t| t.order.iter().any(|p| p == path))
            })
            .cloned()
    }

    /// Follow the chosen worktree and what is known about it.
    fn sync(&mut self, cx: &mut Context<Self>) {
        let state = self.state.read(cx);
        let root = state.selected().map(|w| normalized(&w.path));
        let listed = state.worktrees().len() * 2 + usize::from(state.root().is_some());
        let looked = std::mem::replace(&mut self.listed, listed) != listed;
        if root == self.root {
            if looked {
                self.look_for_roots(cx);
            }
            return;
        }
        self.put_away(cx);
        self.root = root.clone();
        self.focus_wanted = None;
        if let Some(root) = root {
            if !self.sets.contains_key(&root) {
                self.restore(&root, cx);
            }
            if let Some(tabs) = self.sets.get(&root) {
                // Unsaved files may have changed while they were away.
                for path in tabs.order.clone() {
                    self.check(path, cx);
                }
                if let Some(active) = self.active_path().map(Path::to_path_buf) {
                    self.load(active, cx);
                }
            }
            self.look_for_roots(cx);
        }
        cx.emit(DocumentsEvent::ActiveChanged);
        cx.notify();
    }

    /// Leave the shown set: unsaved files stay as they are, the rest is let go.
    fn put_away(&mut self, cx: &mut Context<Self>) {
        let Some(root) = self.root.clone() else {
            return;
        };
        self.remember(&root, cx);
        let paths = self.sets.get(&root).map(|t| t.order.clone());
        for path in paths.unwrap_or_default() {
            if let Some(doc) = self.docs.get(&path) {
                doc.update(cx, |doc, cx| {
                    if !doc.dirty && doc.saving.is_none() {
                        doc.unload(cx);
                    }
                });
            }
        }
    }

    /// The tabs of `root` as they were last time.
    fn restore(&mut self, root: &Path, cx: &mut Context<Self>) {
        let state = self.state.read(cx);
        let memory = state.memory().cloned().unwrap_or_default();
        let mut tabs = Tabs::default();
        // `code.json` is read from disk: nothing in it leads outside.
        let inside = |path: &Path| {
            !path.as_os_str().is_empty()
                && path
                    .components()
                    .all(|part| matches!(part, Component::Normal(_)))
        };
        for open in memory.open.iter().filter(|open| inside(&open.path)) {
            let path = normalized(&root.join(&open.path));
            if tabs.order.contains(&path) {
                continue;
            }
            let position = (open.caret, open.scroll_line);
            self.docs
                .entry(path.clone())
                .or_insert_with(|| cx.new(|_| Document::new(path.clone(), position)));
            tabs.order.push(path);
        }
        let active = memory.active.filter(|a| inside(a));
        let active = active.map(|a| normalized(&root.join(a)));
        tabs.active = active
            .filter(|a| tabs.order.contains(a))
            .or_else(|| tabs.order.first().cloned());
        for recent in memory.recent.iter().filter(|p| inside(p)) {
            let path = normalized(&root.join(recent));
            if !tabs.recent.contains(&path) {
                tabs.recent.push(path);
            }
        }
        self.sets.insert(root.to_path_buf(), tabs);
    }

    /// Save what is open, where the carets are and which tab is shown.
    fn remember(&mut self, root: &Path, cx: &mut Context<Self>) {
        let Some(tabs) = self.sets.get(root) else {
            return;
        };
        let relative = |path: &Path| below(path, root);
        let open: Vec<OpenFile> = tabs
            .order
            .iter()
            .filter_map(|path| {
                let (caret, scroll_line) = self.docs.get(path)?.read(cx).current_position(cx);
                Some(OpenFile {
                    path: relative(path)?,
                    caret,
                    scroll_line,
                })
            })
            .collect();
        let active = tabs.active.as_deref().and_then(relative);
        let recent: Vec<PathBuf> = tabs.recent.iter().filter_map(|p| relative(p)).collect();
        let root = root.to_path_buf();
        self.state.update(cx, |state, cx| {
            state.remember_at(
                &root,
                |memory: &mut WorktreeMemory| {
                    memory.open = open;
                    memory.active = active;
                    memory.recent = recent;
                },
                cx,
            )
        });
    }

    /// Before quitting.
    pub fn remember_now(&mut self, cx: &mut Context<Self>) {
        if let Some(root) = self.root.clone() {
            self.remember(&root, cx);
        }
    }

    /// Note which worktrees are no longer on disk.
    fn look_for_roots(&mut self, cx: &mut Context<Self>) {
        let roots: Vec<PathBuf> = self.sets.keys().cloned().collect();
        let looked = cx.background_spawn(async move {
            roots
                .into_iter()
                .map(|root| {
                    let gone = !root.is_dir();
                    (root, gone)
                })
                .collect::<Vec<_>>()
        });
        cx.spawn(async move |this, cx| {
            let looked = looked.await;
            this.update(cx, |this, cx| {
                for (root, gone) in looked {
                    this.set_gone(root, gone, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn set_gone(&mut self, root: PathBuf, gone: bool, cx: &mut Context<Self>) {
        let changed = if gone {
            self.gone.insert(root)
        } else {
            self.gone.remove(&root)
        };
        if changed {
            cx.emit(DocumentsEvent::ActiveChanged);
            cx.notify();
        }
    }

    /// Show the file, opening a tab for it when it has none, and give its
    /// editor the focus.
    pub fn open(
        &mut self,
        path: PathBuf,
        at: Option<Position>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_with(path, at, true, window, cx);
    }

    /// As [`Self::open`]; the focus stays where it is unless `focus`.
    pub fn open_with(
        &mut self,
        path: PathBuf,
        at: Option<Position>,
        focus: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_tab(path, at.map(Goal::Place), focus, window, cx);
    }

    fn open_tab(
        &mut self,
        path: PathBuf,
        goal: Option<Goal>,
        focus: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(root) = self.root.clone() else {
            return;
        };
        let wanted = normalized(&path);
        let tabs = self.sets.entry(root).or_default();
        let found = tabs.order.iter().find(|open| {
            same(open, &wanted)
                || self
                    .docs
                    .get(*open)
                    .is_some_and(|d| d.read(cx).real.as_deref() == Some(&wanted))
        });
        let path = match found {
            Some(path) => path.clone(),
            None => {
                let after = tabs
                    .active
                    .as_ref()
                    .and_then(|a| tabs.order.iter().position(|p| p == a));
                let index = after.map_or(tabs.order.len(), |i| i + 1);
                tabs.order.insert(index, wanted.clone());
                self.docs
                    .entry(wanted.clone())
                    .or_insert_with(|| cx.new(|_| Document::new(wanted.clone(), (0, 0))));
                wanted
            }
        };
        if let Some(goal) = goal
            && let Some(doc) = self.docs.get(&path)
        {
            doc.update(cx, |doc, _| doc.go_to = Some(goal));
        }
        self.show(path, focus, window, cx);
    }

    /// As [`Self::open_with`], selecting `range`, in bytes of the text.
    pub fn open_selecting(
        &mut self,
        path: PathBuf,
        range: Range<usize>,
        focus: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_tab(path, Some(Goal::Select(range)), focus, window, cx);
    }

    /// Make `path`, which has a tab, the active one.
    fn show(&mut self, path: PathBuf, focus: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tabs) = self.root.as_ref().and_then(|r| self.sets.get_mut(r)) else {
            return;
        };
        tabs.active = Some(path.clone());
        tabs.recent.retain(|p| *p != path);
        tabs.recent.insert(0, path.clone());
        tabs.recent.truncate(RECENT);
        self.focus_wanted = focus.then(|| path.clone());
        let Some(doc) = self.docs.get(&path).cloned() else {
            return;
        };
        // It may be readable now.
        if matches!(doc.read(cx).content, Content::Failed(_)) {
            doc.update(cx, |doc, _| doc.content = Content::Idle);
        }
        if doc.read(cx).editor.is_some() {
            self.go_to(&doc, window, cx);
            self.restore_after_layout(&doc, cx);
            if focus {
                self.focus_active(window, cx);
            }
            self.check(path, cx);
        } else {
            self.load(path, cx);
        }
        self.remember_now(cx);
        cx.emit(DocumentsEvent::ActiveChanged);
        cx.notify();
    }

    pub fn activate(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(path) = self.spelt(path)
            && self.order().contains(&path)
        {
            self.show(path, true, window, cx);
        }
    }

    /// The next or previous tab, wrapping around.
    pub fn step(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let order = self.order();
        let Some(at) = order
            .iter()
            .position(|p| Some(p.as_path()) == self.active_path())
        else {
            return;
        };
        let next = if forward {
            at + 1
        } else {
            at + order.len() - 1
        };
        let path = order[next % order.len()].clone();
        self.show(path, true, window, cx);
    }

    pub fn move_tab(&mut self, from: usize, to: usize, cx: &mut Context<Self>) {
        let Some(tabs) = self.root.as_ref().and_then(|r| self.sets.get_mut(r)) else {
            return;
        };
        if from >= tabs.order.len() {
            return;
        }
        let path = tabs.order.remove(from);
        tabs.order.insert(to.min(tabs.order.len()), path);
        self.remember_now(cx);
        cx.notify();
    }

    /// Give the active editor the focus, now or once it has loaded.
    pub fn focus_active(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(doc) = self.active().cloned() else {
            return;
        };
        match doc.read(cx).editor.clone() {
            Some(editor) => {
                self.focus_wanted = None;
                editor.update(cx, |editor, cx| editor.focus(window, cx));
            }
            None => self.focus_wanted = self.active_path().map(Path::to_path_buf),
        }
    }

    /// Put the caret where it was asked for.
    fn go_to(&mut self, doc: &Entity<Document>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = doc.read(cx).editor.clone() else {
            return;
        };
        let Some(at) = doc.update(cx, |doc, _| doc.go_to.take()) else {
            return;
        };
        // Where to go wins over where it was.
        doc.update(cx, |doc, _| doc.restore_scroll = None);
        let focused = window.focused(cx);
        editor.update(cx, |editor, cx| match at {
            Goal::Place(at) => editor.set_cursor_position(at, window, cx),
            Goal::Select(range) => {
                let text = editor.text();
                let length = text.len();
                // The text may have changed since the range was found.
                let range = range.start.min(length)..range.end.min(length);
                // Setting a position scrolls to it, setting a range alone doesn't.
                let start = text.offset_to_position(range.start);
                editor.set_cursor_position(start, window, cx);
                editor.set_selected_range(range, cx);
            }
        });
        // Setting the position takes the focus, which may not be wanted.
        if self.focus_wanted.is_none()
            && let Some(focused) = focused
        {
            window.focus(&focused, cx);
        }
    }

    /// Read the file in the background, unless it is there or on its way.
    fn load(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let Some(doc) = self.docs.get(&path).cloned() else {
            return;
        };
        if !matches!(doc.read(cx).content, Content::Idle) {
            return;
        }
        doc.update(cx, |doc, cx| {
            doc.content = Content::Loading;
            cx.notify();
        });
        let reading = {
            let path = path.clone();
            cx.background_spawn(async move { read(&path) })
        };
        let revision = doc.read(cx).revision;
        let window = self.window;
        cx.spawn(async move |this, cx| {
            let loaded = reading.await;
            window
                .update(cx, |_, window, cx| {
                    this.update(cx, |this, cx| {
                        // Unless it was let go meanwhile: then another is on its way.
                        let renamed = doc.read(cx).path != path;
                        if renamed || doc.read(cx).revision == revision {
                            this.loaded(doc, path, loaded, window, cx)
                        }
                    })
                })
                .ok();
        })
        .detach();
    }

    fn loaded(
        &mut self,
        doc: Entity<Document>,
        path: PathBuf,
        loaded: Loaded,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let now = doc.read(cx).path.clone();
        // Closed, or opened again, meanwhile.
        if self.docs.get(&now) != Some(&doc) || doc.read(cx).content != Content::Loading {
            return;
        }
        if now != path {
            doc.update(cx, |doc, _| doc.content = Content::Idle);
            self.load(now, cx);
            return;
        }
        if self.merge(&doc, &path, loaded.real.as_deref(), window, cx) {
            return;
        }
        let file = match loaded.result {
            Ok(file) => file,
            Err(e) => {
                doc.update(cx, |doc, cx| {
                    doc.content = Content::Failed(failure(&e));
                    cx.notify();
                });
                cx.emit(DocumentsEvent::ActiveChanged);
                cx.notify();
                return;
            }
        };
        let (language, large, indent) = (loaded.language, loaded.large, loaded.indent);
        let editor = editor::new_state(language, large, indent, &file.text, window, cx);
        let completion = WordCompletion::new(cx.weak_entity(), doc.downgrade());
        let (caret, line) = doc.read(cx).position;
        editor.update(cx, |editor, cx| {
            let mut caret = caret.min(file.text.len());
            while !file.text.is_char_boundary(caret) {
                caret -= 1;
            }
            editor.set_selected_range(caret..caret, cx);
            editor.lsp_mut().completion_provider = Some(Rc::new(completion));
        });
        let changes = {
            let doc = doc.downgrade();
            cx.subscribe(&editor, move |this, _, event: &InputEvent, cx| {
                if let (InputEvent::Change, Some(doc)) = (event, doc.upgrade()) {
                    this.edited(&doc, cx);
                }
            })
        };
        // Caret moves and scrolling only notify.
        let moves = {
            let doc = doc.downgrade();
            cx.observe(&editor, move |this, _, cx| {
                if let Some(doc) = doc.upgrade() {
                    this.moved(&doc, cx);
                }
            })
        };
        doc.update(cx, |doc, cx| {
            doc.real = loaded.real;
            doc.language = language;
            doc.large = large;
            doc.indent = indent;
            doc.words = Arc::new(loaded.words);
            doc.eol = file.eol;
            doc.bom = file.bom;
            doc.saved = file.stamp;
            doc.saved_text = Rope::from(file.text.as_str());
            doc.editor = Some(editor);
            doc.content = Content::Ready;
            doc.restore_scroll = (line > 0).then_some(line);
            doc.dirty = false;
            doc.disk = DiskState::Same;
            doc.subscriptions = vec![changes, moves];
            cx.notify();
        });
        self.go_to(&doc, window, cx);
        self.restore_after_layout(&doc, cx);
        // One that finishes late stays behind.
        if self.focus_wanted.as_deref() == Some(&path) && self.active_path() == Some(&path) {
            self.focus_active(window, cx);
        }
        cx.emit(DocumentsEvent::ActiveChanged);
        cx.notify();
    }

    /// The file has a tab already, under another name: keep that one.
    fn merge(
        &mut self,
        doc: &Entity<Document>,
        path: &Path,
        real: Option<&Path>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let (Some(real), Some(root)) = (real, self.root_of(path)) else {
            return false;
        };
        let other = self.sets[&root].order.iter().find(|open| {
            open.as_path() != path
                && self.docs.get(*open).is_some_and(|other| {
                    other != doc && other.read(cx).real.as_deref() == Some(real)
                })
        });
        let Some(other) = other.cloned() else {
            return false;
        };
        let Some(tabs) = self.sets.get_mut(&root) else {
            return false;
        };
        tabs.order.retain(|p| p != path);
        let was_active = tabs.active.as_deref() == Some(path);
        if was_active {
            tabs.active = Some(other.clone());
        }
        self.docs.remove(path);
        let go_to = doc.update(cx, |doc, _| doc.go_to.take());
        if let Some(doc) = self.docs.get(&other) {
            doc.update(cx, |doc, _| doc.go_to = go_to);
        }
        if was_active && self.root.as_deref() == Some(&root) {
            let focus = self.focus_wanted.is_some();
            self.show(other, focus, window, cx);
        }
        cx.emit(DocumentsEvent::ActiveChanged);
        cx.notify();
        true
    }

    fn edited(&mut self, doc: &Entity<Document>, cx: &mut Context<Self>) {
        let changed = doc.update(cx, |doc, cx| doc.update_dirty(cx));
        if changed {
            cx.emit(DocumentsEvent::DirtyChanged);
            cx.notify();
        }
        cx.emit(DocumentsEvent::Edited(doc.read(cx).path.clone()));
        self.index(doc, cx);
    }

    /// Collect the words again, a moment after the last edit.
    fn index(&mut self, doc: &Entity<Document>, cx: &mut Context<Self>) {
        if doc.read(cx).large {
            return;
        }
        let pause = cx.background_executor().timer(INDEX_DELAY);
        let weak = doc.downgrade();
        let indexing = cx.spawn(async move |_, cx| {
            pause.await;
            let Ok(Some(text)) = weak.read_with(cx, |doc, cx| {
                doc.editor.as_ref().map(|e| e.read(cx).text().clone())
            }) else {
                return;
            };
            let words = cx
                .background_spawn(async move { WordIndex::of(&text.to_string()) })
                .await;
            weak.update(cx, |doc, _| doc.words = Arc::new(words)).ok();
        });
        doc.update(cx, |doc, _| doc.indexing = Some(indexing));
    }

    /// Scroll to the remembered line, once the editor knows how high one is.
    /// Says whether there is no more waiting to do.
    fn restore_scroll(&mut self, doc: &Entity<Document>, cx: &mut Context<Self>) -> bool {
        let (Some(editor), Some(line)) = (doc.read(cx).editor.clone(), doc.read(cx).restore_scroll)
        else {
            return true;
        };
        let Some(height) = editor.read(cx).line_height() else {
            return false;
        };
        doc.update(cx, |doc, _| doc.restore_scroll = None);
        let y = -f64::from(f32::from(height)) * line as f64;
        editor.update(cx, |editor, cx| editor.set_scroll_y_f64(y, cx));
        true
    }

    /// The first layout tells nobody, so look until it has happened. A file
    /// that isn't drawn is seen to when it is shown.
    fn restore_after_layout(&mut self, doc: &Entity<Document>, cx: &mut Context<Self>) {
        if doc.read(cx).restore_scroll.is_none() {
            return;
        }
        let doc = doc.downgrade();
        cx.spawn(async move |this, cx| {
            for _ in 0..LAYOUT_LOOKS {
                cx.background_executor().timer(LAYOUT_PAUSE).await;
                let done = this.update(cx, |this, cx| {
                    doc.upgrade()
                        .is_none_or(|doc| this.restore_scroll(&doc, cx))
                });
                if done.unwrap_or(true) {
                    return;
                }
            }
        })
        .detach();
    }

    fn moved(&mut self, doc: &Entity<Document>, cx: &mut Context<Self>) {
        let Some(editor) = doc.read(cx).editor.clone() else {
            return;
        };
        if doc.read(cx).restore_scroll.is_some() {
            self.restore_scroll(doc, cx);
            return;
        }
        let selections = editor.read(cx).selections();
        if doc.read(cx).selections == selections {
            doc.update(cx, |doc, cx| doc.position = doc.current_position(cx));
            return;
        }
        // Counted here, once, not each time the status bar is drawn.
        let text = editor.read(cx).text();
        let selected = selections
            .iter()
            .map(|(range, _)| text.slice(range.clone()).chars().count())
            .sum();
        doc.update(cx, |doc, cx| {
            doc.position = doc.current_position(cx);
            doc.selections = selections;
            doc.selected = selected;
        });
        cx.notify();
    }

    /// Look at the file on disk and follow what happened to it.
    fn check(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let Some(doc) = self.docs.get(&path).cloned() else {
            return;
        };
        if doc.read(cx).editor.is_none() {
            // It may be readable now.
            if matches!(doc.read(cx).content, Content::Failed(_))
                && self.active_path() == Some(&path)
            {
                doc.update(cx, |doc, _| doc.content = Content::Idle);
                self.load(path, cx);
            }
            return;
        }
        // While it is being written, what is on disk says nothing.
        if let Some(saving) = doc.read(cx).saving.clone() {
            cx.spawn(async move |this, cx| {
                saving.recv().await.ok();
                this.update(cx, |this, cx| this.check(path, cx)).ok();
            })
            .detach();
            return;
        }
        let revision = doc.read(cx).revision;
        let reading = {
            let path = path.clone();
            cx.background_spawn(async move { file::load(&path) })
        };
        let window = self.window;
        cx.spawn(async move |this, cx| {
            let found = reading.await;
            window
                .update(cx, |_, window, cx| {
                    this.update(cx, |this, cx| {
                        if this.docs.get(&path) != Some(&doc) {
                            return;
                        }
                        if doc.read(cx).revision != revision || doc.read(cx).saving.is_some() {
                            this.check(path, cx);
                        } else {
                            this.found(&doc, found, window, cx);
                        }
                    })
                })
                .ok();
        })
        .detach();
    }

    /// The disk has answered a check.
    fn found(
        &mut self,
        doc: &Entity<Document>,
        found: Result<TextFile, LoadError>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (dirty, saved, path) = {
            let doc = doc.read(cx);
            (doc.dirty, doc.saved, doc.path.clone())
        };
        match found {
            Ok(file) if file.stamp == saved => self.set_disk(doc, DiskState::Same, None, cx),
            Ok(file) if !dirty && (file.stamp.len > FULL_LIMIT) != doc.read(cx).large => {
                // Colours and words go by size, so it is opened afresh.
                doc.update(cx, |doc, cx| {
                    doc.unload(cx);
                    cx.notify();
                });
                self.load(path, cx);
            }
            Ok(file) if !dirty => self.replace(doc, file, window, cx),
            Ok(file) => self.set_disk(doc, DiskState::Changed, Some(file), cx),
            Err(LoadError::Missing) if dirty => self.set_disk(doc, DiskState::Deleted, None, cx),
            Err(LoadError::Missing) => self.remove(&[path], false, window, cx),
            Err(e @ (LoadError::NotText | LoadError::TooLarge(_))) => {
                if dirty {
                    self.set_disk(doc, DiskState::Changed, None, cx);
                } else {
                    doc.update(cx, |doc, cx| {
                        doc.unload(cx);
                        doc.content = Content::Failed(failure(&e));
                        cx.notify();
                    });
                    cx.emit(DocumentsEvent::ActiveChanged);
                    cx.notify();
                }
            }
            // Held by another program for a moment, or the like.
            Err(LoadError::Io(e)) => tracing::warn!(%e, "can't look at {}", path.display()),
        }
    }

    fn set_disk(
        &mut self,
        doc: &Entity<Document>,
        disk: DiskState,
        theirs: Option<TextFile>,
        cx: &mut Context<Self>,
    ) {
        let changed = doc.update(cx, |doc, cx| {
            let changed = doc.disk != disk;
            doc.disk = disk;
            doc.theirs = theirs;
            if disk != DiskState::Changed {
                doc.refused = false;
            }
            cx.notify();
            changed
        });
        if changed {
            cx.notify();
        }
    }

    /// Show what is on disk now, keeping the caret and the scroll on their
    /// lines. Undo goes back to the earlier text.
    fn replace(
        &mut self,
        doc: &Entity<Document>,
        file: TextFile,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(editor) = doc.read(cx).editor.clone() else {
            return;
        };
        let (caret, line) = doc.read(cx).current_position(cx);
        let old = editor.read(cx).text().to_string();
        let line_start: usize = old.split_inclusive('\n').take(line).map(str::len).sum();
        let caret = carry_offset(&old, &file.text, caret);
        let line_start = carry_offset(&old, &file.text, line_start);
        let line = file.text[..line_start].matches('\n').count();
        doc.update(cx, |doc, cx| {
            // Set first, so that the change it sends finds the file clean.
            doc.saved_text = Rope::from(file.text.as_str());
            doc.saved = file.stamp;
            doc.was_crlf = file.eol == Eol::Mixed && (doc.was_crlf || doc.eol == Eol::Crlf);
            doc.eol = file.eol;
            doc.bom = file.bom;
            doc.disk = DiskState::Same;
            doc.theirs = None;
            doc.refused = false;
            doc.dirty = false;
            doc.revision += 1;
            doc.restore_scroll = Some(line);
            cx.notify();
        });
        // Only what differs, so that undo doesn't keep both texts whole.
        let (range, with) = middle(&old, &file.text);
        let with = with.to_string();
        editor.update(cx, |editor, cx| {
            editor.begin_undo_group();
            editor.set_selected_range(range, cx);
            editor.replace(with, window, cx);
            editor.set_selected_range(caret..caret, cx);
            editor.end_undo_group();
        });
        cx.emit(DocumentsEvent::DirtyChanged);
        cx.notify();
    }

    /// Take what is on disk, giving up the unsaved text.
    pub fn reload(&mut self, path: &Path, cx: &mut Context<Self>) {
        let Some(doc) = self.get(path).cloned() else {
            return;
        };
        let path = doc.read(cx).path.clone();
        if let Some(saving) = doc.read(cx).saving.clone() {
            cx.spawn(async move |this, cx| {
                saving.recv().await.ok();
                this.update(cx, |this, cx| this.reload(&path, cx)).ok();
            })
            .detach();
            return;
        }
        let revision = doc.read(cx).revision;
        let reading = {
            let path = path.clone();
            cx.background_spawn(async move { file::load(&path) })
        };
        let window = self.window;
        cx.spawn(async move |this, cx| {
            let found = reading.await;
            window
                .update(cx, |_, window, cx| {
                    this.update(cx, |this, cx| {
                        if this.docs.get(&path) != Some(&doc) {
                            return;
                        }
                        if doc.read(cx).revision != revision || doc.read(cx).saving.is_some() {
                            return this.reload(&path, cx);
                        }
                        match found {
                            Ok(file) => this.replace(&doc, file, window, cx),
                            Err(e) => this.found(&doc, Err(e), window, cx),
                        }
                    })
                })
                .ok();
        })
        .detach();
    }

    /// The user has seen the change and keeps their text: the next save may
    /// write over it.
    pub fn keep_mine(&mut self, path: &Path, cx: &mut Context<Self>) {
        let Some(doc) = self.get(path).cloned() else {
            return;
        };
        doc.update(cx, |doc, cx| {
            if let Some(theirs) = doc.theirs.take() {
                doc.saved = theirs.stamp;
                doc.saved_text = Rope::from(theirs.text.as_str());
                doc.revision += 1;
            }
            doc.disk = DiskState::Same;
            doc.refused = false;
            doc.update_dirty(cx);
            cx.notify();
        });
        cx.emit(DocumentsEvent::DirtyChanged);
        cx.notify();
    }

    /// True once the file holds what the editor held. `force` writes over a
    /// change on disk and brings a deleted file back.
    pub fn save(&mut self, path: &Path, force: bool, cx: &mut Context<Self>) -> Task<bool> {
        self.save_one(path, force, false, cx)
    }

    /// `quiet` leaves telling about a failure to the caller.
    fn save_one(
        &mut self,
        path: &Path,
        force: bool,
        quiet: bool,
        cx: &mut Context<Self>,
    ) -> Task<bool> {
        let Some(doc) = self.get(path).cloned() else {
            return Task::ready(true);
        };
        let path = doc.read(cx).path.clone();
        let Some(editor) = doc.read(cx).editor.clone() else {
            return Task::ready(true);
        };
        if let Some(saving) = doc.read(cx).saving.clone() {
            return cx.spawn(async move |this, cx| {
                saving.recv().await.ok();
                match this.update(cx, |this, cx| this.save_one(&path, force, quiet, cx)) {
                    Ok(save) => save.await,
                    Err(_) => false,
                }
            });
        }
        if !doc.read(cx).dirty && !force {
            return Task::ready(true);
        }
        let Some(root) = self.root_of(&path) else {
            return Task::ready(true);
        };
        // A copy of the rope is cheap; its text is made in the background.
        let text = editor.read(cx).text().clone();
        // Forced, it writes over what the user has been told about, no more.
        let (eol, was_crlf, bom, expected, absent) = {
            let doc = doc.read(cx);
            let expected = match (force, doc.disk, &doc.theirs) {
                (true, DiskState::Changed, Some(theirs)) => Some(theirs.stamp),
                (true, DiskState::Changed, None) | (true, DiskState::Deleted, _) => None,
                _ => Some(doc.saved),
            };
            let absent = force && doc.disk == DiskState::Deleted;
            (doc.eol, doc.was_crlf, doc.bom, expected, absent)
        };
        let (done, saving) = smol::channel::bounded::<()>(1);
        doc.update(cx, |doc, _| doc.saving = Some(saving));
        let writing = {
            let (path, root, text) = (path.clone(), root.clone(), text.clone());
            cx.background_spawn(async move {
                // A deleted worktree's folder is never made again.
                if !root.is_dir() {
                    return None;
                }
                // Made again since the user was told it was deleted.
                if absent && std::fs::symlink_metadata(&path).is_ok() {
                    return Some(Err(SaveError::ChangedOnDisk));
                }
                let text = text.to_string();
                // Undone to before the change that mixed them, the text is
                // CRLF again.
                let eol = match eol {
                    Eol::Mixed if was_crlf && !text.contains('\r') => Eol::Crlf,
                    eol => eol,
                };
                // Saving anyway brings the file's folder back too.
                if force
                    && let Some(dir) = path.parent()
                    && dir.starts_with(&root)
                    && let Err(e) = std::fs::create_dir_all(dir)
                {
                    return Some(Err(SaveError::Io(e)));
                }
                Some(file::save(&path, &text, eol, bom, expected.as_ref()))
            })
        };
        cx.spawn(async move |this, cx| {
            let written = writing.await;
            let saved = this.update(cx, |this, cx| {
                doc.update(cx, |doc, _| doc.saving = None);
                drop(done);
                this.written(&doc, root, text, written, quiet, cx)
            });
            saved.unwrap_or(false)
        })
    }

    fn written(
        &mut self,
        doc: &Entity<Document>,
        root: PathBuf,
        text: Rope,
        written: Option<Result<file::Stamp, SaveError>>,
        quiet: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let path = doc.read(cx).path.clone();
        match written {
            None => {
                self.set_gone(root, true, cx);
                false
            }
            Some(Ok(stamp)) => {
                doc.update(cx, |doc, cx| {
                    doc.saved = stamp;
                    doc.saved_text = text;
                    doc.disk = DiskState::Same;
                    doc.theirs = None;
                    doc.refused = false;
                    doc.revision += 1;
                    // More may have been typed while it was written.
                    doc.update_dirty(cx);
                    cx.notify();
                });
                cx.emit(DocumentsEvent::Saved(path));
                cx.emit(DocumentsEvent::DirtyChanged);
                cx.notify();
                true
            }
            Some(Err(SaveError::ChangedOnDisk)) => {
                doc.update(cx, |doc, cx| {
                    doc.disk = DiskState::Changed;
                    doc.refused = true;
                    cx.notify();
                });
                cx.notify();
                // To have what is there at hand.
                self.check(path, cx);
                false
            }
            Some(Err(SaveError::Missing)) => {
                self.set_disk(doc, DiskState::Deleted, None, cx);
                false
            }
            Some(Err(SaveError::Io(e))) => {
                tracing::error!(%e, "save failed");
                if !quiet {
                    cx.emit(toast(format!("Couldn't save {}: {e}", name_of(&path))));
                }
                false
            }
        }
    }

    /// Save every unsaved file, of every worktree. One toast names those that
    /// weren't saved.
    pub fn save_all(&mut self, cx: &mut Context<Self>) -> Task<bool> {
        let saves: Vec<(PathBuf, Task<bool>)> = self
            .dirty_paths(cx)
            .into_iter()
            .map(|path| {
                let save = self.save_one(&path, false, true, cx);
                (path, save)
            })
            .collect();
        cx.spawn(async move |this, cx| {
            let mut failed = Vec::new();
            for (path, save) in saves {
                if !save.await {
                    failed.push(path);
                }
            }
            if failed.is_empty() {
                return true;
            }
            this.update(cx, |_, cx| cx.emit(not_saved(&failed))).ok();
            false
        })
    }

    /// Every unsaved file, those of hidden worktrees too.
    pub fn dirty_paths(&self, cx: &App) -> Vec<PathBuf> {
        let mut roots: Vec<&PathBuf> = self.sets.keys().collect();
        roots.sort();
        // The shown one first.
        roots.sort_by_key(|root| Some(*root) != self.root.as_ref());
        let mut out: Vec<PathBuf> = Vec::new();
        for path in roots.iter().flat_map(|root| &self.sets[*root].order) {
            let dirty = self.docs.get(path).is_some_and(|d| d.read(cx).dirty);
            if dirty && !out.contains(path) {
                out.push(path.clone());
            }
        }
        out
    }

    /// The worktrees with unsaved files.
    pub fn dirty_roots(&self, cx: &App) -> HashSet<PathBuf> {
        let dirty = |path: &PathBuf| self.docs.get(path).is_some_and(|d| d.read(cx).dirty);
        self.sets
            .iter()
            .filter(|(_, tabs)| tabs.order.iter().any(dirty))
            .map(|(root, _)| root.clone())
            .collect()
    }

    /// Names of the unsaved files at or below `path`.
    pub fn unsaved_in(&self, path: &Path, cx: &App) -> Vec<String> {
        self.dirty_paths(cx)
            .iter()
            .filter(|p| below(p, path).is_some())
            .map(|p| name_of(p))
            .collect()
    }

    pub fn unfinished_work(&self, cx: &App) -> Vec<UnfinishedWork> {
        let count = self.dirty_paths(cx).len();
        if count == 0 {
            return Vec::new();
        }
        let text = if count == 1 {
            "1 file has unsaved changes".to_string()
        } else {
            format!("{count} files have unsaved changes")
        };
        vec![UnfinishedWork {
            text,
            warning: Some("Unsaved changes will be lost.".into()),
        }]
    }

    /// Done when the saves under way are. Nothing is saved by itself.
    pub fn finish_saving(&self, cx: &mut Context<Self>) -> Task<()> {
        let saving: Vec<_> = self
            .docs
            .values()
            .filter_map(|d| d.read(cx).saving.clone())
            .collect();
        cx.background_spawn(async move {
            for save in saving {
                save.recv().await.ok();
            }
        })
    }

    /// Close tabs of the shown set, asking once when any of them is unsaved.
    pub fn close(&mut self, which: Close, window: &mut Window, cx: &mut Context<Self>) {
        let order = self.order().to_vec();
        let at = |path: &Path| {
            self.spelt(path)
                .and_then(|p| order.iter().position(|o| *o == p))
        };
        let targets: Vec<PathBuf> = match &which {
            Close::One(path) => at(path).map(|i| order[i].clone()).into_iter().collect(),
            Close::Others(path) => match at(path) {
                Some(keep) => order
                    .iter()
                    .filter(|p| **p != order[keep])
                    .cloned()
                    .collect(),
                None => Vec::new(),
            },
            Close::ToTheRight(path) => at(path).map_or_else(Vec::new, |i| order[i + 1..].to_vec()),
            Close::Saved => order
                .iter()
                .filter(|p| self.docs.get(*p).is_some_and(|d| !d.read(cx).dirty))
                .cloned()
                .collect(),
            Close::All => order.clone(),
        };
        let dirty: Vec<PathBuf> = targets
            .iter()
            .filter(|p| self.docs.get(*p).is_some_and(|d| d.read(cx).dirty))
            .cloned()
            .collect();
        if dirty.is_empty() {
            self.remove(&targets, true, window, cx);
            return;
        }
        let names: Vec<String> = dirty.iter().map(|p| name_of(p)).collect();
        let (save, discard) = (cx.weak_entity(), cx.weak_entity());
        if self.root.as_ref().is_some_and(|r| self.gone.contains(r)) {
            let discard_all = move |window: &mut Window, cx: &mut App| {
                discard
                    .update(cx, |this, cx| this.remove(&targets, true, window, cx))
                    .ok();
            };
            bars::ask_discard(&names.join(", "), discard_all, window, cx);
            return;
        }
        let (all, named) = (targets.clone(), dirty.clone());
        close_dialog::open(
            &names,
            move |window, cx| {
                save.update(cx, |this, cx| {
                    this.save_and_close(all.clone(), dirty.clone(), window, cx)
                })
                .ok();
            },
            move |window, cx| {
                discard
                    .update(cx, |this, cx| {
                        // One that was edited after the question stays.
                        let unasked = |p: &PathBuf| {
                            !named.contains(p) && this.docs.get(p).is_some_and(|d| d.read(cx).dirty)
                        };
                        let closing: Vec<PathBuf> =
                            targets.iter().filter(|p| !unasked(p)).cloned().collect();
                        this.remove(&closing, true, window, cx);
                    })
                    .ok();
            },
            window,
            cx,
        );
    }

    /// Save `dirty`, then close `targets`, all but what couldn't be saved.
    pub(super) fn save_and_close(
        &mut self,
        targets: Vec<PathBuf>,
        dirty: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let saves: Vec<(PathBuf, Task<bool>)> = dirty
            .into_iter()
            .map(|path| {
                let save = self.save_one(&path, false, true, cx);
                (path, save)
            })
            .collect();
        let window = window.window_handle();
        cx.spawn(async move |this, cx| {
            let mut kept = Vec::new();
            for (path, save) in saves {
                if !save.await {
                    kept.push(path);
                }
            }
            window
                .update(cx, |_, window, cx| {
                    this.update(cx, |this, cx| {
                        if !kept.is_empty() {
                            cx.emit(not_saved(&kept));
                        }
                        // Typing goes on while the files are written.
                        let edited =
                            |p: &PathBuf| this.docs.get(p).is_some_and(|d| d.read(cx).dirty);
                        let closing: Vec<PathBuf> = targets
                            .into_iter()
                            .filter(|p| !kept.contains(p) && !edited(p))
                            .collect();
                        this.remove(&closing, true, window, cx);
                    })
                })
                .ok();
        })
        .detach();
    }

    /// Take the tabs away. `closed` ones can be opened again.
    fn remove(
        &mut self,
        paths: &[PathBuf],
        closed: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if paths.is_empty() {
            return;
        }
        let positions: HashMap<&PathBuf, (usize, usize)> = paths
            .iter()
            .filter_map(|p| Some((p, self.docs.get(p)?.read(cx).current_position(cx))))
            .collect();
        let focused = self
            .active()
            .and_then(|d| d.read(cx).editor.clone())
            .is_some_and(|editor| {
                gpui::Focusable::focus_handle(editor.read(cx), cx).contains_focused(window, cx)
            });
        let before = self.active_path().map(Path::to_path_buf);
        for tabs in self.sets.values_mut() {
            if let Some(active) = &tabs.active
                && paths.contains(active)
                && let Some(at) = tabs.order.iter().position(|p| p == active)
            {
                // The nearest one staying, on the right and else on the left.
                let stays = |p: &&PathBuf| !paths.contains(*p);
                let next = tabs.order[at..].iter().find(stays);
                tabs.active = next
                    .or_else(|| tabs.order[..at].iter().rev().find(stays))
                    .cloned();
            }
            for path in paths {
                if !tabs.order.contains(path) {
                    continue;
                }
                tabs.order.retain(|p| p != path);
                if closed && let Some(position) = positions.get(path) {
                    tabs.closed.retain(|(p, _)| p != path);
                    tabs.closed.push((path.clone(), *position));
                    if tabs.closed.len() > CLOSED {
                        tabs.closed.remove(0);
                    }
                }
            }
        }
        for path in paths {
            if self.sets.values().all(|t| !t.order.contains(path)) {
                self.docs.remove(path);
            }
        }
        let active = self.active_path().map(Path::to_path_buf);
        if active != before
            && let Some(active) = active
        {
            self.show(active, focused, window, cx);
        }
        self.remember_now(cx);
        cx.emit(DocumentsEvent::ActiveChanged);
        cx.emit(DocumentsEvent::DirtyChanged);
        cx.notify();
    }

    /// Open the last closed file of this worktree, where it was left.
    pub fn reopen_closed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        loop {
            let Some(root) = self.root.clone() else {
                return;
            };
            let Some(tabs) = self.sets.get_mut(&root) else {
                return;
            };
            let Some((path, position)) = tabs.closed.pop() else {
                return;
            };
            if tabs.order.contains(&path) {
                continue;
            }
            self.docs
                .entry(path.clone())
                .or_insert_with(|| cx.new(|_| Document::new(path.clone(), position)));
            self.open(path, None, window, cx);
            return;
        }
    }

    /// A file or folder was renamed here: its open files follow.
    pub fn renamed(&mut self, from: &Path, to: &Path, cx: &mut Context<Self>) {
        let moves: Vec<(PathBuf, PathBuf)> = self
            .docs
            .keys()
            .filter_map(|path| {
                let rest = below(path, from)?;
                let new = if rest.as_os_str().is_empty() {
                    normalized(to)
                } else {
                    normalized(&to.join(rest))
                };
                Some((path.clone(), new))
            })
            .collect();
        // Recent files that are no longer open move too.
        for tabs in self.sets.values_mut() {
            for path in tabs
                .recent
                .iter_mut()
                .filter(|p| !self.docs.contains_key(*p))
            {
                if let Some(rest) = below(path, from) {
                    *path = if rest.as_os_str().is_empty() {
                        normalized(to)
                    } else {
                        normalized(&to.join(rest))
                    };
                }
            }
        }
        for (old, new) in moves {
            // A tab left at the new name, such as one of a deleted file.
            if new != old
                && let Some(there) = self.docs.get(&new)
            {
                // Its unsaved text is not given up: the renamed file keeps its
                // old tab, which then says that it is gone.
                if there.read(cx).dirty {
                    self.check(old, cx);
                    continue;
                }
                self.docs.remove(&new);
                for tabs in self.sets.values_mut() {
                    tabs.order.retain(|p| *p != new);
                }
            }
            let Some(doc) = self.docs.remove(&old) else {
                continue;
            };
            let language = detect(&new, "");
            doc.update(cx, |doc, cx| {
                doc.path = new.clone();
                doc.real = None;
                doc.revision += 1;
                // The watcher may have found it missing at the old name.
                doc.disk = DiskState::Same;
                doc.theirs = None;
                doc.refused = false;
                if language != doc.language {
                    doc.language = language;
                    if let Some(editor) = &doc.editor {
                        editor::set_language(editor, language, doc.large, cx);
                    }
                }
                cx.notify();
            });
            self.docs.insert(new.clone(), doc);
            self.check(new.clone(), cx);
            let swap = |path: &mut PathBuf| {
                if *path == old {
                    path.clone_from(&new);
                }
            };
            for tabs in self.sets.values_mut() {
                tabs.order.iter_mut().for_each(swap);
                tabs.active.iter_mut().for_each(swap);
                tabs.closed.iter_mut().for_each(|(path, _)| swap(path));
                tabs.recent.iter_mut().for_each(swap);
            }
        }
        self.remember_now(cx);
        cx.emit(DocumentsEvent::ActiveChanged);
        cx.notify();
    }

    /// A file or folder was deleted here: clean files close, others say so.
    pub fn removed(&mut self, path: &Path, cx: &mut Context<Self>) {
        for tabs in self.sets.values_mut() {
            tabs.recent.retain(|p| below(p, path).is_none());
        }
        let changes = Changes {
            files: [path.to_path_buf()].into(),
            ..Default::default()
        };
        self.disk_changed(&changes, cx);
        // Those that never loaded have nothing to compare: just drop them.
        let idle: Vec<PathBuf> = self
            .docs
            .iter()
            .filter(|(p, d)| below(p, path).is_some() && d.read(cx).editor.is_none())
            .map(|(p, _)| p.clone())
            .collect();
        let window = self.window;
        cx.spawn(async move |this, cx| {
            window
                .update(cx, |_, window, cx| {
                    this.update(cx, |this, cx| this.remove(&idle, false, window, cx))
                })
                .ok();
        })
        .detach();
    }

    /// Something changed on disk: look at the open files it may concern.
    pub fn disk_changed(&mut self, changes: &Changes, cx: &mut Context<Self>) {
        // Folded once: a burst can name thousands of paths.
        let fold =
            |path: &Path| -> PathBuf { path.components().map(|c| folded(c.as_os_str())).collect() };
        let changed: HashSet<PathBuf> = changes.files.iter().map(|f| fold(f)).collect();
        let concerned: Vec<PathBuf> = self
            .docs
            .keys()
            .filter(|path| {
                changes.everything || fold(path).ancestors().any(|at| changed.contains(at))
            })
            .cloned()
            .collect();
        for path in concerned {
            self.check(path, cx);
        }
        self.look_for_roots(cx);
    }

    /// Change the text of an open file, as one step that can be undone.
    pub fn apply_edits(
        &mut self,
        path: &Path,
        edits: Vec<(Range<usize>, String)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(editor) = self.get(path).and_then(|d| d.read(cx).editor.clone()) else {
            return;
        };
        let (Some(first), Some(last)) = (edits.first(), edits.last()) else {
            return;
        };
        let range = first.0.start..last.0.end;
        editor.update(cx, |editor, cx| {
            let caret = editor.cursor();
            let old = editor.text().to_string();
            // As one replacement: the editor's work grows with each one.
            let mut with = String::new();
            let mut copied = range.start;
            for (edit, text) in &edits {
                with.push_str(&old[copied..edit.start]);
                with.push_str(text);
                copied = edit.end;
            }
            editor.begin_undo_group();
            editor.set_selected_range(range, cx);
            editor.replace(with, window, cx);
            let caret = carry_offset(&old, &editor.text().to_string(), caret);
            editor.set_selected_range(caret..caret, cx);
            editor.end_undo_group();
        });
    }

    /// The word lists of the other loaded files of this worktree in `language`.
    pub(super) fn other_words(
        &self,
        than: &Entity<Document>,
        language: &Language,
        cx: &App,
    ) -> Vec<Arc<WordIndex>> {
        self.order()
            .iter()
            .filter_map(|path| self.docs.get(path))
            .filter(|doc| *doc != than)
            .map(|doc| doc.read(cx))
            .filter(|doc| doc.language == language && doc.editor.is_some())
            .map(|doc| doc.words.clone())
            .collect()
    }

    /// Line endings as the status bar names them.
    pub(super) fn eol_name(eol: Eol) -> &'static str {
        match eol {
            Eol::Lf => "LF",
            Eol::Crlf => "CRLF",
            Eol::Mixed => "Mixed endings",
        }
    }
}
