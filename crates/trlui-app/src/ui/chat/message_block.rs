//! User / assistant text blocks and dividers.

use gpui::{IntoElement, ParentElement, SharedString, Styled, div, px};
use gpui_component::clipboard::Clipboard;
use gpui_component::label::Label;
use gpui_component::text::TextView;
use trlui_core::transcript::DividerKind;

use crate::theme::{color, tokens};

pub fn user_block(text: &str) -> impl IntoElement {
    div()
        .w_full()
        .bg(color(tokens::USER_MESSAGE_BG))
        .rounded(px(6.0))
        .px(px(12.0))
        .py(px(8.0))
        .child(Label::new(text.to_string()).selectable(true))
}

pub fn assistant_block(message_id: &str, text: &str) -> impl IntoElement {
    markdown(format!("asst-{message_id}"), text)
}

/// Selectable markdown with a Copy button on every fenced code block.
pub fn markdown(id: String, text: &str) -> impl IntoElement {
    TextView::markdown(id, SharedString::from(text.to_string()))
        .selectable(true)
        .code_block_actions(|block, _, _| Clipboard::new("copy-code").value(block.code()))
}

pub fn divider(kind: DividerKind) -> impl IntoElement {
    let label = match kind {
        DividerKind::Interrupted => "Interrupted",
        DividerKind::Resumed => "Session resumed",
    };
    let rule = || div().h(px(1.0)).flex_1().bg(color(tokens::BORDER));
    div()
        .w_full()
        .flex()
        .items_center()
        .gap_2()
        .text_xs()
        .text_color(color(tokens::TEXT_MUTED))
        .child(rule())
        .child(label)
        .child(rule())
}
