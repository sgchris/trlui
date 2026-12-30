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

use super::name_of;
use super::bars;
use super::close_dialog;
use super::completion::WordCompletion;
use super::document::{Content, DiskState, Document, Goal};
use super::editor;
use super::state::CodeState;
use crate::shell::UnfinishedWork;
use crate::shell::toast::{Toast, ToastKind};

mod loading;

mod closing;

mod saving;

mod disk;

/// How long after the last edit the words are collected again.
const INDEX_DELAY: Duration = Duration::from_millis(300);
/// How often, and how far apart, a new editor is looked at for its first layout.
const LAYOUT_LOOKS: u32 = 30;
const LAYOUT_PAUSE: Duration = Duration::from_millis(16);
/// How many closed files of a worktree can be opened again.
const CLOSED: usize = 20;
/// How many recent files of a worktree are remembered.
const RECENT: usize = 50;
/// How many drawings an editor may take to get back to its first line.
const ANCHOR_DRAWS: u32 = 30;
/// A search result is centred again after drawing, once wrapping is known.
const CENTER_DRAWS: u32 = 3;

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
    /// A file was brought up in the editor, the active one again perhaps.
    Shown(PathBuf),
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
    /// Wrapping and text size, as the editors have them.
    look: (bool, f32),
    _observe: Subscription,
}

impl EventEmitter<DocumentsEvent> for Documents {}

impl Documents {
    pub fn new(state: Entity<CodeState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let observe = cx.observe_in(&state, window, |this, _, window, cx| {
            this.restyle(window, cx);
            this.sync(cx);
        });
        let look = (state.read(cx).wrap(), state.read(cx).font_size());
        let mut documents = Self {
            state,
            window: window.window_handle(),
            docs: HashMap::new(),
            sets: HashMap::new(),
            root: None,
            gone: HashSet::new(),
            focus_wanted: None,
            listed: 0,
            look,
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

    /// Follow the chosen wrapping and text size. Both move the text under the
    /// view, so each editor notes its first line to come back to.
    fn restyle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let state = self.state.read(cx);
        let look = (state.wrap(), state.font_size());
        let before = std::mem::replace(&mut self.look, look);
        if before == look {
            return;
        }
        for doc in self.docs.values() {
            let Some(editor) = doc.read(cx).editor.clone() else {
                continue;
            };
            // One still on its way to a remembered line goes there instead.
            if doc.read(cx).restore_scroll.is_none() {
                let first = editor.read(cx).visible_row_range().map(|rows| rows.start);
                doc.update(cx, |doc, _| {
                    let line = doc.anchor.map(|(line, _)| line).or(first);
                    doc.anchor = line.map(|line| (line, ANCHOR_DRAWS));
                });
            }
            if before.0 != look.0 {
                editor.update(cx, |editor, cx| editor.set_soft_wrap(look.0, window, cx));
            }
        }
        cx.notify();
    }

    /// The editor of `doc` has been drawn: scroll on towards its first line.
    pub(super) fn settle(&mut self, doc: &Entity<Document>, cx: &mut Context<Self>) {
        self.settle_center(doc, cx);
        let (Some(editor), Some((line, draws))) = (doc.read(cx).editor.clone(), doc.read(cx).anchor)
        else {
            return;
        };
        let drawn = editor.read(cx);
        let (Some(rows), Some(height)) = (drawn.visible_row_range(), drawn.line_height()) else {
            return;
        };
        // A row holds at most one text line, so this doesn't pass the line.
        // Past the end of the text it can't be reached, hence the count.
        let short = line as f64 - rows.start as f64;
        let y = drawn.scroll_y_f64() - short * f64::from(f32::from(height));
        let next = (short != 0.0 && draws > 0).then(|| (line, draws - 1));
        doc.update(cx, |doc, cx| {
            doc.anchor = next;
            cx.notify();
        });
        if next.is_some() {
            editor.update(cx, |editor, cx| editor.set_scroll_y_f64(y, cx));
        }
    }

    /// Scroll the offset asked for to the middle; the editor keeps the ends of
    /// the file in place.
    fn settle_center(&mut self, doc: &Entity<Document>, cx: &mut Context<Self>) {
        let (Some(editor), Some((offset, draws))) =
            (doc.read(cx).editor.clone(), doc.read(cx).center)
        else {
            return;
        };
        let drawn = editor.read(cx);
        let Some(height) = drawn.line_height() else {
            return;
        };
        let row = drawn.display_map().offset_to_display_row(offset, false);
        let above = (drawn.input_bounds().size.height - height) / 2.0;
        let y = f64::from(f32::from(above)) - row as f64 * f64::from(f32::from(height));
        doc.update(cx, |doc, cx| {
            doc.center = (draws > 1).then(|| (offset, draws - 1));
            cx.notify();
        });
        editor.update(cx, |editor, cx| editor.set_scroll_y_f64(y.min(0.0), cx));
    }

    /// Unmark the search result in every file.
    pub fn clear_found(&mut self, cx: &mut Context<Self>) {
        for doc in self.docs.values() {
            if let Some(marks) = doc.read(cx).marks.clone() {
                marks.clear_found(cx);
            }
        }
    }

    /// The mark of a search result holds only while its text stays selected.
    fn check_found(&mut self, doc: &Entity<Document>, cx: &mut Context<Self>) {
        let doc = doc.read(cx);
        let Some(marks) = doc.marks.clone() else {
            return;
        };
        let selected = match doc.selections.as_slice() {
            [(range, _)] => Some(range.clone()),
            _ => None,
        };
        if marks.found(cx).is_some_and(|found| Some(found) != selected) {
            marks.clear_found(cx);
        }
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

    /// As [`Self::open_with`] for a search result: `range`, in bytes of the
    /// text, is selected, marked and brought to the middle.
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
        if let Some(path) = self.active_path().map(Path::to_path_buf) {
            cx.emit(DocumentsEvent::Shown(path));
        }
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

    fn edited(&mut self, doc: &Entity<Document>, cx: &mut Context<Self>) {
        let changed = doc.update(cx, |doc, cx| doc.update_dirty(cx));
        if changed {
            cx.emit(DocumentsEvent::DirtyChanged);
            cx.notify();
        }
        cx.emit(DocumentsEvent::Edited(doc.read(cx).path.clone()));
        if let Some(marks) = doc.read(cx).marks.clone() {
            marks.clear_found(cx);
        }
        self.mark_similar(doc, cx);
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
        self.mark_similar(doc, cx);
        self.check_found(doc, cx);
        cx.notify();
    }

    fn mark_similar(&mut self, doc: &Entity<Document>, cx: &mut Context<Self>) {
        let doc = doc.read(cx);
        let (Some(editor), large) = (doc.editor.clone(), doc.large) else {
            return;
        };
        // Taken out while the editor is changed, which borrows the app.
        let Some(marks) = doc.marks.clone() else {
            return;
        };
        marks.follow_selection(&editor, large, cx);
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
