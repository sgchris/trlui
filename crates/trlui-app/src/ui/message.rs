//! User / assistant text blocks and dividers, for any Claude transcript.

use gpui::{Context, Entity, IntoElement, ParentElement, SharedString, Styled, div, px};
use gpui_component::clipboard::Clipboard;
use gpui_component::label::Label;
use gpui_component::message_scroller::MessageScrollerState;
use gpui_component::text::TextView;
use trlui_core::transcript::DividerKind;

use crate::agent::session_model::ListChange;
use crate::theme::{CHAT_FONT_SIZE, CHAT_LINE_HEIGHT, META_FONT_SIZE, color, tokens};

pub fn user_block(text: &str) -> impl IntoElement {
    user_frame().child(Label::new(text.to_string()).selectable(true))
}

/// The grey block around a prompt.
pub fn user_frame() -> gpui::Div {
    div()
        .w_full()
        .bg(color(tokens::USER_MESSAGE_BG))
        .rounded(px(10.0))
        .px(px(14.0))
        .py(px(10.0))
        .text_size(px(CHAT_FONT_SIZE))
        .line_height(px(CHAT_LINE_HEIGHT))
}

pub fn assistant_block(message_id: &str, text: &str) -> impl IntoElement {
    div()
        .w_full()
        .text_size(px(CHAT_FONT_SIZE))
        .line_height(px(CHAT_LINE_HEIGHT))
        .child(markdown(format!("asst-{message_id}"), text))
}

/// Selectable markdown with a Copy button on every fenced code block.
pub fn markdown(id: String, text: &str) -> impl IntoElement + use<> {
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
        .text_size(px(META_FONT_SIZE))
        .text_color(color(tokens::TEXT_MUTED))
        .child(rule())
        .child(label)
        .child(rule())
}

/// Tell the scroller what changed in the `len` rows of its transcript.
pub fn follow<V>(
    scroller: &Entity<MessageScrollerState>,
    change: &ListChange,
    len: usize,
    cx: &mut Context<V>,
) {
    scroller.update(cx, |s, cx| match *change {
        ListChange::None => {}
        ListChange::Appended(n) => {
            s.append(n, cx);
        }
        ListChange::Updated(i) => {
            s.remeasure_items(i..i + 1, cx);
        }
        ListChange::Removed(i) => {
            s.splice(i..i + 1, 0, cx);
        }
        ListChange::Reset => s.reset(len, cx),
    });
}
