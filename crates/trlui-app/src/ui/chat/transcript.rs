//! Row rendering and list bookkeeping for the transcript.

use gpui::{AnyElement, Context, Entity, IntoElement, ParentElement, Styled, Window, div, px};
use gpui_component::message_scroller::MessageScrollerState;

use super::{ChatView, error_card, message_block, prompt_card, tool_card};
use crate::state::session_model::{Item, ListChange};

pub(super) fn apply_list_change(
    scroller: &Entity<MessageScrollerState>,
    change: &ListChange,
    len: usize,
    cx: &mut Context<ChatView>,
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

pub(super) fn render_row(
    view: &mut ChatView,
    ix: usize,
    window: &mut Window,
    cx: &mut Context<ChatView>,
) -> AnyElement {
    let item = view.session.read(cx).model().items.get(ix).cloned();
    let Some(item) = item else {
        return div().into_any_element();
    };
    let el: AnyElement = match item {
        Item::User { text } => message_block::user_block(&text).into_any_element(),
        Item::Assistant { message_id, text, .. } => {
            message_block::assistant_block(&message_id, &text).into_any_element()
        }
        Item::Tool { id } => tool_card::render_tool_card(view, &id, 0, cx),
        Item::Prompt(card) => prompt_card::render_prompt_card(view, &card, ix, window, cx),
        Item::Error(card) => error_card::render_error_card(view, &card, ix, cx),
        Item::Divider(kind) => message_block::divider(kind).into_any_element(),
    };
    div().w_full().px(px(16.0)).py(px(4.0)).child(el).into_any_element()
}
