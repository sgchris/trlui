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
use crate::actions::OpenInCode;
use crate::state::ActiveView;
use crate::theme::{META_FONT_SIZE, color, tokens};
use crate::ui::{cut_text, icon, icon_button, modals};

impl SidebarView {
    pub(super) fn render_worktree_row(
        &mut self,
        pid: &ProjectId,
        wid: &WorktreeId,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (label, path, full, folder, is_main, missing, leftover, is_target, selected, collapsed) = {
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
                wt.path.clone(),
                wt.is_main,
                st.is_worktree_missing(pid, wid),
                // A folder an unfinished delete left behind has no `.git`.
                !wt.is_main && wt.path.is_dir() && !wt.path.join(".git").exists(),
                is_target,
                // Folded, it stands in for the hidden row that is on screen.
                is_target && (wt.collapsed || !in_session),
                wt.collapsed,
            )
        };
        let focused = self.focused_row.as_ref() == Some(&RowKey::Worktree(pid.clone(), wid.clone()));
        let state = self.app_state.clone();
        let group = format!("row-wt-{wid}");

        let mut name = div()
            .font_weight(FontWeight::MEDIUM)
            .child(cut_text(format!("wtname-{wid}"), label));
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

        let delete_button = || {
            icon_button(format!("del-{wid}"), IconName::Trash)
                .tooltip("Delete worktree")
                .on_click({
                    let (s, p, w) = (state.clone(), pid.clone(), wid.clone());
                    move |_, window, cx| {
                        modals::delete_worktree::open(s.clone(), p.clone(), w.clone(), window, cx)
                    }
                })
        };

        let icons = if missing {
            let cleanup = if leftover {
                delete_button()
            } else {
                Button::new(format!("prune-{wid}"))
                    .ghost()
                    .compact()
                    .small()
                    .label("Prune")
                    .on_click({
                        let (s, p, w) = (state.clone(), pid.clone(), wid.clone());
                        move |_, _, cx| {
                            s.update(cx, |s, cx| s.prune_and_remove(&p, &w, cx).detach())
                        }
                    })
            };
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
                        .small()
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
                .child(cleanup)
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
                )
                .child(
                    icon_button(format!("code-{wid}"), IconName::CodeXml)
                        .tooltip("Open in Code")
                        .debug_selector({
                            let wid = wid.clone();
                            move || format!("code-{wid}")
                        })
                        .on_click(move |_, window, cx| {
                            window.dispatch_action(Box::new(OpenInCode(folder.clone())), cx)
                        }),
                );
            if !is_main {
                icons = icons.child(delete_button());
            }
            if is_target || focused {
                icons
            } else {
                icons.invisible().group_hover(group.clone(), |s| s.visible())
            }
        };

        let chevron = div()
            .id(format!("wt-chev-{wid}"))
            .debug_selector(|| format!("wt-chev-{wid}"))
            .w(px(30.0))
            .self_stretch()
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .child(icon(
                if collapsed { IconName::ChevronRight } else { IconName::ChevronDown },
                tokens::TEXT_MUTED,
            ))
            .on_click({
                let (s, p, w) = (state.clone(), pid.clone(), wid.clone());
                move |_, _, cx| {
                    // Folding leaves the target worktree as it is.
                    cx.stop_propagation();
                    s.update(cx, |s, cx| s.set_worktree_expanded(&p, &w, collapsed, cx))
                }
            });
        let body = row_body(group.clone(), selected, focused)
            .pr(px(2.0))
            .child(chevron)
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

