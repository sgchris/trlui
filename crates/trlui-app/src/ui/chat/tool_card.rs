//! Collapsible tool cards with nested `Task` children (Spec §7.4).

use gpui::{
    AnyElement, Context, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement,
    Styled, div, px,
};
use gpui_component::ActiveTheme as _;

use super::format::tool_header;
use super::{ChatView, message_block};
use crate::state::session_model::{Child, ToolCard};
use crate::theme::{MONO_FONT_SIZE, Status, color, tokens};

const TRUNCATION_NOTE: &str = "Output truncated at 64 KB";
const OUTPUT_MAX_H: f32 = 400.0;

pub(super) fn render_tool_card(
    view: &mut ChatView,
    tool_id: &str,
    depth: usize,
    cx: &mut Context<ChatView>,
) -> AnyElement {
    let Some(card) = view.session.read(cx).model().tools.get(tool_id).cloned() else {
        return div().into_any_element();
    };
    let worktree = view.worktree_path(cx);
    let expanded = view.expanded.contains(tool_id);
    let failed = card.result.as_ref().is_some_and(|r| r.is_error);
    let icon_color = if failed { color(Status::Error.hex()) } else { color(tokens::TEXT_MUTED) };
    let header = tool_header(&card.name, &card.input, &worktree);
    let id = tool_id.to_string();

    let head = div()
        .id(format!("tool-{tool_id}"))
        .w_full()
        .flex()
        .items_center()
        .gap_2()
        .py(px(2.0))
        .cursor_pointer()
        .child(div().w(px(12.0)).text_color(icon_color).child(if expanded { "▾" } else { "▸" }))
        .child(div().flex_1().min_w_0().truncate().child(header))
        .on_click(cx.listener(move |this, _, _, cx| {
            if !this.expanded.remove(&id) {
                this.expanded.insert(id.clone());
            }
            if let Some(row) = this.session.read(cx).model().row_of_tool(&id) {
                this.remeasure_row(row, cx);
            }
            cx.notify();
        }));

    let mut root = div().w_full().pl(px(12.0 * depth as f32)).child(head);
    if expanded {
        root = root.child(render_body(view, &card, depth, cx));
    }
    root.into_any_element()
}

fn mono_block(text: String, error: bool, cx: &gpui::App) -> gpui::Div {
    let c = if error { color(Status::Error.hex()) } else { color(tokens::TEXT) };
    div()
        .font_family(cx.theme().mono_font_family.clone())
        .text_size(px(MONO_FONT_SIZE))
        .text_color(c)
        .child(text)
}

fn label(text: &'static str) -> gpui::Div {
    div().text_xs().text_color(color(tokens::TEXT_MUTED)).child(text)
}

fn render_body(
    view: &mut ChatView,
    card: &ToolCard,
    depth: usize,
    cx: &mut Context<ChatView>,
) -> AnyElement {
    let mut body = div()
        .w_full()
        .pl(px(18.0))
        .pb(px(4.0))
        .flex()
        .flex_col()
        .gap_1();

    if card.name == "Task" {
        for (i, child) in card.children.iter().enumerate() {
            match child {
                Child::Assistant { message_id, text, .. } => {
                    body = body.child(message_block::markdown(
                        format!("sub-{}-{message_id}-{i}", card.id),
                        text,
                    ));
                }
                Child::Tool { id } => {
                    body = body.child(render_tool_card(view, id, depth + 1, cx));
                }
            }
        }
    }

    let input = serde_json::to_string_pretty(&card.input).unwrap_or_default();
    body = body.child(label("Input")).child(mono_block(input, false, cx));
    if let Some(out) = &card.result {
        body = body.child(label("Output")).child(
            div()
                .id(format!("tool-out-{}", card.id))
                .max_h(px(OUTPUT_MAX_H))
                .overflow_y_scroll()
                .child(mono_block(out.content.clone(), out.is_error, cx)),
        );
        if out.truncated {
            body = body.child(label(TRUNCATION_NOTE));
        }
    }
    body.into_any_element()
}
