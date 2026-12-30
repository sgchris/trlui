//! The row of open files.

use std::path::{Path, PathBuf};

use gpui::{
    App, ClipboardItem, Context, Entity, EventEmitter, FontWeight, InteractiveElement as _,
    IntoElement, MouseButton, ParentElement as _, Render, ScrollHandle, SharedString,
    Styled as _, Subscription, WeakEntity, Window, div,
    prelude::FluentBuilder as _, px,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_component::tab::{Tab, TabBar};
use gpui_component::{Sizable as _, h_flex};
use gpui_kit_assets::IconName;

use super::documents::{Close, Documents};
use crate::theme::{color, tokens};
use crate::ui::{cut_text, icon_button};

pub const TABS_HEIGHT: f32 = 36.0;
/// A longer name is cut; with the padding and the mark a tab stays at 200 px.
const NAME_WIDTH: f32 = 150.0;
/// The dot and the close button share this place.
const MARK: f32 = 16.0;

pub enum FileTabsEvent {
    Reveal(PathBuf),
}

/// Names for paths relative to the worktree: the file's own, with as much of
/// the folders before it as it takes to tell equal ones apart.
pub fn labels(paths: &[PathBuf]) -> Vec<String> {
    let parts: Vec<Vec<String>> = paths
        .iter()
        .map(|path| {
            path.components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect()
        })
        .collect();
    parts
        .iter()
        .enumerate()
        .map(|(i, own)| {
            let tail = |of: &[String], n: usize| of[of.len().saturating_sub(n)..].join("/");
            let shared = |n: usize| {
                let mine = tail(own, n);
                parts
                    .iter()
                    .enumerate()
                    .any(|(j, other)| j != i && tail(other, n) == mine)
            };
            let length = (1..own.len()).find(|&n| !shared(n)).unwrap_or(own.len());
            tail(own, length)
        })
        .collect()
}

/// One line of the menu of all open files.
#[derive(Debug, Clone, PartialEq)]
pub struct MenuRow {
    pub path: PathBuf,
    pub name: String,
    /// Relative to the worktree; empty at its root.
    pub folder: String,
    pub dirty: bool,
    pub active: bool,
}

fn relative(path: &Path, root: Option<&Path>) -> PathBuf {
    root.and_then(|root| path.strip_prefix(root).ok())
        .unwrap_or(path)
        .to_path_buf()
}

pub struct FileTabs {
    documents: Entity<Documents>,
    pub(super) scroll: ScrollHandle,
    /// The active tab and its place when it was last brought into view.
    shown: Option<(PathBuf, usize)>,
    overflowing: bool,
    _subscriptions: [Subscription; 2],
}

impl EventEmitter<FileTabsEvent> for FileTabs {}

impl FileTabs {
    pub fn new(documents: Entity<Documents>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let observe = cx.observe(&documents, |_, _, cx| cx.notify());
        // A narrower window may hide the active tab.
        let bounds = cx.observe_window_bounds(window, |this: &mut Self, _, cx| {
            this.shown = None;
            cx.notify();
        });
        Self {
            documents,
            scroll: ScrollHandle::new(),
            shown: None,
            overflowing: false,
            _subscriptions: [observe, bounds],
        }
    }

    /// All open files in tab order.
    pub fn menu_rows(&self, cx: &App) -> Vec<MenuRow> {
        let documents = self.documents.read(cx);
        let active = documents.active_path();
        documents
            .order()
            .iter()
            .map(|path| {
                let rel = relative(path, documents.root());
                MenuRow {
                    path: path.clone(),
                    name: rel
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned(),
                    folder: rel
                        .parent()
                        .map(|p| p.to_string_lossy().replace('\\', "/"))
                        .unwrap_or_default(),
                    dirty: documents.get(path).is_some_and(|d| d.read(cx).is_dirty(cx)),
                    active: active == Some(path),
                }
            })
            .collect()
    }

    fn close(&mut self, which: Close, window: &mut Window, cx: &mut Context<Self>) {
        self.documents
            .update(cx, |documents, cx| documents.close(which, window, cx));
    }

    fn tab(&self, ix: usize, row: &MenuRow, label: String, cx: &mut Context<Self>) -> Tab {
        let group: SharedString = format!("code-tab-{ix}").into();
        let (dirty, active, path) = (row.dirty, row.active, row.path.clone());
        let close = {
            let path = path.clone();
            Button::new(("code-tab-close", ix))
                .ghost()
                .xsmall()
                .icon(IconName::X)
                .tooltip("Close")
                // Only the one that shows: `Mod+W` closes the rest.
                .tab_stop(active && !dirty)
                .w(px(MARK))
                .h(px(MARK))
                .on_click(cx.listener(move |this, _, window, cx| {
                    // Or the tab would be chosen too.
                    cx.stop_propagation();
                    this.close(Close::One(path.clone()), window, cx);
                }))
        };
        let dot = div()
            .size(px(8.0))
            .rounded_full()
            .bg(color(tokens::ACCENT))
            .debug_selector(move || format!("code-tab-dot-{ix}"));
        let mark = div()
            .relative()
            .flex_none()
            .size(px(MARK))
            // Or the tab, or the view around it, would take the focus from the editor.
            .on_mouse_down(MouseButton::Left, |_, window, cx| {
                window.prevent_default();
                cx.stop_propagation();
            })
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .size(px(MARK))
                    .map(|cross| match (dirty, active) {
                        (false, true) => cross,
                        // Not `invisible`, which would take no click.
                        _ => cross
                            .opacity(0.0)
                            .group_hover(group.clone(), |cross| cross.opacity(1.0)),
                    })
                    .debug_selector(move || format!("code-tab-close-{ix}"))
                    .child(close),
            )
            .when(dirty, |mark| {
                mark.child(
                    div()
                        .absolute()
                        .top(px(4.0))
                        .left(px(4.0))
                        .group_hover(group.clone(), |dot| dot.opacity(0.0))
                        .child(dot),
                )
            });
        let content = h_flex()
            .gap(px(6.0))
            .child(
                cut_text(("code-tab-name", ix), label.clone())
                    .max_w(px(NAME_WIDTH))
                    .text_color(color(if active {
                        tokens::TEXT
                    } else {
                        tokens::TEXT_MUTED
                    }))
                    .when(active, |name| name.font_weight(FontWeight::MEDIUM)),
            )
            .child(mark);
        let middle = path.clone();
        Tab::new()
            .aria_label(label)
            .group(group)
            .debug_selector(move || format!("code-tab-{ix}"))
            // Behind the name, as the component paints over its own colours.
            .when(active, |tab| {
                tab.prefix(
                    div()
                        .absolute()
                        .inset_0()
                        .bg(color(tokens::SURFACE))
                        .border_b_2()
                        .border_color(color(tokens::ACCENT)),
                )
            })
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(move |this, _, window, cx| {
                    window.prevent_default();
                    this.close(Close::One(middle.clone()), window, cx);
                }),
            )
            .child(content)
    }

    /// The button that lists every open file.
    fn overflow(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let this = cx.weak_entity();
        h_flex()
            .h_full()
            .px(px(4.0))
            .debug_selector(|| "code-tabs-more".into())
            .child(
                icon_button("code-tabs-menu", IconName::ChevronDown)
                    .tooltip("All open files")
                    .dropdown_menu(move |menu, _, cx| {
                        let Some(tabs) = this.upgrade() else {
                            return menu;
                        };
                        let rows = tabs.read(cx).menu_rows(cx);
                        rows.into_iter()
                            .fold(menu.scrollable(true).max_h(px(480.0)), |menu, row| {
                                menu.item(menu_item(this.clone(), row))
                            })
                    }),
            )
    }
}

fn menu_item(this: WeakEntity<FileTabs>, row: MenuRow) -> PopupMenuItem {
    let (path, active) = (row.path.clone(), row.active);
    PopupMenuItem::element(move |_, _| {
        h_flex()
            .gap(px(8.0))
            .min_w_0()
            .child(row.name.clone())
            .child(
                cut_text(
                    SharedString::from(format!("code-menu-{}", row.path.display())),
                    row.folder.clone(),
                )
                .flex_1()
                .text_color(color(tokens::TEXT_MUTED)),
            )
            .when(row.dirty, |line| {
                line.child(
                    div()
                        .flex_none()
                        .size(px(8.0))
                        .rounded_full()
                        .bg(color(tokens::ACCENT)),
                )
            })
    })
    .checked(active)
    .on_click(move |_, window, cx| {
        this.update(cx, |this, cx| {
            this.documents
                .update(cx, |d, cx| d.activate(&path, window, cx));
        })
        .ok();
    })
}

/// The menu of one tab.
fn tab_menu(menu: PopupMenu, this: WeakEntity<FileTabs>, path: PathBuf) -> PopupMenu {
    let close = |label: &'static str, which: Close| {
        let this = this.clone();
        PopupMenuItem::new(label).on_click(move |_, window, cx| {
            this.update(cx, |this, cx| this.close(which.clone(), window, cx))
                .ok();
        })
    };
    let copy = |label: &'static str, relative_path: bool| {
        let (this, path) = (this.clone(), path.clone());
        PopupMenuItem::new(label).on_click(move |_, _, cx| {
            this.update(cx, |this, cx| {
                let root = this.documents.read(cx).root();
                let text = if relative_path {
                    relative(&path, root)
                } else {
                    path.clone()
                };
                cx.write_to_clipboard(ClipboardItem::new_string(
                    text.to_string_lossy().into_owned(),
                ));
            })
            .ok();
        })
    };
    let reveal = {
        let (this, path) = (this.clone(), path.clone());
        PopupMenuItem::new("Show in the tree").on_click(move |_, _, cx| {
            this.update(cx, |_, cx| cx.emit(FileTabsEvent::Reveal(path.clone())))
                .ok();
        })
    };
    menu.item(close("Close", Close::One(path.clone())))
        .item(close("Close others", Close::Others(path.clone())))
        .item(close("Close to the right", Close::ToTheRight(path.clone())))
        .item(close("Close saved", Close::Saved))
        .item(close("Close all", Close::All))
        .separator()
        .item(copy("Copy path", false))
        .item(copy("Copy relative path", true))
        .item(reveal)
}

impl Render for FileTabs {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rows = self.menu_rows(cx);
        if rows.is_empty() {
            self.shown = None;
            return div();
        }
        let root = self.documents.read(cx).root().map(Path::to_path_buf);
        let paths: Vec<PathBuf> = rows
            .iter()
            .map(|r| relative(&r.path, root.as_deref()))
            .collect();
        let labels = labels(&paths);
        let active = rows.iter().position(|r| r.active);
        // Once for each change, so that scrolling away by hand sticks.
        let now = active.map(|i| (rows[i].path.clone(), i));
        if now != self.shown
            && let Some(at) = active
        {
            self.scroll.scroll_to_item(at);
        }
        self.shown = now;
        // Known only after layout.
        let overflowing = self.scroll.max_offset().x > px(0.0);
        self.overflowing = overflowing;
        let (handle, view) = (self.scroll.clone(), cx.entity_id());
        window.on_next_frame(move |_, cx| {
            if (handle.max_offset().x > px(0.0)) != overflowing {
                cx.notify(view);
            }
        });
        let tabs: Vec<Tab> = rows
            .iter()
            .zip(labels)
            .enumerate()
            .map(|(ix, (row, label))| self.tab(ix, row, label, cx))
            .collect();
        let order: Vec<PathBuf> = rows.iter().map(|r| r.path.clone()).collect();
        let (clicked, menu_paths) = (order.clone(), order);
        let (click, reorder, menu) = (cx.weak_entity(), cx.weak_entity(), cx.weak_entity());
        let bar = TabBar::new("code-file-tabs")
            .w_full()
            .h(px(TABS_HEIGHT))
            .bg(color(tokens::CHROME))
            .track_scroll(&self.scroll)
            .when_some(active, |bar, active| bar.selected_index(active))
            .on_click(move |&ix, window, cx| {
                let Some(path) = clicked.get(ix) else {
                    return;
                };
                click
                    .update(cx, |this, cx| {
                        this.documents
                            .update(cx, |d, cx| d.activate(path, window, cx));
                    })
                    .ok();
            })
            .on_reorder(move |from, to, _, cx| {
                reorder
                    .update(cx, |this, cx| {
                        this.documents.update(cx, |d, cx| d.move_tab(from, to, cx));
                    })
                    .ok();
            })
            .context_menu(move |ix, popup, _, _| match menu_paths.get(ix) {
                Some(path) => tab_menu(popup, menu.clone(), path.clone()),
                None => popup,
            })
            .when(self.overflowing, |bar| bar.suffix(self.overflow(cx)))
            .children(tabs);
        div()
            .w_full()
            .min_w_0()
            .flex_none()
            .debug_selector(|| "code-file-tabs".into())
            .child(bar)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn named(paths: &[&str]) -> Vec<String> {
        labels(&paths.iter().map(PathBuf::from).collect::<Vec<_>>())
    }

    #[test]
    fn equal_names_show_what_tells_them_apart() {
        assert_eq!(
            named(&["a/x/mod.rs", "b/x/mod.rs", "mod.rs"]),
            ["a/x/mod.rs", "b/x/mod.rs", "mod.rs"]
        );
        assert_eq!(
            named(&["core/mod.rs", "app/mod.rs", "app/lib.rs"]),
            ["core/mod.rs", "app/mod.rs", "lib.rs"]
        );
        assert_eq!(named(&["src/deep/a.rs"]), ["a.rs"]);
    }
}
