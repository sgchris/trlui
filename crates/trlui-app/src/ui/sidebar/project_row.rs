use gpui_kit_assets::IconName;
use gpui::{
    AppContext as _, Focusable as _,
    AnyElement, Context, FontWeight, InteractiveElement, IntoElement, ParentElement,
    Render, StatefulInteractiveElement, Styled, Window, div, px,
};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_component::Sizable as _;
use trlui_core::ids::ProjectId;

use super::{PROJECT_GAP, RenameTarget, Renaming, RowKey, SidebarView, row_body, row_shell};
use crate::theme::{META_FONT_SIZE, PROJECT_FONT_SIZE, color, tokens};
use crate::ui::{cut_text, icon, icon_button, modals};

/// A project header being dragged; it draws the label that follows the pointer.
#[derive(Clone)]
pub(super) struct DraggedProject {
    pub id: ProjectId,
    name: String,
}

impl Render for DraggedProject {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px(px(12.0))
            .py(px(4.0))
            .rounded(px(6.0))
            .border_1()
            .border_color(color(tokens::BORDER))
            .bg(color(tokens::SURFACE))
            .text_color(color(tokens::TEXT))
            .text_size(px(PROJECT_FONT_SIZE))
            .font_weight(FontWeight::BOLD)
            .child(self.name.clone())
    }
}

impl SidebarView {
    pub(super) fn start_rename(&mut self, pid: &ProjectId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(name) = self
            .app_state
            .read(cx)
            .config()
            .projects
            .iter()
            .find(|p| &p.id == pid)
            .map(|p| p.name.clone())
        else {
            return;
        };
        let input = cx.new(|cx| InputState::new(window, cx).default_value(name));
        let sub = cx.subscribe_in(&input, window, |this, _, ev: &InputEvent, _, cx| {
            if matches!(ev, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                this.commit_rename(cx);
            }
        });
        let handle = input.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
        self.renaming = Some(Renaming {
            target: RenameTarget::Project(pid.clone()),
            input,
            _sub: sub,
        });
        cx.notify();
    }

    pub(super) fn commit_rename(&mut self, cx: &mut Context<Self>) {
        let Some(r) = self.renaming.take() else {
            return;
        };
        let value = r.input.read(cx).value();
        self.app_state.update(cx, |s, cx| match &r.target {
            RenameTarget::Project(pid) => {
                s.rename_project(pid, &value, cx);
            }
            RenameTarget::Session(id) => {
                s.rename_session(id, &value, cx);
            }
            RenameTarget::Terminal(id) => {
                s.rename_terminal(*id, &value, cx);
            }
        });
        cx.notify();
    }

    pub(super) fn cancel_rename(&mut self, cx: &mut Context<Self>) {
        self.renaming = None;
        cx.notify();
    }

    pub(super) fn render_project_row(
        &mut self,
        pid: &ProjectId,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (name, missing, expanded, first) = {
            let st = self.app_state.read(cx);
            let name = st
                .config()
                .projects
                .iter()
                .find(|p| &p.id == pid)
                .map(|p| p.name.clone())
                .unwrap_or_default();
            let first = st.config().projects.first().is_some_and(|p| &p.id == pid);
            (name, st.is_project_missing(pid), st.is_expanded(pid), first)
        };
        let focused = self.focused_row.as_ref() == Some(&RowKey::Project(pid.clone()));
        let state = self.app_state.clone();
        let view = cx.entity();
        let renaming_here = self.renaming.as_ref().filter(|r| r.target == RenameTarget::Project(pid.clone()));

        let chevron = div()
            .id(format!("chev-{pid}"))
            .w(px(30.0))
            .flex_none()
            .flex()
            .justify_center()
            .children((!missing).then(|| {
                let name = if expanded { IconName::ChevronDown } else { IconName::ChevronRight };
                icon(name, tokens::TEXT_MUTED)
            }))
            .on_click({
                let (state, pid) = (state.clone(), pid.clone());
                move |_, _, cx| {
                    // Letting go of a dragged header over itself is not a click.
                    if !cx.has_active_drag() && !state.read(cx).is_project_missing(&pid) {
                        let open = state.read(cx).is_expanded(&pid);
                        state.update(cx, |s, cx| s.set_expanded(&pid, !open, cx));
                    }
                }
            });

        let title: AnyElement = if let Some(r) = renaming_here {
            div()
                .flex_1()
                .min_w_0()
                .on_key_down(cx.listener(|this, ev: &gpui::KeyDownEvent, _, cx| {
                    if ev.keystroke.key == "escape" {
                        this.cancel_rename(cx);
                    }
                }))
                .child(Input::new(&r.input).small())
                .into_any_element()
        } else {
            let mut t = div()
                .id(format!("pname-{pid}"))
                .flex_1()
                .min_w_0()
                .text_size(px(PROJECT_FONT_SIZE))
                .font_weight(FontWeight::BOLD)
                .child(cut_text(format!("pname-cut-{pid}"), name.clone()))
                .on_click({
                    let (view, state, pid) = (view.clone(), state.clone(), pid.clone());
                    move |ev, window, cx| {
                        if cx.has_active_drag() {
                            return;
                        }
                        if ev.click_count() >= 2 {
                            view.update(cx, |this, cx| this.start_rename(&pid, window, cx));
                        } else if !state.read(cx).is_project_missing(&pid) {
                            let open = state.read(cx).is_expanded(&pid);
                            state.update(cx, |s, cx| s.set_expanded(&pid, !open, cx));
                        }
                    }
                });
            if missing {
                t = t.text_color(color(tokens::TEXT_MUTED));
            }
            t.into_any_element()
        };

        let group = format!("row-proj-{pid}");
        let mut row = row_body(group.clone(), false, focused)
            .h(px(36.0))
            .child(chevron)
            .child(title);
        if missing {
            row = row.child(
                div()
                    .text_size(px(META_FONT_SIZE))
                    .text_color(color(tokens::TEXT_MUTED))
                    .child("Missing"),
            );
        } else {
            row = row.child(
                icon_button(format!("add-wt-{pid}"), IconName::Plus)
                    .tooltip("Add worktree")
                    .dropdown_menu({
                        let (state, pid) = (state.clone(), pid.clone());
                        move |menu, _, _| {
                            let (s1, p1) = (state.clone(), pid.clone());
                            let (s2, p2) = (state.clone(), pid.clone());
                            menu.item(PopupMenuItem::new("New Worktree…").on_click(
                                move |_, window, cx| {
                                    modals::new_worktree::open(s1.clone(), p1.clone(), window, cx)
                                },
                            ))
                            .item(PopupMenuItem::new("Attach Existing Worktree…").on_click(
                                move |_, window, cx| {
                                    modals::attach_worktree::open(s2.clone(), p2.clone(), window, cx)
                                },
                            ))
                        }
                    }),
            );
        }
        let row = row.child(
            icon_button(format!("more-proj-{pid}"), IconName::Ellipsis)
                .tooltip("Project actions")
                .dropdown_menu({
                    let (state, pid, view) = (state.clone(), pid.clone(), view.clone());
                    move |menu, _, _| {
                        let (s, p) = (state.clone(), pid.clone());
                        let (v, p2) = (view.clone(), pid.clone());
                        let mut menu = menu;
                        if !missing {
                            menu = menu.item(PopupMenuItem::new("Rename Project").on_click(
                                move |_, window, cx| {
                                    v.update(cx, |this, cx| this.start_rename(&p2, window, cx))
                                },
                            ));
                        }
                        menu.item(PopupMenuItem::new("Remove Project from Trlui").on_click(
                            move |_, window, cx| {
                                modals::confirm::open_remove_project(
                                    s.clone(),
                                    p.clone(),
                                    window,
                                    cx,
                                )
                            },
                        ))
                    }
                }),
        );
        let mut shell = row_shell(group)
            .debug_selector(|| format!("proj-{pid}"))
            .pt(px(4.0))
            .child(row);
        // While renaming, dragging selects text in the input.
        if renaming_here.is_none() {
            let dragged = DraggedProject { id: pid.clone(), name };
            shell = shell.on_drag(dragged, |d, _, _, cx| cx.new(|_| d.clone()));
        }
        if first {
            return shell.into_any_element();
        }
        // A rule across the sidebar separates each project from the one above.
        div()
            .w_full()
            .mt(px(PROJECT_GAP))
            .pt(px(4.0))
            .border_t_1()
            .border_color(color(tokens::RAIL))
            .child(shell)
            .into_any_element()
    }
}
