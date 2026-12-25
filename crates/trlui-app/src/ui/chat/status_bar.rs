//! 28 px status bar (Spec §7.4).

use std::time::{Duration, Instant};

use gpui::{
    AnyElement, ClipboardItem, Context, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, div, px,
};
use gpui_component::tooltip::Tooltip;

use super::format::{
    format_cost, format_duration_ms, format_tokens, token_tooltip, tokens_in,
};
use super::{ChatView, STATUS_BAR_HEIGHT};
use crate::theme::{color, tokens};
use crate::ui::sidebar::branch_label;

const COPIED_COPY: &str = "Copied";
const COPIED_FOR: Duration = Duration::from_millis(1500);

impl ChatView {
    pub(super) fn render_status_bar(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let st = self.app_state.read(cx);
        let stats = st
            .config()
            .projects
            .iter()
            .flat_map(|p| &p.worktrees)
            .flat_map(|w| &w.sessions)
            .find(|s| s.id == self.session_id)
            .map(|s| s.stats.clone())
            .unwrap_or_default();
        let show_cost = st.config().ui.show_cost_estimate;
        let location = self.location(cx);
        let worktree = location.as_ref().map(|(p, w, _)| (p.clone(), w.clone()));
        let (path_text, full_path, branch) = match &location {
            Some((_, wid, path)) => (
                st.paths().shorten_tilde(path),
                Some(path.clone()),
                branch_label(st.branch(wid)),
            ),
            None => (String::new(), None, String::new()),
        };
        let copied = self.copied_until.is_some_and(|t| t > Instant::now());
        let tip = token_tooltip(&stats);

        let tokens_item = div()
            .id("sb-tokens")
            .child(format!(
                "⇅ {} in / {} out",
                format_tokens(tokens_in(&stats)),
                format_tokens(stats.output_tokens)
            ))
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx));

        let path_item = div()
            .id("sb-path")
            .cursor_pointer()
            .child(if copied { COPIED_COPY.to_string() } else { format!("📁 {path_text}") })
            .on_click(cx.listener(move |this, ev: &gpui::ClickEvent, _, cx| {
                let Some(path) = full_path.clone() else { return };
                if ev.modifiers().platform {
                    if let Some((pid, wid)) = &worktree {
                        this.app_state
                            .update(cx, |s, cx| s.reveal_worktree(pid, wid, &path, cx));
                    }
                    return;
                }
                cx.write_to_clipboard(ClipboardItem::new_string(path.display().to_string()));
                this.copied_until = Some(Instant::now() + COPIED_FOR);
                cx.notify();
                cx.spawn(async move |this, cx| {
                    smol::Timer::after(COPIED_FOR).await;
                    this.update(cx, |_, cx| cx.notify()).ok();
                })
                .detach();
            }));

        let mut bar = div()
            .w_full()
            .h(px(STATUS_BAR_HEIGHT))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(16.0))
            .px(px(12.0))
            .bg(color(tokens::CHROME))
            .border_t_1()
            .border_color(color(tokens::BORDER))
            .text_size(px(12.0))
            .text_color(color(tokens::TEXT_MUTED))
            .child(tokens_item)
            .child(format!("⏱ {}", format_duration_ms(stats.turn_duration_ms)))
            .child(path_item)
            .child(format!("⎇ {branch}"));
        if let Some(m) = &stats.last_model {
            bar = bar.child(format!("✦ {m}"));
        }
        if show_cost {
            bar = bar.child(format!("💲 {}", format_cost(stats.cost_usd_estimate)));
        }
        bar.into_any_element()
    }
}
