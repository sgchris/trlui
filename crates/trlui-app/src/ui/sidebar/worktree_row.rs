use gpui_kit_assets::IconName;
use gpui::{
    AnyElement, Context, FontWeight, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, div, px,
};
use gpui_component::Sizable as _;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::h_flex;
use gpui_component::tooltip::Tooltip;
use trlui_core::ids::{ProjectId, WorktreeId};

use super::{RowKey, SidebarView, branch_label, row_body, row_shell};
use crate::state::ActiveView;
use crate::theme::{META_FONT_SIZE, color, tokens};
use crate::ui::{icon, icon_button, modals};

impl SidebarView {
    pub(super) fn render_worktree_row(
        &mut self,
        pid: &ProjectId,
        wid: &WorktreeId,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (label, path, full, is_main, missing, is_target, selected) = {
            let st = self.app_state.read(cx);
            let Some(wt) = st
                .config()
                .projects
                .iter()
                .find(|p| &p.id == pid)
                .and_then(|p| p.worktrees.iter().find(|w| &w.id == wid))
            else {
                return div().into_any_element();
            };
            let is_target = st.target_worktree() == Some(&(pid.clone(), wid.clone()));
            let in_session = match st.active_view() {
                ActiveView::Session(id) => wt.sessions.iter().any(|s| &s.id == id),
                ActiveView::Terminal(tid) => {
                    st.terminal_location(*tid).is_some_and(|(_, w)| &w == wid)
                }
                ActiveView::Empty => false,
            };
            (
                branch_label(st.branch(wid)),
                st.paths().shorten_tilde(&wt.path),
                wt.path.display().to_string(),
                wt.is_main,
                st.is_worktree_missing(pid, wid),
                is_target,
                is_target && !in_session,
            )
        };
        let focused = self.focused_row.as_ref() == Some(&RowKey::Worktree(pid.clone(), wid.clone()));
        let state = self.app_state.clone();
        let group = format!("row-wt-{wid}");

        let mut name = div()
            .truncate()
            .font_weight(FontWeight::MEDIUM)
            .child(label);
        let mut path_el = div()
            .id(format!("wtpath-{wid}"))
            .truncate()
            .text_size(px(META_FONT_SIZE))
            .text_color(color(tokens::TEXT_MUTED))
            .child(path)
            .tooltip(move |window, cx| Tooltip::new(full.clone()).build(window, cx));
        if missing {
            name = name.text_color(color(tokens::TEXT_MUTED));
            path_el = path_el.text_color(color(tokens::TEXT_MUTED));
        }
        let text = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .py(px(3.0))
            .child(name)
            .child(path_el);

        let icons = if missing {
            h_flex()
                .gap_0p5()
                .child(
                    div()
                        .text_size(px(META_FONT_SIZE))
                        .text_color(color(tokens::TEXT_MUTED))
                        .child("Missing"),
                )
                .child(
                    Button::new(format!("rm-{wid}"))
                        .ghost()
                        .compact()
                        .xsmall()
                        .label("Remove from Trlui")
                        .on_click({
                            let (s, p, w) = (state.clone(), pid.clone(), wid.clone());
                            move |_, window, cx| {
                                modals::confirm::open_remove_missing_worktree(
                                    s.clone(),
                                    p.clone(),
                                    w.clone(),
                                    window,
                                    cx,
                                )
                            }
                        }),
                )
                .child(
                    Button::new(format!("prune-{wid}"))
                        .ghost()
                        .compact()
                        .xsmall()
                        .label("Prune")
                        .on_click({
                            let (s, p, w) = (state.clone(), pid.clone(), wid.clone());
                            move |_, _, cx| {
                                s.update(cx, |s, cx| s.prune_and_remove(&p, &w, cx).detach())
                            }
                        }),
                )
        } else {
            let mut icons = h_flex()
                .gap_0p5()
                .child(
                    icon_button(format!("ns-{wid}"), IconName::MessageSquarePlus)
                        .tooltip("New session")
                        .on_click({
                            let (s, p, w) = (state.clone(), pid.clone(), wid.clone());
                            move |_, _, cx| {
                                s.update(cx, |s, cx| {
                                    if let Some(id) = s.new_session(&p, &w, cx) {
                                        s.select_session(id, cx);
                                    }
                                })
                            }
                        }),
                )
                .child(
                    icon_button(format!("nt-{wid}"), IconName::SquareTerminal)
                        .tooltip("New terminal")
                        .on_click({
                            let (s, p, w) = (state.clone(), pid.clone(), wid.clone());
                            move |_, _, cx| s.update(cx, |s, cx| s.new_terminal(&p, &w, cx))
                        }),
                );
            if !is_main {
                icons = icons.child(
                    icon_button(format!("del-{wid}"), IconName::Trash)
                        .tooltip("Delete worktree")
                        .on_click({
                            let (s, p, w) = (state.clone(), pid.clone(), wid.clone());
                            move |_, window, cx| {
                                modals::delete_worktree::open(
                                    s.clone(),
                                    p.clone(),
                                    w.clone(),
                                    window,
                                    cx,
                                )
                            }
                        }),
                );
            }
            if is_target || focused {
                icons
            } else {
                icons.invisible().group_hover(group.clone(), |s| s.visible())
            }
        };

        let branch = div()
            .w(px(30.0))
            .flex_none()
            .flex()
            .justify_center()
            .child(icon(IconName::GitBranch, tokens::TEXT_MUTED));
        let body = row_body(group.clone(), selected, focused)
            .pr(px(2.0))
            .child(branch)
            .child(text)
            .child(icons);
        row_shell(group)
            .pt(px(4.0))
            .child(body)
            .on_click({
                let (s, p, w) = (state, pid.clone(), wid.clone());
                move |_, _, cx| {
                    s.update(cx, |s, cx| s.set_target_worktree(Some((p.clone(), w.clone())), cx))
                }
            })
            .into_any_element()
    }
}

