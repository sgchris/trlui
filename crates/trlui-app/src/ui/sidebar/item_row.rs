use gpui::{
    AnyElement, Context, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, div, px,
};
use gpui_component::Sizable as _;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::h_flex;
use trlui_core::ids::{ProjectId, SessionId, WorktreeId};

use super::{RowKey, SidebarView, archived_label, archived_sessions, row_shell};
use crate::state::{ActiveView, TerminalRowId};
use crate::theme::{Status, color, tokens};
use crate::ui::modals;

pub(super) fn status_glyph(s: Status) -> &'static str {
    match s {
        Status::Idle => "●",
        Status::Running => "◉",
        Status::Waiting => "◐",
        Status::Error => "✕",
    }
}

impl SidebarView {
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
        let mut name = div().flex_1().min_w_0().truncate().child(format!("✦ {title}"));
        if archived {
            name = name.text_color(color(tokens::TEXT_MUTED));
        }
        let actions = if archived {
            h_flex()
                .gap_0p5()
                .child(
                    Button::new(format!("unarch-{id}"))
                        .ghost()
                        .compact()
                        .xsmall()
                        .label("Unarchive")
                        .on_click({
                            let (s, id) = (state.clone(), id.clone());
                            move |_, _, cx| s.update(cx, |s, cx| s.unarchive_session(&id, cx))
                        }),
                )
                .child(
                    Button::new(format!("del-sess-{id}"))
                        .ghost()
                        .compact()
                        .xsmall()
                        .label("Delete Permanently")
                        .on_click({
                            let (s, id) = (state.clone(), id.clone());
                            move |_, window, cx| {
                                modals::confirm::open_delete_session(s.clone(), id.clone(), window, cx)
                            }
                        }),
                )
                .into_any_element()
        } else {
            let btn = Button::new(format!("arch-{id}"))
                .ghost()
                .compact()
                .xsmall()
                .label("⤓")
                .tooltip("Archive")
                .on_click({
                    let (s, id) = (state.clone(), id.clone());
                    move |_, _, cx| s.update(cx, |s, cx| s.archive_session(&id, cx))
                });
            h_flex()
                .child(btn)
                .invisible()
                .group_hover(group.clone(), |s| s.visible())
                .into_any_element()
        };
        let mut row = row_shell(group, 40.0, selected, focused).h(px(24.0)).child(name);
        if !archived {
            row = row.child(
                div()
                    .text_xs()
                    .text_color(color(status.hex()))
                    .child(status_glyph(status)),
            );
        }
        row.child(actions)
            .on_click({
                let (s, id) = (state, id.clone());
                move |_, _, cx| s.update(cx, |s, cx| s.select_session(id.clone(), cx))
            })
            .into_any_element()
    }

    pub(super) fn render_terminal_row(
        &mut self,
        wid: &WorktreeId,
        tid: TerminalRowId,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(t) = self
            .app_state
            .read(cx)
            .terminals_for(wid)
            .into_iter()
            .find(|t| t.id == tid)
        else {
            return div().into_any_element();
        };
        let focused = self.focused_row.as_ref() == Some(&RowKey::Terminal(wid.clone(), tid));
        let group = format!("row-term-{wid}-{}", tid.0);
        let mut name = div().flex_1().min_w_0().truncate().child(format!(">_ {}", t.title));
        if t.exited {
            name = name.text_color(color(tokens::TEXT_MUTED));
        }
        row_shell(group.clone(), 40.0, false, focused)
            .h(px(24.0))
            .child(name)
            .child(
                h_flex()
                    .child(
                        Button::new(format!("close-term-{wid}-{}", tid.0))
                            .ghost()
                            .compact()
                            .xsmall()
                            .label("×")
                            .tooltip("Close terminal"),
                    )
                    .invisible()
                    .group_hover(group, |s| s.visible()),
            )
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
        row_shell(format!("row-arch-{wid}"), 40.0, false, focused)
            .h(px(22.0))
            .text_color(color(tokens::TEXT_MUTED))
            .child(format!("{} {label}", if shown { "▾" } else { "▸" }))
            .on_click({
                let (p, w) = (pid.clone(), wid.clone());
                move |_, _, cx| state.update(cx, |s, cx| s.toggle_show_archived(&p, &w, cx))
            })
            .into_any_element()
    }
}
