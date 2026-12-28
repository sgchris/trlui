//! Everything below the title bar while the Code tab is shown.

use std::rc::Rc;

use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, FocusHandle, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, Styled as _,
    Subscription, Window, div, px,
};
use gpui_component::button::Button;
use gpui_component::resizable::{ResizableState, h_resizable, resizable_panel};
use gpui_component::{WindowExt as _, v_flex};

use super::bars;
use super::document::Content;
use super::documents::{Close, Documents, DocumentsEvent};
use super::editor::{
    self, CloseFile, NextTab, PreviousTab, ReopenClosed, Save, SaveAll,
};
use super::file_tabs::{FileTabs, FileTabsEvent};
use super::state::{CodeEvent, CodeState};
use super::top_bar::TopBar;
use super::tree_view::{TreeEvent, TreeView};
use crate::theme::{color, tokens};

const SIDEBAR_MIN: f32 = 200.0;
const SIDEBAR_MAX: f32 = 520.0;

pub struct CodeView {
    state: Entity<CodeState>,
    top_bar: Entity<TopBar>,
    tree: Entity<TreeView>,
    documents: Entity<Documents>,
    file_tabs: Entity<FileTabs>,
    split: Entity<ResizableState>,
    /// Keeps actions dispatching through this view when nothing else is focused.
    focus: FocusHandle,
    _subscriptions: [Subscription; 6],
}

/// What is shown instead of a file that can't be edited.
fn unreadable(problem: gpui::SharedString, path: &std::path::Path) -> AnyElement {
    let path = path.to_path_buf();
    v_flex()
        .size_full()
        .items_center()
        .justify_center()
        .gap(px(12.0))
        .px(px(24.0))
        .debug_selector(|| "code-unreadable".into())
        .child(div().text_color(color(tokens::TEXT_MUTED)).child(problem))
        .child(
            Button::new("code-open-default")
                .outline()
                .label("Open in default app")
                .on_click(move |_, _, cx| cx.open_with_system(&path)),
        )
        .into_any_element()
}

/// A centred, muted message in place of content.
fn message(selector: &'static str, text: &'static str) -> AnyElement {
    div()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .px(px(24.0))
        .text_color(color(tokens::TEXT_MUTED))
        .child(div().debug_selector(move || selector.into()).child(text))
        .into_any_element()
}

impl CodeView {
    pub fn new(state: Entity<CodeState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let observe = cx.observe(&state, |_, _, cx| cx.notify());
        let events = cx.subscribe_in(&state, window, |_, _, event: &CodeEvent, window, cx| {
            if let CodeEvent::Toast(toast) = event {
                window.push_notification(toast.clone().notification(), cx);
            }
        });
        let top_bar = cx.new(|cx| TopBar::new(state.clone(), window, cx));
        let documents = cx.new(|cx| Documents::new(state.clone(), window, cx));
        let unsaved = {
            let documents = documents.clone();
            Rc::new(move |path: &std::path::Path, cx: &App| {
                documents.read(cx).unsaved_in(path, cx)
            })
        };
        let tree = cx.new(|cx| TreeView::new(state.clone(), unsaved, window, cx));
        let tree_events = cx.subscribe_in(&tree, window, |this, _, event, window, cx| {
            this.documents.update(cx, |documents, cx| match event {
                TreeEvent::Open { path, keep_focus } => {
                    documents.open_with(path.clone(), None, !keep_focus, window, cx)
                }
                TreeEvent::Renamed { from, to } => documents.renamed(from, to, cx),
                TreeEvent::Deleted(path) => documents.removed(path, cx),
                TreeEvent::Changed(changes) => documents.disk_changed(changes, cx),
            });
        });
        let file_tabs = cx.new(|cx| FileTabs::new(documents.clone(), window, cx));
        let reveals = cx.subscribe(&file_tabs, |this, _, event: &FileTabsEvent, cx| {
            let FileTabsEvent::Reveal(path) = event;
            this.tree.update(cx, |tree, cx| tree.reveal(path, cx));
        });
        let shown = cx.observe(&documents, |_, _, cx| cx.notify());
        let changes = cx.subscribe_in(&documents, window, |this, _, event, window, cx| {
            match event {
                DocumentsEvent::Toast(toast) => {
                    window.push_notification(toast.clone().notification(), cx);
                }
                _ => {
                    let roots = this.documents.read(cx).dirty_roots(cx);
                    this.state.update(cx, |state, cx| state.hold(&roots, cx));
                    this.top_bar.update(cx, |bar, cx| bar.mark_unsaved(roots, cx));
                    cx.notify();
                }
            }
        });
        Self {
            state,
            top_bar,
            tree,
            documents,
            file_tabs,
            split: cx.new(|_| ResizableState::default()),
            focus: cx.focus_handle(),
            _subscriptions: [observe, events, tree_events, reveals, shown, changes],
        }
    }

    pub fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }

    pub fn documents(&self) -> &Entity<Documents> {
        &self.documents
    }

    #[cfg(test)]
    pub fn file_tabs_view(&self) -> &Entity<FileTabs> {
        &self.file_tabs
    }

    /// The file tree and the search.
    fn sidebar_body(&mut self, _cx: &mut Context<Self>) -> Option<AnyElement> {
        Some(self.tree.clone().into_any_element())
    }

    /// The row of open files and the breadcrumb.
    fn file_tabs(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let documents = self.documents.read(cx);
        documents.active()?;
        Some(
            v_flex()
                .flex_none()
                .min_w_0()
                .child(self.file_tabs.clone())
                .children(bars::breadcrumb(documents, cx))
                .children(bars::change_bar(&self.documents, cx))
                .into_any_element(),
        )
    }

    fn editor(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let Some(doc) = self.documents.read(cx).active() else {
            return message("code-no-file", "No file open");
        };
        let doc = doc.read(cx);
        match (&doc.content, doc.editor()) {
            (Content::Failed(problem), _) => unreadable(problem.clone(), doc.path()),
            (_, Some(state)) => editor::view(state, doc.language).into_any_element(),
            // On its way.
            _ => div().size_full().into_any_element(),
        }
    }

    fn status_bar(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        bars::status_bar(self.documents.read(cx), cx)
    }

    /// What floats above everything, such as quick open.
    fn overlay(&mut self, _cx: &mut Context<Self>) -> Option<AnyElement> {
        None
    }

    /// Why the chosen worktree can't be worked on.
    fn problem(&self, cx: &App) -> Option<(&'static str, &'static str)> {
        let state = self.state.read(cx);
        if state.worktrees().is_empty() {
            Some((
                "code-empty-none",
                "Add a project in AI Sessions to edit its files here.",
            ))
        } else if state.is_gone() {
            Some((
                "code-empty-gone",
                "This worktree is no longer in AI Sessions. Choose another one.",
            ))
        } else if state.root().is_none() {
            Some((
                "code-empty-missing",
                "This worktree is missing on disk. Choose another one.",
            ))
        } else {
            None
        }
    }

    fn body(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let problem = self.problem(cx);
        // Unsaved text stays in reach, whatever happened to its worktree.
        let documents = self.documents.read(cx);
        let unsaved = documents
            .order()
            .iter()
            .any(|p| documents.get(p).is_some_and(|d| d.read(cx).is_dirty(cx)));
        if let Some((selector, text)) = problem
            && !unsaved
        {
            return message(selector, text);
        }
        let state = self.state.read(cx);
        let width = state.sidebar_width().clamp(SIDEBAR_MIN, SIDEBAR_MAX);
        let sidebar = v_flex()
            .size_full()
            .bg(color(tokens::CHROME))
            .debug_selector(|| "code-sidebar".into())
            .children(match problem {
                Some((selector, text)) => Some(message(selector, text)),
                None => self.sidebar_body(cx),
            });
        let main = v_flex()
            .size_full()
            .min_w_0()
            .bg(color(tokens::SURFACE))
            .children(self.file_tabs(cx))
            .child(div().flex_1().min_h_0().child(self.editor(cx)))
            .children(self.status_bar(cx));
        let this = cx.entity().downgrade();
        h_resizable("code-split")
            .with_state(&self.split)
            .on_resize(move |split, _, cx| {
                let Some(&width) = split.read(cx).sizes().first() else {
                    return;
                };
                this.update(cx, |this, cx| {
                    this.state
                        .update(cx, |state, cx| state.set_sidebar_width(width.into(), cx));
                })
                .ok();
            })
            .child(
                resizable_panel()
                    .size(px(width))
                    .size_range(px(SIDEBAR_MIN)..px(SIDEBAR_MAX))
                    .child(sidebar),
            )
            .child(resizable_panel().child(main))
            .into_any_element()
    }
}

impl Render for CodeView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .size_full()
            .relative()
            .key_context("Code")
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &Save, _, cx| {
                this.documents.update(cx, |d, cx| {
                    if let Some(path) = d.active_path().map(|p| p.to_path_buf()) {
                        d.save(&path, false, cx).detach();
                    }
                });
            }))
            .on_action(cx.listener(|this, _: &SaveAll, _, cx| {
                this.documents
                    .update(cx, |d, cx| d.save_all(cx).detach());
            }))
            .on_action(cx.listener(|this, _: &CloseFile, window, cx| {
                let path = this.documents.read(cx).active_path().map(|p| p.to_path_buf());
                match path {
                    Some(path) => this.documents.update(cx, |d, cx| {
                        d.close(Close::One(path), window, cx)
                    }),
                    // Whatever the key does otherwise.
                    None => cx.propagate(),
                }
            }))
            .on_action(cx.listener(|this, _: &NextTab, window, cx| {
                this.documents
                    .update(cx, |d, cx| d.step(true, window, cx));
            }))
            .on_action(cx.listener(|this, _: &PreviousTab, window, cx| {
                this.documents
                    .update(cx, |d, cx| d.step(false, window, cx));
            }))
            .on_action(cx.listener(|this, _: &ReopenClosed, window, cx| {
                this.documents
                    .update(cx, |d, cx| d.reopen_closed(window, cx));
            }))
            .child(self.top_bar.clone())
            .child(div().flex_1().min_h_0().child(self.body(cx)))
            .children(self.overlay(cx))
    }
}

#[cfg(test)]
mod tests {
    use gpui::{TestAppContext, VisualTestContext};
    use trlui_core::TrluiPaths;

    use super::*;
    use crate::code::test_support::{FakeSource, worktree};
    use crate::code::worktrees::KnownWorktree;

    fn open<'a>(
        cx: &'a mut TestAppContext,
        list: Vec<KnownWorktree>,
        file: Option<&str>,
    ) -> (FakeSource, &'a mut VisualTestContext, tempfile::TempDir) {
        cx.update(gpui_component::init);
        let dir = tempfile::tempdir().unwrap();
        let paths = TrluiPaths::from_base(dir.path().join(".trlui"));
        if let Some(text) = file {
            std::fs::create_dir_all(paths.base()).unwrap();
            std::fs::write(paths.base().join("code.json"), text).unwrap();
        }
        let source = FakeSource::new(list, None, cx);
        let handed = Rc::new(source.clone());
        let (_, cx) = cx.add_window_view(|window, cx| {
            let state = cx.new(|cx| CodeState::new(paths, handed, cx));
            let view = cx.new(|cx| CodeView::new(state, window, cx));
            gpui_component::Root::new(view, window, cx)
        });
        cx.run_until_parked();
        (source, cx, dir)
    }

    fn one() -> Vec<KnownWorktree> {
        vec![
            worktree("trlui", "master", "/a"),
            worktree("trlui", "editor", "/b"),
        ]
    }

    const EMPTY: [&str; 4] = [
        "code-empty-none",
        "code-empty-gone",
        "code-empty-missing",
        "code-no-file",
    ];

    fn shown(cx: &mut VisualTestContext) -> Vec<&'static str> {
        EMPTY
            .into_iter()
            .filter(|s| cx.debug_bounds(s).is_some())
            .collect()
    }

    #[gpui::test]
    fn the_message_fits_what_is_chosen(cx: &mut TestAppContext) {
        let (source, cx, _dir) = open(cx, one(), None);
        assert_eq!(shown(cx), ["code-no-file"]);
        assert!(cx.debug_bounds("code-sidebar").is_some());

        source.change(cx, |list| list[0].missing = true);
        // The automatic choice moved on; nothing to say.
        assert_eq!(shown(cx), ["code-no-file"]);
        source.change(cx, |list| list[1].missing = true);
        assert_eq!(shown(cx), ["code-empty-missing"]);
        source.change(cx, |list| {
            list.remove(1);
        });
        assert_eq!(shown(cx), ["code-empty-gone"]);
        assert!(cx.debug_bounds("code-sidebar").is_none());
        source.change(cx, |list| list.clear());
        assert_eq!(shown(cx), ["code-empty-none"]);
    }

    #[gpui::test]
    fn the_sidebar_takes_the_saved_width(cx: &mut TestAppContext) {
        let (_, cx, _dir) = open(cx, one(), Some(r#"{"sidebar_width":340}"#));
        let width = cx.debug_bounds("code-sidebar").unwrap().size.width;
        assert_eq!(f32::from(width).round(), 340.0);
    }

    #[gpui::test]
    fn a_problem_with_the_file_is_notified(cx: &mut TestAppContext) {
        let (_, cx, _dir) = open(cx, one(), Some("{ nope"));
        cx.update(|window, cx| {
            assert_eq!(window.notifications(cx).len(), 1);
        });
    }
}
