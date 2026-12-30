use std::time::Duration;

use gpui_kit_assets::IconName;
use gpui::{
    Animation, AnimationExt as _, AnyElement, AppContext as _, Context, Focusable as _,
    InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement, Styled, Window,
    div, px,
};
use gpui_component::Sizable as _;
use gpui_component::h_flex;
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::menu::{ContextMenuExt as _, PopupMenuItem};
use trlui_core::ids::{ProjectId, SessionId, WorktreeId};

use super::{
    RenameTarget, Renaming, RowKey, SidebarView, archived_label, archived_sessions, rail_cell,
    row_body, row_shell,
};
use crate::state::{ActiveView, TerminalRowId};
use crate::theme::{META_FONT_SIZE, Status, color, tokens};
use crate::ui::{cut_text, icon, icon_button, modals};

/// The session's node on the branch rail: its shape and colour are the status.
pub(crate) fn status_node(id: &SessionId, status: Status) -> AnyElement {
    let dot = || div().size(px(9.0)).rounded_full();
    match status {
        Status::Idle => dot()
            .border_2()
            .border_color(color(status.hex()))
            .bg(color(tokens::CHROME))
            .into_any_element(),
        Status::Running => dot()
            .bg(color(status.hex()))
            .with_animation(
                format!("pulse-{id}"),
                Animation::new(Duration::from_millis(1200)).repeat(),
                |el, t| el.opacity(0.4 + 0.6 * (1.0 - (2.0 * t - 1.0).abs())),
            )
            .into_any_element(),
        Status::Waiting => dot().bg(color(status.hex())).into_any_element(),
        Status::Error => icon(IconName::CircleX, status.hex()).size(px(14.0)).into_any_element(),
    }
}

impl SidebarView {
    pub(super) fn start_session_rename(
        &mut self,
        id: &SessionId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(title) = self
            .app_state
            .read(cx)
            .config()
            .projects
            .iter()
            .flat_map(|p| &p.worktrees)
            .flat_map(|w| &w.sessions)
            .find(|s| &s.id == id)
            .map(|s| s.title.clone())
        else {
            return;
        };
        let input = cx.new(|cx| InputState::new(window, cx).default_value(title));
        let sub = cx.subscribe_in(&input, window, |this, _, ev: &InputEvent, _, cx| {
            if matches!(ev, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                this.commit_rename(cx);
            }
        });
        let handle = input.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
        self.renaming = Some(Renaming {
            target: RenameTarget::Session(id.clone()),
            input,
            _sub: sub,
        });
        cx.notify();
    }

    pub(super) fn render_session_row(
        &mut self,
        id: &SessionId,
        archived: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (title, status, selected) = {
            let st = self.app_state.read(cx);
            let title = st
                .config()
                .projects
                .iter()
                .flat_map(|p| &p.worktrees)
                .flat_map(|w| &w.sessions)
                .find(|s| &s.id == id)
                .map(|s| s.title.clone())
                .unwrap_or_default();
            (
                title,
                st.session_status(id),
                st.active_view() == &ActiveView::Session(id.clone()),
            )
        };
        let key = if archived {
            RowKey::ArchivedSession(id.clone())
        } else {
            RowKey::Session(id.clone())
        };
        let focused = self.focused_row.as_ref() == Some(&key);
        let state = self.app_state.clone();
        let group = format!("row-sess-{id}");
        let renaming_here = self
            .renaming
            .as_ref()
            .filter(|r| r.target == RenameTarget::Session(id.clone()));
        let view = cx.entity();
        let name: AnyElement = if let Some(r) = renaming_here {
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
            let mut n = cut_text(format!("sess-name-{id}"), title)
                .flex_1()
                .debug_selector(move || format!("sess-name-{id}"));
            if archived {
                n = n.text_color(color(tokens::TEXT_MUTED));
            }
            n.into_any_element()
        };
        let actions = if archived {
            h_flex()
                .child(
                    icon_button(format!("unarch-{id}"), IconName::ArchiveRestore)
                        .tooltip("Unarchive")
                        .on_click({
                            let (s, id) = (state.clone(), id.clone());
                            move |_, _, cx| {
                                cx.stop_propagation();
                                s.update(cx, |s, cx| s.unarchive_session(&id, cx))
                            }
                        }),
                )
                .child(
                    icon_button(format!("del-sess-{id}"), IconName::Trash)
                        .tooltip("Delete permanently")
                        .on_click({
                            let (s, id) = (state.clone(), id.clone());
                            move |_, window, cx| {
                                cx.stop_propagation();
                                modals::confirm::open_delete_session(s.clone(), id.clone(), window, cx)
                            }
                        }),
                )
        } else {
            h_flex().child(
                icon_button(format!("arch-{id}"), IconName::Archive)
                    .tooltip("Archive")
                    .on_click({
                        let (s, id) = (state.clone(), id.clone());
                        move |_, _, cx| {
                            cx.stop_propagation();
                            s.update(cx, |s, cx| s.archive_session(&id, cx))
                        }
                    }),
            )
        };
        let actions = actions.invisible().group_hover(group.clone(), |s| s.visible());
        let node = if archived {
            icon(IconName::Archive, tokens::TEXT_MUTED).size(px(14.0)).into_any_element()
        } else {
            status_node(id, status)
        };
        let mut body = row_body(group.clone(), selected, focused)
            .h(px(30.0))
            .pl(px(14.0))
            .child(name);
        if !archived && status == Status::Waiting {
            body = body.child(
                div()
                    .flex_none()
                    .px(px(8.0))
                    .rounded_full()
                    .bg(color(tokens::WARNING_BG))
                    .text_size(px(META_FONT_SIZE))
                    .text_color(color(tokens::WARNING_TEXT))
                    .child("Reply"),
            );
        }
        row_shell(group)
            .h(px(32.0))
            .child(rail_cell(node))
            .child(body.child(actions))
            .on_click({
                let (s, v, id) = (state.clone(), view.clone(), id.clone());
                move |ev, window, cx| {
                    if ev.click_count() >= 2 && !archived {
                        v.update(cx, |this, cx| this.start_session_rename(&id, window, cx));
                    } else {
                        s.update(cx, |s, cx| s.select_session(id.clone(), cx));
                    }
                }
            })
            .context_menu({
                let (s, v, id) = (state, view, id.clone());
                move |menu, _, _| {
                    if archived {
                        let (s1, id1) = (s.clone(), id.clone());
                        let (s2, id2) = (s.clone(), id.clone());
                        menu.item(PopupMenuItem::new("Unarchive").on_click(move |_, _, cx| {
                            s1.update(cx, |s, cx| s.unarchive_session(&id1, cx))
                        }))
                        .item(PopupMenuItem::new("Delete Permanently").on_click(
                            move |_, window, cx| {
                                modals::confirm::open_delete_session(
                                    s2.clone(),
                                    id2.clone(),
                                    window,
                                    cx,
                                )
                            },
                        ))
                    } else {
                        let (v1, id1) = (v.clone(), id.clone());
                        let (s2, id2) = (s.clone(), id.clone());
                        menu.item(PopupMenuItem::new("Rename").on_click(move |_, window, cx| {
                            v1.update(cx, |this, cx| this.start_session_rename(&id1, window, cx))
                        }))
                        .item(PopupMenuItem::new("Archive").on_click(move |_, _, cx| {
                            s2.update(cx, |s, cx| s.archive_session(&id2, cx))
                        }))
                    }
                }
            })
            .into_any_element()
    }

    pub(super) fn start_terminal_rename(
        &mut self,
        tid: TerminalRowId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(title) = self
            .app_state
            .read(cx)
            .terminal_entity(tid)
            .map(|e| e.read(cx).title().to_string())
        else {
            return;
        };
        let input = cx.new(|cx| InputState::new(window, cx).default_value(title));
        let sub = cx.subscribe_in(&input, window, |this, _, ev: &InputEvent, _, cx| {
            if matches!(ev, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                this.commit_rename(cx);
            }
        });
        let handle = input.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
        self.renaming = Some(Renaming {
            target: RenameTarget::Terminal(tid),
            input,
            _sub: sub,
        });
        cx.notify();
    }

    pub(super) fn render_terminal_row(
        &mut self,
        wid: &WorktreeId,
        tid: TerminalRowId,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (summary, selected) = {
            let st = self.app_state.read(cx);
            (
                st.terminals_for(wid, cx).into_iter().find(|t| t.id == tid),
                st.active_view() == &ActiveView::Terminal(tid),
            )
        };
        let Some(t) = summary else {
            return div().into_any_element();
        };
        let focused = self.focused_row.as_ref() == Some(&RowKey::Terminal(wid.clone(), tid));
        let group = format!("row-term-{wid}-{}", tid.0);
        let state = self.app_state.clone();
        let view = cx.entity();
        let renaming_here = self
            .renaming
            .as_ref()
            .filter(|r| r.target == RenameTarget::Terminal(tid));
        let name: AnyElement = if let Some(r) = renaming_here {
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
            let cut = cut_text(format!("term-name-{wid}-{}", tid.0), t.title.clone());
            let mut n = div().flex_1().min_w_0().child(cut);
            if t.exited {
                n = n.text_color(color(tokens::TEXT_MUTED));
            }
            n.into_any_element()
        };
        let close = icon_button(format!("close-term-{wid}-{}", tid.0), IconName::Close)
            .tooltip("Close terminal")
            .on_click({
                let s = state.clone();
                move |_, window, cx| {
                    cx.stop_propagation();
                    request_close_terminal(s.clone(), tid, window, cx);
                }
            });
        let body = row_body(group.clone(), selected, focused)
            .h(px(30.0))
            .pl(px(14.0))
            .child(name)
            .child(
                h_flex()
                    .child(close)
                    .invisible()
                    .group_hover(group.clone(), |s| s.visible()),
            );
        row_shell(group)
            .h(px(32.0))
            .child(rail_cell(icon(IconName::SquareTerminal, tokens::TEXT_MUTED).size(px(14.0))))
            .child(body)
            .on_click({
                let (s, v) = (state.clone(), view.clone());
                move |ev, window, cx| {
                    if ev.click_count() >= 2 {
                        v.update(cx, |this, cx| this.start_terminal_rename(tid, window, cx));
                    } else {
                        s.update(cx, |s, cx| s.select_terminal(tid, cx));
                    }
                }
            })
            .context_menu({
                let (s, v) = (state, view);
                move |menu, _, _| {
                    let v1 = v.clone();
                    let s2 = s.clone();
                    menu.item(PopupMenuItem::new("Rename").on_click(move |_, window, cx| {
                        v1.update(cx, |this, cx| this.start_terminal_rename(tid, window, cx))
                    }))
                    .item(PopupMenuItem::new("Close").on_click(move |_, window, cx| {
                        request_close_terminal(s2.clone(), tid, window, cx)
                    }))
                }
            })
            .into_any_element()
    }

    pub(super) fn render_archived_row(
        &mut self,
        pid: &ProjectId,
        wid: &WorktreeId,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (count, shown) = {
            let st = self.app_state.read(cx);
            let wt = st
                .config()
                .projects
                .iter()
                .find(|p| &p.id == pid)
                .and_then(|p| p.worktrees.iter().find(|w| &w.id == wid));
            (
                wt.map(|w| archived_sessions(w).len()).unwrap_or(0),
                wt.is_some_and(|w| w.show_archived),
            )
        };
        let Some(label) = archived_label(count) else {
            return div().into_any_element();
        };
        let focused =
            self.focused_row.as_ref() == Some(&RowKey::Archived(pid.clone(), wid.clone()));
        let state = self.app_state.clone();
        let group = format!("row-arch-{wid}");
        let chevron = if shown { IconName::ChevronDown } else { IconName::ChevronRight };
        let body = row_body(group.clone(), false, focused)
            .h(px(28.0))
            .pl(px(14.0))
            .text_color(color(tokens::TEXT_MUTED))
            .child(label);
        row_shell(group)
            .h(px(30.0))
            .child(rail_cell(icon(chevron, tokens::TEXT_MUTED).size(px(14.0))))
            .child(body)
            .on_click({
                let (p, w) = (pid.clone(), wid.clone());
                move |_, _, cx| state.update(cx, |s, cx| s.toggle_show_archived(&p, &w, cx))
            })
            .into_any_element()
    }
}

/// Running terminals ask first; exited ones close at once.
fn request_close_terminal(
    state: gpui::Entity<crate::state::AppState>,
    tid: TerminalRowId,
    window: &mut Window,
    cx: &mut gpui::App,
) {
    let (running, title) = {
        let st = state.read(cx);
        (
            st.terminal_is_running(tid, cx),
            st.terminal_entity(tid)
                .map(|e| e.read(cx).title())
                .unwrap_or_default(),
        )
    };
    if !running {
        state.update(cx, |s, cx| s.close_terminal(tid, cx).detach());
        return;
    }
    modals::confirm::open_confirm(
        modals::confirm::ConfirmSpec {
            title: "Close terminal?".into(),
            body: format!("\u{201c}{title}\u{201d} is still running. Closing it will end the process.")
                .into(),
            items: vec![],
            confirm_label: "Close".into(),
            destructive: true,
            focus_cancel: false,
        },
        move |_, cx| state.update(cx, |s, cx| s.close_terminal(tid, cx).detach()),
        window,
        cx,
    );
}
