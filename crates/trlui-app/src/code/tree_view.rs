//! The file tree: the list, its keyboard and its menus.

use std::collections::HashMap;
use std::io;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use gpui::{
    AnyElement, App, AppContext as _, ClipboardItem, Context, DismissEvent, Entity, EventEmitter,
    FocusHandle, Focusable as _, InteractiveElement as _, IntoElement, KeyBinding, KeyDownEvent,
    MouseButton, MouseDownEvent, ParentElement as _, Pixels, Point, Render, ScrollStrategy,
    SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Task,
    UniformListScrollHandle, WeakEntity, Window, actions, anchored, deferred, div, point,
    prelude::FluentBuilder as _, px, uniform_list,
};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::menu::{PopupMenu, PopupMenuItem, ShowContextMenu};
use gpui_component::{Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit_assets::IconName;
use trlui_code::fs_ops::{self, FsError};
use trlui_code::language::detect;
use trlui_code::tree::{Entry, Row, RowKind, Tree, read_dir};
use trlui_code::watch::{Changes, FolderWatcher};

use super::name_input::{NameInput, Target, destination};
use super::search_view::sidebar_switch;
use super::state::CodeState;
use crate::shell::confirm::{ConfirmSpec, open_confirm};
use crate::shell::toast::{Toast, ToastKind};
use crate::theme::{META_FONT_SIZE, color, tokens};
use crate::ui::{icon, icon_button};

const CONTEXT: &str = "CodeTree";
const ROW_HEIGHT: f32 = 28.0;
const INDENT: f32 = 12.0;
/// How long after a letter the next one still belongs to the same name.
const TYPING_PAUSE: Duration = Duration::from_millis(700);
/// Counting what a folder holds stops here.
const COUNTED: usize = 1000;

actions!(
    code_tree,
    [
        SelectPrevious,
        SelectNext,
        Unfold,
        Fold,
        OpenRow,
        RenameRow,
        DeleteRow,
        CancelName
    ]
);

pub fn bind_keys(cx: &mut App) {
    let delete = if cfg!(target_os = "macos") {
        "cmd-backspace"
    } else {
        "delete"
    };
    let context = Some(CONTEXT);
    cx.bind_keys([
        KeyBinding::new("up", SelectPrevious, context),
        KeyBinding::new("down", SelectNext, context),
        KeyBinding::new("right", Unfold, context),
        KeyBinding::new("left", Fold, context),
        KeyBinding::new("enter", OpenRow, context),
        KeyBinding::new("f2", RenameRow, context),
        KeyBinding::new(delete, DeleteRow, context),
        KeyBinding::new("escape", CancelName, context),
    ]);
}

#[derive(Debug, Clone)]
pub enum TreeEvent {
    Open {
        path: PathBuf,
        keep_focus: bool,
    },
    Renamed {
        from: PathBuf,
        to: PathBuf,
    },
    Deleted(PathBuf),
    Changed(Changes),
    /// The watch has begun; anything may have happened before it did.
    Watching,
    /// The search was chosen at the top of the sidebar.
    ShowSearch,
}

/// The files with unsaved changes inside a path, by name.
pub type Unsaved = Rc<dyn Fn(&Path, &App) -> Vec<String>>;

/// One line of the list.
enum Line<'a> {
    Row(&'a Row),
    Name { depth: usize },
    Problem { depth: usize },
}

/// Where the name being typed is shown.
#[derive(Clone, Copy)]
struct Naming {
    at: usize,
    depth: usize,
    /// It takes the place of the renamed row.
    replaces: bool,
    problem: bool,
}

impl Naming {
    fn len(&self, rows: usize) -> usize {
        rows + usize::from(!self.replaces) + usize::from(self.problem)
    }
}

pub struct TreeView {
    state: Entity<CodeState>,
    unsaved: Unsaved,
    tree: Option<Tree>,
    /// Goes up with every tree; what was asked for an earlier one is dropped.
    generation: u64,
    /// Listings on their way, and whether to ask again when one arrives.
    loading: HashMap<PathBuf, bool>,
    selected: Option<PathBuf>,
    /// Bring the selected row into view once it is there.
    scroll_pending: bool,
    naming: Option<NameInput>,
    menu: Option<(Entity<PopupMenu>, Point<Pixels>, Subscription)>,
    typed: String,
    forget_typed: Option<Task<()>>,
    watcher: Option<FolderWatcher>,
    watch: Option<Task<()>>,
    focus: FocusHandle,
    scroll: UniformListScrollHandle,
    _observe: Subscription,
}

impl EventEmitter<TreeEvent> for TreeView {}

impl TreeView {
    pub fn new(
        state: Entity<CodeState>,
        unsaved: Unsaved,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let observe = cx.observe(&state, |this, _, cx| this.sync_root(cx));
        let mut view = Self {
            state,
            unsaved,
            tree: None,
            generation: 0,
            loading: HashMap::new(),
            selected: None,
            scroll_pending: false,
            naming: None,
            menu: None,
            typed: String::new(),
            forget_typed: None,
            watcher: None,
            watch: None,
            focus: cx.focus_handle().tab_stop(true),
            scroll: UniformListScrollHandle::new(),
            _observe: observe,
        };
        view.sync_root(cx);
        view
    }

    #[cfg(test)]
    pub fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }

    /// Unfold down to `path`, select it and bring it into view.
    pub fn reveal(&mut self, path: &Path, cx: &mut Context<Self>) {
        let Some(tree) = &mut self.tree else {
            return;
        };
        if !path.starts_with(tree.root()) {
            return;
        }
        let load = tree.reveal(path);
        for dir in load {
            self.load(dir, cx);
        }
        self.select(Some(path.to_path_buf()), cx);
        self.unfolded(cx);
    }

    /// Show the chosen worktree, which may have changed.
    fn sync_root(&mut self, cx: &mut Context<Self>) {
        let state = self.state.read(cx);
        let root = state.root();
        if root == self.tree.as_ref().map(Tree::root) {
            return;
        }
        let tree = root.map(|root| {
            let expanded = state.memory().map(|m| m.expanded.clone());
            Tree::new(root.to_path_buf(), expanded.unwrap_or_default())
        });
        self.drop_tree();
        let root = tree.as_ref().map(|t| t.root().to_path_buf());
        self.tree = tree;
        if let Some(root) = root {
            self.load(root.clone(), cx);
            self.start_watching(root, cx);
        }
        cx.notify();
    }

    /// Forget everything about the tree shown.
    fn drop_tree(&mut self) {
        self.generation += 1;
        self.watcher = None;
        self.watch = None;
        self.tree = None;
        self.loading.clear();
        self.selected = None;
        self.naming = None;
        self.menu = None;
        self.typed.clear();
    }

    fn start_watching(&mut self, root: PathBuf, cx: &mut Context<Self>) {
        let started = cx.background_spawn(async move { FolderWatcher::start(&root) });
        self.watch = Some(cx.spawn(async move |this, cx| {
            let (watcher, changes) = match started.await {
                Ok(started) => started,
                Err(e) => {
                    tracing::warn!("can't watch the worktree: {e}");
                    return;
                }
            };
            let installed = this.update(cx, |this, cx| {
                this.watcher = Some(watcher);
                this.watch_open_folders();
                // Anything may have happened before the watch began.
                this.reload_all(cx);
                cx.emit(TreeEvent::Watching);
            });
            if installed.is_err() {
                return;
            }
            while let Ok(changes) = changes.recv().await {
                if this.update(cx, |this, cx| this.apply(changes, cx)).is_err() {
                    return;
                }
            }
        }));
    }

    fn watch_open_folders(&mut self) {
        if let (Some(watcher), Some(tree)) = (&mut self.watcher, &self.tree) {
            watcher.set_dirs(tree.loaded_dirs());
        }
    }

    /// List `dir` in the background.
    fn load(&mut self, dir: PathBuf, cx: &mut Context<Self>) {
        if let Some(again) = self.loading.get_mut(&dir) {
            *again = true;
            return;
        }
        self.loading.insert(dir.clone(), false);
        let generation = self.generation;
        let listed = {
            let dir = dir.clone();
            cx.background_spawn(async move { read_dir(&dir) })
        };
        cx.spawn(async move |this, cx| {
            let listed = listed.await;
            this.update(cx, |this, cx| this.listed(generation, dir, listed, cx))
                .ok();
        })
        .detach();
    }

    fn listed(
        &mut self,
        generation: u64,
        dir: PathBuf,
        entries: io::Result<Vec<Entry>>,
        cx: &mut Context<Self>,
    ) {
        if generation != self.generation {
            return;
        }
        let again = self.loading.remove(&dir).unwrap_or(false);
        let Some(tree) = &mut self.tree else {
            return;
        };
        let root = tree.root().to_path_buf();
        if dir == root && matches!(&entries, Err(e) if e.kind() == io::ErrorKind::NotFound) {
            // The worktree is gone: stop watching it, and show nothing.
            self.drop_tree();
            self.tree = Some(Tree::new(root, Vec::new()));
            cx.notify();
            return;
        }
        let changed = tree.set_dir(&dir, entries);
        if again {
            self.load(dir, cx);
        }
        self.load_missing(cx);
        if changed {
            self.watch_open_folders();
        }
        cx.notify();
    }

    /// List what is shown as unfolded and isn't listed.
    fn load_missing(&mut self, cx: &mut Context<Self>) {
        let Some(tree) = &self.tree else {
            return;
        };
        for dir in tree.to_load() {
            if !self.loading.contains_key(&dir) {
                self.load(dir, cx);
            }
        }
    }

    fn reload_all(&mut self, cx: &mut Context<Self>) {
        let Some(tree) = &self.tree else {
            return;
        };
        let mut dirs = tree.loaded_dirs();
        dirs.extend(self.loading.keys().cloned());
        for dir in dirs {
            self.load(dir, cx);
        }
    }

    /// Follow what the watcher saw.
    fn apply(&mut self, changes: Changes, cx: &mut Context<Self>) {
        if changes.everything {
            self.reload_all(cx);
        } else if let Some(tree) = &self.tree {
            let dirs: Vec<PathBuf> = changes
                .dirs
                .iter()
                .filter(|dir| tree.entries(dir).is_some() || self.loading.contains_key(*dir))
                .cloned()
                .collect();
            for dir in dirs {
                self.load(dir, cx);
            }
        }
        cx.emit(TreeEvent::Changed(changes));
    }

    /// Remember what is unfolded, and watch it.
    fn unfolded(&mut self, cx: &mut Context<Self>) {
        self.watch_open_folders();
        let Some(tree) = &self.tree else {
            return;
        };
        let expanded = tree.expanded();
        let state = self.state.read(cx);
        let remembered = state.memory().map_or(&[][..], |m| &m.expanded);
        if state.root() == Some(tree.root()) && remembered != expanded {
            self.state.update(cx, |state, cx| {
                state.remember(|memory| memory.expanded = expanded, cx)
            });
        }
        cx.notify();
    }

    fn toggle(&mut self, dir: &Path, cx: &mut Context<Self>) {
        let Some(tree) = &mut self.tree else {
            return;
        };
        if let Some(dir) = tree.toggle(dir) {
            self.load(dir, cx);
        }
        self.load_missing(cx);
        self.unfolded(cx);
    }

    fn collapse_all(&mut self, cx: &mut Context<Self>) {
        let Some(tree) = &mut self.tree else {
            return;
        };
        tree.collapse_all();
        // What was selected deep down is now within its topmost folder.
        let root = tree.root().to_path_buf();
        let top = self.selected.as_ref().and_then(|path| {
            let first = path.strip_prefix(&root).ok()?.components().next()?;
            Some(root.join(first))
        });
        self.select(top, cx);
        self.unfolded(cx);
    }

    fn select(&mut self, path: Option<PathBuf>, cx: &mut Context<Self>) {
        self.selected = path;
        self.scroll_pending = true;
        cx.notify();
    }

    fn rows(&self) -> &[Row] {
        self.tree.as_ref().map_or(&[], Tree::rows)
    }

    /// The selected row and its place among the rows.
    fn selected_row(&self) -> Option<(usize, &Row)> {
        let selected = self.selected.as_ref()?;
        self.rows()
            .iter()
            .enumerate()
            .find(|(_, row)| &row.path == selected && !matches!(row.kind, RowKind::Error(_)))
    }

    /// Move the selection to the next or previous row.
    fn step(&mut self, down: bool, cx: &mut Context<Self>) {
        let rows = self.rows();
        let can = |row: &&Row| !matches!(row.kind, RowKind::Error(_));
        let next = match self.selected_row() {
            Some((at, _)) if down => rows[at + 1..].iter().find(can),
            Some((at, _)) => rows[..at].iter().rev().find(can),
            None if down => rows.iter().find(can),
            None => rows.iter().rev().find(can),
        };
        if let Some(path) = next.map(|row| row.path.clone()) {
            self.select(Some(path), cx);
        }
    }

    fn unfold(&mut self, cx: &mut Context<Self>) {
        let Some((at, row)) = self.selected_row() else {
            return;
        };
        match row.kind {
            RowKind::Dir {
                expanded: false, ..
            } => {
                let path = row.path.clone();
                self.toggle(&path, cx);
            }
            // Already open: step in.
            RowKind::Dir { .. } => {
                let inside = self.rows().get(at + 1).filter(|next| {
                    next.depth > row.depth && !matches!(next.kind, RowKind::Error(_))
                });
                if let Some(path) = inside.map(|next| next.path.clone()) {
                    self.select(Some(path), cx);
                }
            }
            _ => {}
        }
    }

    fn fold(&mut self, cx: &mut Context<Self>) {
        let Some((_, row)) = self.selected_row() else {
            return;
        };
        let (path, depth) = (row.path.clone(), row.depth);
        if matches!(row.kind, RowKind::Dir { expanded: true, .. }) {
            self.toggle(&path, cx);
        } else if depth > 0 {
            self.select(path.parent().map(Path::to_path_buf), cx);
        }
    }

    /// A file is opened; a folder is folded or unfolded.
    fn activate(&mut self, keep_focus: bool, cx: &mut Context<Self>) {
        let Some((_, row)) = self.selected_row() else {
            return;
        };
        let path = row.path.clone();
        if matches!(row.kind, RowKind::Dir { .. }) {
            self.toggle(&path, cx);
        } else {
            cx.emit(TreeEvent::Open { path, keep_focus });
        }
    }

    fn clicked(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        self.selected = Some(path);
        cx.notify();
        self.activate(true, cx);
    }

    /// Jump to the next name that starts with what has been typed.
    fn type_ahead(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        let modifiers = keystroke.modifiers;
        if self.naming.is_some()
            || self.menu.is_some()
            || modifiers.control
            || modifiers.alt
            || modifiers.platform
        {
            return;
        }
        let Some(typed) = keystroke
            .key_char
            .as_ref()
            .filter(|c| !c.chars().any(char::is_control))
        else {
            return;
        };
        self.typed.push_str(&typed.to_lowercase());
        let pause = cx.background_executor().timer(TYPING_PAUSE);
        self.forget_typed = Some(cx.spawn(async move |this, cx| {
            pause.await;
            this.update(cx, |this, _| this.typed.clear()).ok();
        }));
        let rows = self.rows();
        // A further letter may keep the row; a first one moves on from it.
        let from = self.selected_row().map_or(0, |(at, _)| {
            at + usize::from(self.typed.chars().count() == 1)
        });
        let found = (0..rows.len())
            .map(|i| &rows[(from + i) % rows.len()])
            .find(|row| {
                !matches!(row.kind, RowKind::Error(_))
                    && name_of(&row.path).to_lowercase().starts_with(&self.typed)
            });
        if let Some(path) = found.map(|row| row.path.clone()) {
            self.select(Some(path), cx);
        }
    }

    /// Where a new item goes: in the selected folder, or beside the selected file.
    fn new_parent(&self) -> Option<PathBuf> {
        let root = self.tree.as_ref()?.root();
        Some(match self.selected_row() {
            Some((_, row)) if matches!(row.kind, RowKind::Dir { .. }) => row.path.clone(),
            Some((_, row)) => row.path.parent().unwrap_or(root).to_path_buf(),
            None => root.to_path_buf(),
        })
    }

    fn start_new(&mut self, folder: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(parent) = self.new_parent() else {
            return;
        };
        let folded = self.rows().iter().any(|row| {
            row.path == parent
                && matches!(
                    row.kind,
                    RowKind::Dir {
                        expanded: false,
                        ..
                    }
                )
        });
        if folded {
            self.toggle(&parent, cx);
        }
        self.start_naming(Target::New { parent, folder }, String::new(), window, cx);
    }

    fn start_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((_, row)) = self.selected_row() else {
            return;
        };
        let target = Target::Rename {
            path: row.path.clone(),
            folder: matches!(row.kind, RowKind::Dir { .. }),
        };
        let name = name_of(&row.path);
        self.start_naming(target, name, window, cx);
    }

    fn start_naming(
        &mut self,
        target: Target,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A file's name is selected up to its extension, a folder's whole.
        let selected = match &target {
            Target::Rename { folder: false, .. } => name.rfind('.').filter(|&dot| dot > 0),
            _ => None,
        }
        .unwrap_or(name.len());
        let input = cx.new(|cx| InputState::new(window, cx).default_value(name));
        let subscription = cx.subscribe_in(
            &input,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => this.check_name(cx),
                InputEvent::PressEnter { .. } => this.commit(false, window, cx),
                InputEvent::Blur => this.blurred(window, cx),
                InputEvent::Focus => {}
            },
        );
        input.update(cx, |input, cx| input.set_selected_range(0..selected, cx));
        let handle = input.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
        self.naming = Some(NameInput {
            target,
            input,
            problem: None,
            busy: false,
            _subscription: subscription,
        });
        self.scroll_pending = true;
        cx.notify();
    }

    fn blurred(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(naming) = &self.naming else {
            return;
        };
        // The window lost the focus, not the input.
        if naming.input.read(cx).focus_handle(cx).is_focused(window) {
            return;
        }
        // Scrolling a half-typed name out of sight isn't finishing it.
        if !self.name_in_view() {
            return self.cancel_naming(false, window, cx);
        }
        self.commit(true, window, cx);
    }

    /// Whether any of the line holding the name input is on screen.
    fn name_in_view(&self) -> bool {
        let Some(naming) = self.naming_place() else {
            return false;
        };
        let handle = self.scroll.0.borrow().base_handle.clone();
        let top = px(ROW_HEIGHT * naming.at as f32) + handle.offset().y;
        top + px(ROW_HEIGHT) > px(0.) && top < handle.bounds().size.height
    }

    /// Where the typed name leads, or what is wrong with it.
    fn typed_destination(&self, cx: &App) -> Option<Result<Option<PathBuf>, SharedString>> {
        let naming = self.naming.as_ref()?;
        let folder = match &naming.target {
            Target::New { parent, .. } => Some(parent.as_path()),
            Target::Rename { path, .. } => path.parent(),
        };
        let siblings = folder.and_then(|dir| self.tree.as_ref()?.entries(dir));
        let name = naming.input.read(cx).value();
        Some(destination(&naming.target, &name, siblings))
    }

    fn check_name(&mut self, cx: &mut Context<Self>) {
        let problem = self.typed_destination(cx).and_then(Result::err);
        if let Some(naming) = &mut self.naming {
            naming.problem = problem;
            cx.notify();
        }
    }

    fn cancel_naming(&mut self, focus_tree: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.naming = None;
        if focus_tree {
            window.focus(&self.focus, cx);
        }
        cx.notify();
    }

    /// Make the change the typed name asks for. `left` when the input lost the focus.
    fn commit(&mut self, left: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.naming.as_ref().is_none_or(|naming| naming.busy) {
            return;
        }
        let dest = match self.typed_destination(cx) {
            Some(Ok(Some(dest))) => dest,
            Some(Err(problem)) if !left => {
                if let Some(naming) = &mut self.naming {
                    naming.problem = Some(problem);
                    cx.notify();
                }
                return;
            }
            _ => return self.cancel_naming(!left, window, cx),
        };
        let Some(root) = self.tree.as_ref().map(|t| t.root().to_path_buf()) else {
            return;
        };
        let Some(naming) = &mut self.naming else {
            return;
        };
        naming.busy = true;
        let target = naming.target.clone();
        let generation = self.generation;
        let changed = {
            let (target, dest) = (target.clone(), dest.clone());
            cx.background_spawn(async move {
                match &target {
                    Target::New { folder: true, .. } => fs_ops::create_dir(&root, &dest),
                    Target::New { folder: false, .. } => fs_ops::create_file(&root, &dest),
                    Target::Rename { path, .. } => fs_ops::rename(&root, path, &dest),
                }
            })
        };
        cx.spawn_in(window, async move |this, cx| {
            let result = changed.await;
            this.update_in(cx, |this, window, cx| {
                if generation == this.generation {
                    this.changed(target, dest, result, left, window, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// The disk has answered.
    fn changed(
        &mut self,
        target: Target,
        dest: PathBuf,
        result: Result<(), FsError>,
        left: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The input may have been cancelled, or another started, meanwhile.
        let same = self.naming.as_ref().is_some_and(|n| n.target == target);
        if let Err(e) = result {
            match &mut self.naming {
                Some(naming) if same && !left => {
                    naming.busy = false;
                    naming.problem = Some(e.to_string().into());
                    let handle = naming.input.read(cx).focus_handle(cx);
                    window.focus(&handle, cx);
                    cx.notify();
                }
                _ => {
                    if same {
                        self.cancel_naming(false, window, cx);
                    }
                    notify_error(e.to_string(), window, cx);
                }
            }
            return;
        }
        if same {
            self.cancel_naming(!left, window, cx);
        }
        let Some(tree) = &mut self.tree else {
            return;
        };
        let root = tree.root().to_path_buf();
        match target {
            Target::Rename { path, .. } => {
                tree.moved(&path, &dest);
                if let Some(parent) = path.parent() {
                    self.load(parent.to_path_buf(), cx);
                }
                self.select(Some(dest.clone()), cx);
                cx.emit(TreeEvent::Renamed {
                    from: path,
                    to: dest,
                });
            }
            Target::New { folder, .. } => {
                tree.reveal(&dest);
                // Every folder above may have gained something.
                let above = dest.ancestors().skip(1);
                for dir in above.take_while(|dir| dir.starts_with(&root)) {
                    self.load(dir.to_path_buf(), cx);
                }
                self.select(Some(dest.clone()), cx);
                if !folder {
                    cx.emit(TreeEvent::Open {
                        path: dest,
                        keep_focus: false,
                    });
                }
            }
        }
        self.unfolded(cx);
    }

    pub(super) fn unsaved_in(&self, path: &Path, cx: &App) -> Vec<String> {
        (self.unsaved)(path, cx)
    }

    /// Count what would go, then ask.
    fn request_delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((_, row)) = self.selected_row() else {
            return;
        };
        let Some(tree) = &self.tree else {
            return;
        };
        let (path, root) = (row.path.clone(), tree.root().to_path_buf());
        let link = path
            .parent()
            .and_then(|parent| tree.entries(parent))
            .is_some_and(|all| {
                let name = name_of(&path);
                all.iter().any(|e| e.name == name && e.is_symlink)
            });
        // A link to a folder holds nothing of its own.
        let count = (matches!(row.kind, RowKind::Dir { .. }) && !link).then(|| {
            let path = path.clone();
            cx.background_spawn(async move { fs_ops::count_files(&path, COUNTED + 1) })
        });
        let generation = self.generation;
        cx.spawn_in(window, async move |this, cx| {
            let count = match count {
                Some(count) => Some(count.await),
                None => None,
            };
            this.update_in(cx, |this, window, cx| {
                if generation != this.generation {
                    return;
                }
                let unsaved = this.unsaved_in(&path, cx);
                let (title, body) = delete_text(&name_of(&path), count, link, &unsaved);
                let view = cx.weak_entity();
                open_confirm(
                    ConfirmSpec {
                        title: title.into(),
                        body: body.into(),
                        items: Vec::new(),
                        confirm_label: format!("Move to {BIN_LABEL}").into(),
                        destructive: true,
                        focus_cancel: true,
                    },
                    move |window, cx| {
                        view.update(cx, |this, cx| {
                            this.delete(root.clone(), path.clone(), window, cx)
                        })
                        .ok();
                    },
                    window,
                    cx,
                );
            })
            .ok();
        })
        .detach();
    }

    fn delete(
        &mut self,
        root: PathBuf,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let moved = {
            let path = path.clone();
            cx.background_spawn(async move { fs_ops::move_to_bin(&root, &path) })
        };
        cx.spawn_in(window, async move |this, cx| {
            let result = moved.await;
            this.update_in(cx, |this, window, cx| match result {
                Ok(()) => this.deleted(path, cx),
                Err(e) => {
                    let name = name_of(&path);
                    notify_error(format!("Couldn't delete {name}: {e}"), window, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn deleted(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if self.selected.as_ref().is_some_and(|s| s.starts_with(&path)) {
            let next = self.neighbour(&path);
            self.select(next, cx);
        }
        if let Some(tree) = &mut self.tree
            && path.starts_with(tree.root())
        {
            tree.removed(&path);
            if let Some(parent) = path.parent() {
                self.load(parent.to_path_buf(), cx);
            }
            self.unfolded(cx);
        }
        cx.emit(TreeEvent::Deleted(path));
    }

    /// What to select when `path` goes: the next item beside it, or the one above.
    fn neighbour(&self, path: &Path) -> Option<PathBuf> {
        let rows = self.rows();
        let at = rows.iter().position(|row| row.path == path)?;
        let next = rows[at + 1..]
            .iter()
            .find(|row| !row.path.starts_with(path))
            .filter(|row| row.depth == rows[at].depth);
        next.or_else(|| rows[..at].last()).map(|r| r.path.clone())
    }

    fn open_menu(&mut self, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = self.tree.as_ref().map(|t| t.root().to_path_buf()) else {
            return;
        };
        let target = self.selected_row().map(|(_, row)| row.path.clone());
        let view = cx.weak_entity();
        let focus = self.focus.clone();
        let menu = PopupMenu::build(window, cx, move |menu, _, _| {
            let menu = menu
                .action_context(focus)
                .item(menu_item(&view, "New file", |this, window, cx| {
                    this.start_new(false, window, cx)
                }))
                .item(menu_item(&view, "New folder", |this, window, cx| {
                    this.start_new(true, window, cx)
                }));
            let Some(path) = target else {
                return menu;
            };
            let relative = path.strip_prefix(&root).unwrap_or(&path).to_path_buf();
            let (full, shown) = (path.clone(), path);
            menu.separator()
                .item(menu_item(&view, "Rename", |this, window, cx| {
                    this.start_rename(window, cx)
                }))
                .item(menu_item(&view, "Delete", |this, window, cx| {
                    this.request_delete(window, cx)
                }))
                .separator()
                .item(menu_item(&view, "Copy path", move |_, _, cx| {
                    copy(&full, cx)
                }))
                .item(menu_item(&view, "Copy relative path", move |_, _, cx| {
                    copy(&relative, cx)
                }))
                .item(menu_item(
                    &view,
                    "Reveal in file manager",
                    move |_, _, cx| cx.reveal_path(&shown),
                ))
        });
        let dismissed = cx.subscribe_in(&menu, window, |this, _, _: &DismissEvent, _, cx| {
            this.menu = None;
            cx.notify();
        });
        let handle = menu.focus_handle(cx);
        window.focus(&handle, cx);
        self.menu = Some((menu, at, dismissed));
        cx.notify();
    }

    /// The menu of the selected row, from the keyboard.
    fn open_menu_at_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let handle = self.scroll.0.borrow().base_handle.clone();
        let bounds = handle.bounds();
        let line = self.selected_row().map_or(0, |(at, _)| at + 1);
        let below = bounds.top() + handle.offset().y + px(ROW_HEIGHT * line as f32);
        let y = below.clamp(bounds.top(), bounds.bottom());
        self.open_menu(point(bounds.left() + px(24.0), y), window, cx);
    }

    fn right_click(
        &mut self,
        path: Option<PathBuf>,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        window.focus(&self.focus, cx);
        self.selected = path;
        self.open_menu(event.position, window, cx);
    }

    /// Where the name input goes among the rows.
    fn naming_place(&self) -> Option<Naming> {
        let naming = self.naming.as_ref()?;
        let rows = self.rows();
        let problem = naming.problem.is_some();
        let place = |at, depth, replaces| Naming {
            at,
            depth,
            replaces,
            problem,
        };
        Some(match &naming.target {
            Target::Rename { path, .. } => {
                let at = rows.iter().position(|row| &row.path == path)?;
                place(at, rows[at].depth, true)
            }
            Target::New { parent, folder } => {
                let root = self.tree.as_ref()?.root();
                let (mut at, depth) = if parent == root {
                    (0, 0)
                } else {
                    let i = rows.iter().position(|row| &row.path == parent)?;
                    (i + 1, rows[i].depth + 1)
                };
                if !folder {
                    // After the folders, and what they hold.
                    while rows.get(at).is_some_and(|row| {
                        row.depth > depth
                            || (row.depth == depth && matches!(row.kind, RowKind::Dir { .. }))
                    }) {
                        at += 1;
                    }
                }
                place(at, depth, false)
            }
        })
    }

    fn line(&self, index: usize, naming: Option<Naming>) -> Option<Line<'_>> {
        let rows = self.rows();
        let Some(n) = naming else {
            return rows.get(index).map(Line::Row);
        };
        if index == n.at {
            return Some(Line::Name { depth: n.depth });
        }
        if n.problem && index == n.at + 1 {
            return Some(Line::Problem { depth: n.depth });
        }
        let mut row = index;
        if index > n.at {
            row -= usize::from(!n.replaces) + usize::from(n.problem);
        }
        rows.get(row).map(Line::Row)
    }

    /// The line to bring into view.
    fn line_to_show(&self, naming: Option<Naming>) -> Option<usize> {
        if let Some(n) = naming {
            return Some(n.at + usize::from(n.problem));
        }
        self.selected_row().map(|(at, _)| at)
    }

    fn render_lines(
        &mut self,
        range: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let naming = self.naming_place();
        let focused = self.focus.is_focused(window);
        range
            .filter_map(|index| {
                Some(match self.line(index, naming)? {
                    Line::Row(row) => self.render_row(index, row, focused, cx),
                    Line::Name { depth } => self.render_name(depth),
                    Line::Problem { depth } => self.render_problem(depth),
                })
            })
            .collect()
    }

    fn render_row(
        &self,
        index: usize,
        row: &Row,
        focused: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if let RowKind::Error(error) = &row.kind {
            return line_shell(row.depth)
                .child(div().w(px(16.0)).flex_none())
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(META_FONT_SIZE))
                        .text_color(color(tokens::TEXT_MUTED))
                        .child(format!("Can't open: {error}")),
                )
                .into_any_element();
        }
        let selected = self.selected.as_ref() == Some(&row.path);
        let (chevron, kind_icon) = match row.kind {
            RowKind::Dir { expanded: true, .. } => {
                (Some(IconName::ChevronDown), IconName::FolderOpen)
            }
            RowKind::Dir { .. } => (Some(IconName::ChevronRight), IconName::Folder),
            _ => (None, file_icon(&row.path)),
        };
        let selector = {
            let root = self.tree.as_ref().map(Tree::root);
            let below = root.and_then(|root| row.path.strip_prefix(root).ok());
            let path = row.path.clone();
            let below = below.map(Path::to_path_buf).unwrap_or(path);
            move || format!("code-row-{}", below.to_string_lossy().replace('\\', "/"))
        };
        let (path, right) = (row.path.clone(), row.path.clone());
        line_shell(row.depth)
            .id(("code-row", index))
            .debug_selector(selector)
            .cursor_pointer()
            .border_1()
            .border_color(if selected && focused {
                color(tokens::ACCENT)
            } else {
                gpui::transparent_black()
            })
            .when(selected, |line| line.bg(color(tokens::SELECTION_BG)))
            .when(!selected, |line| line.hover(|s| s.bg(color(tokens::HOVER))))
            .child(
                div()
                    .w(px(16.0))
                    .flex_none()
                    .children(chevron.map(|c| icon(c, tokens::TEXT_MUTED).size(px(14.0)))),
            )
            .child(icon(kind_icon, tokens::TEXT_MUTED))
            .child(div().min_w_0().truncate().child(name_of(&row.path)))
            .on_click(
                cx.listener(move |this, _, window, cx| this.clicked(path.clone(), window, cx)),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event, window, cx| {
                    this.right_click(Some(right.clone()), event, window, cx)
                }),
            )
            .into_any_element()
    }

    fn render_name(&self, depth: usize) -> AnyElement {
        let Some(naming) = &self.naming else {
            return line_shell(depth).into_any_element();
        };
        let kind = match naming.target {
            Target::New { folder: true, .. } | Target::Rename { folder: true, .. } => {
                IconName::Folder
            }
            _ => IconName::File,
        };
        line_shell(depth)
            .child(div().w(px(16.0)).flex_none())
            .child(icon(kind, tokens::TEXT_MUTED))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .debug_selector(|| "code-name".into())
                    // The input has a menu of its own.
                    .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                    .child(Input::new(&naming.input).small()),
            )
            .into_any_element()
    }

    fn render_problem(&self, depth: usize) -> AnyElement {
        let problem = self
            .naming
            .as_ref()
            .and_then(|n| n.problem.clone())
            .unwrap_or_default();
        line_shell(depth)
            .child(div().w(px(16.0)).flex_none())
            .child(
                div()
                    .id("code-name-problem")
                    .debug_selector(|| "code-name-problem".into())
                    .min_w_0()
                    .truncate()
                    .text_size(px(META_FONT_SIZE))
                    .text_color(color(crate::theme::Status::Error.hex()))
                    .child(problem.clone())
                    .tooltip(move |window, cx| {
                        gpui_component::tooltip::Tooltip::new(problem.clone()).build(window, cx)
                    }),
            )
            .into_any_element()
    }

    fn header(&self, cx: &mut Context<Self>) -> AnyElement {
        let button = |id: &'static str, name, tip: &'static str| {
            icon_button(id, name)
                .tooltip(tip)
                .debug_selector(move || id.into())
        };
        h_flex()
            .w_full()
            .h(px(36.0))
            .flex_none()
            .items_center()
            .px(px(8.0))
            .gap_1()
            .child(div().flex_1().child(sidebar_switch(false, {
                let this = cx.weak_entity();
                move |search, _, cx| {
                    if search {
                        this.update(cx, |_, cx| cx.emit(TreeEvent::ShowSearch)).ok();
                    }
                }
            })))
            .child(
                button("code-new-file", IconName::FilePlus, "New file")
                    .on_click(cx.listener(|this, _, window, cx| this.start_new(false, window, cx))),
            )
            .child(
                button("code-new-folder", IconName::FolderPlus, "New folder")
                    .on_click(cx.listener(|this, _, window, cx| this.start_new(true, window, cx))),
            )
            .child(
                button("code-collapse", IconName::ListCollapse, "Collapse all")
                    .on_click(cx.listener(|this, _, _, cx| this.collapse_all(cx))),
            )
            .into_any_element()
    }
}

#[cfg(test)]
impl TreeView {
    fn selected(&self) -> Option<&Path> {
        self.selected.as_deref()
    }

    fn row_count(&self) -> usize {
        self.rows().len()
    }

    fn generation(&self) -> u64 {
        self.generation
    }

    fn has_menu(&self) -> bool {
        self.menu.is_some()
    }

    fn is_watching(&self) -> bool {
        self.watcher.is_some()
    }
}

impl Render for TreeView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let naming = self.naming_place();
        // Its row was folded away or has gone from disk: the keys are the tree's again.
        if naming.is_none() && self.naming.take().is_some() {
            window.focus(&self.focus, cx);
        }
        let count = naming.map_or(self.rows().len(), |n| n.len(self.rows().len()));
        if self.scroll_pending
            && let Some(line) = self.line_to_show(naming)
        {
            self.scroll.scroll_to_item(line, ScrollStrategy::Nearest);
            self.scroll_pending = false;
        }
        // While a name is typed the keys are the input's.
        macro_rules! on_keys {
            ($run:expr) => {
                cx.listener(move |this: &mut Self, _, window, cx| {
                    if this.naming.is_some() {
                        cx.propagate();
                        return;
                    }
                    let run: fn(&mut Self, &mut Window, &mut Context<Self>) = $run;
                    run(this, window, cx);
                })
            };
        }
        let menu = self.menu.as_ref().map(|(menu, at, _)| {
            deferred(
                anchored()
                    .position(*at)
                    .snap_to_window_with_margin(px(8.0))
                    .child(menu.clone()),
            )
            .with_priority(1)
        });
        // With no row selected the list itself shows where the focus is.
        let ring = self.selected.is_none() && self.focus.is_focused(window);
        v_flex()
            .size_full()
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .on_action::<SelectPrevious>(on_keys!(|this, _, cx| this.step(false, cx)))
            .on_action::<SelectNext>(on_keys!(|this, _, cx| this.step(true, cx)))
            .on_action::<Unfold>(on_keys!(|this, _, cx| this.unfold(cx)))
            .on_action::<Fold>(on_keys!(|this, _, cx| this.fold(cx)))
            .on_action(cx.listener(|this, _: &OpenRow, window, cx| {
                // On a button in the header `Enter` presses it.
                if this.naming.is_some() || !this.focus.is_focused(window) {
                    cx.propagate();
                    return;
                }
                this.activate(false, cx);
            }))
            .on_action::<RenameRow>(on_keys!(|this, window, cx| this.start_rename(window, cx)))
            .on_action::<DeleteRow>(on_keys!(|this, window, cx| this.request_delete(window, cx)))
            .on_action::<ShowContextMenu>(on_keys!(|this, window, cx| {
                this.open_menu_at_selection(window, cx)
            }))
            .on_action(cx.listener(|this, _: &CancelName, window, cx| {
                if this.naming.is_some() {
                    this.cancel_naming(true, window, cx);
                } else {
                    cx.propagate();
                }
            }))
            .on_key_down(cx.listener(|this, event, _, cx| this.type_ahead(event, cx)))
            .child(self.header(cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .px(px(3.0))
                    .border_1()
                    .border_color(if ring {
                        color(tokens::ACCENT)
                    } else {
                        gpui::transparent_black()
                    })
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(|this, event, window, cx| {
                            this.right_click(None, event, window, cx)
                        }),
                    )
                    .child(
                        uniform_list("code-tree", count, cx.processor(Self::render_lines))
                            .track_scroll(&self.scroll)
                            .size_full(),
                    ),
            )
            .children(menu)
    }
}

/// One line, indented by its depth.
fn line_shell(depth: usize) -> gpui::Div {
    h_flex()
        .w_full()
        .h(px(ROW_HEIGHT))
        .flex_none()
        .items_center()
        .gap_1()
        .pl(px(4.0 + INDENT * depth as f32))
        .pr(px(8.0))
        .rounded(px(6.0))
}

fn menu_item(
    view: &WeakEntity<TreeView>,
    label: &'static str,
    run: impl Fn(&mut TreeView, &mut Window, &mut Context<TreeView>) + 'static,
) -> PopupMenuItem {
    let view = view.clone();
    PopupMenuItem::new(label).on_click(move |_, window, cx| {
        view.update(cx, |this, cx| run(this, window, cx)).ok();
    })
}

fn copy(path: &Path, cx: &mut App) {
    cx.write_to_clipboard(ClipboardItem::new_string(path.display().to_string()));
}

fn notify_error(message: String, window: &mut Window, cx: &mut App) {
    let toast = Toast {
        kind: ToastKind::Error,
        message: message.into(),
    };
    window.push_notification(toast.notification(), cx);
}

fn name_of(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

pub(super) fn file_icon(path: &Path) -> IconName {
    let extension = path
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    match extension.as_str() {
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "ico" | "svg" | "tiff" => {
            IconName::FileImage
        }
        "json" | "jsonc" | "toml" | "yaml" | "yml" => IconName::FileBraces,
        "md" | "markdown" | "txt" | "log" | "rst" => IconName::FileText,
        _ if detect(path, "").grammar != "text" => IconName::FileCode,
        _ => IconName::File,
    }
}

const BIN: &str = if cfg!(target_os = "macos") {
    "Trash"
} else {
    "recycle bin"
};
const BIN_LABEL: &str = if cfg!(target_os = "macos") {
    "Trash"
} else {
    "Recycle Bin"
};

/// The title and body of the question before deleting. `count` is for a folder.
fn delete_text(
    name: &str,
    count: Option<usize>,
    link: bool,
    unsaved: &[String],
) -> (String, String) {
    let mut body = match count {
        _ if link => "It is a link; what it points to stays where it is.".to_string(),
        Some(1) => "It holds 1 file.".to_string(),
        Some(n) if n > COUNTED => "It holds more than 1,000 files.".to_string(),
        Some(n) => format!("It holds {n} files."),
        None => format!("You can restore it from the {BIN}."),
    };
    if !unsaved.is_empty() {
        body.push_str("\n\nNot saved yet: ");
        body.push_str(&unsaved.join(", "));
    }
    (format!("Move “{name}” to the {BIN}?"), body)
}

#[cfg(test)]
#[path = "tree_view_tests.rs"]
mod tests;
