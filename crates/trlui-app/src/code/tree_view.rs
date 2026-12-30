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

use super::name_of;
use super::name_input::{NameInput, Target, destination};
use super::search_view::sidebar_switch;
use super::state::CodeState;
use crate::shell::confirm::{ConfirmSpec, open_confirm};
use crate::shell::toast::{Toast, ToastKind};
use crate::theme::{META_FONT_SIZE, color, tokens};
use crate::ui::{cut_text, icon, icon_button};

mod render;

mod naming;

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
    /// The file open in the editor, which the tree shows.
    open: Option<PathBuf>,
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
            open: None,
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

    /// Reveal the open file when it is another one than before.
    pub fn follow(&mut self, path: Option<&Path>, cx: &mut Context<Self>) {
        if self.open.as_deref() != path {
            self.open = path.map(Path::to_path_buf);
            self.show_open(cx);
        }
    }

    /// Reveal `path`, the file just shown in the editor.
    pub fn shown(&mut self, path: &Path, cx: &mut Context<Self>) {
        self.open = Some(path.to_path_buf());
        self.show_open(cx);
    }

    fn show_open(&mut self, cx: &mut Context<Self>) {
        if let Some(path) = self.open.clone() {
            self.reveal(&path, cx);
        }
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
        // An open menu acts on the selected row, which is about to be another.
        self.menu = None;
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
        self.show_open(cx);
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
}

#[cfg(test)]
impl TreeView {
    pub(super) fn selected(&self) -> Option<&Path> {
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
