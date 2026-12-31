//! Row rendering and list bookkeeping for the transcript.

use gpui::{AnyElement, Context, Entity, IntoElement, ParentElement, Styled, Window, div, px};
use gpui_component::message_scroller::MessageScrollerState;
use gpui_component::v_flex;

use super::{CONTENT_MAX_W, ChatView, error_card, message_block, prompt_card, tool_card};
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
    let (item, run, next_is_tool) = {
        let model = view.session.read(cx).model();
        (
            model.items.get(ix).cloned(),
            model.read_run(ix),
            // Empty assistant rows draw nothing, live or reloaded.
            matches!(
                model.items.iter().skip(ix + 1).find(
                    |i| !matches!(i, Item::Assistant { text, .. } if text.is_empty())
                ),
                Some(Item::Tool { .. })
            ),
        )
    };
    let Some(item) = item else {
        return div().into_any_element();
    };
    if let Some(found) = view.render_found(ix, &item, cx) {
        return row(found, 16.0);
    }
    if matches!(&item, Item::Assistant { text, .. } if text.is_empty()) {
        return div().into_any_element();
    }
    if let (Some(run), Item::Tool { id }) = (run, &item) {
        let key = tool_card::group_key(view, run, cx);
        let open = view.expanded.contains(&key);
        let is_head = ix == run.start;
        if !is_head && !open {
            return div().into_any_element();
        }
        let mut col = v_flex().w_full().gap(px(2.0));
        if is_head {
            col = col.child(tool_card::render_read_group(view, run, key, open, cx));
        }
        if open {
            col = col.child(tool_card::render_tool_card(view, id, 1, cx));
        }
        let last = ix + 1 == run.end || (is_head && !open);
        return row(col.into_any_element(), if last { 12.0 } else { 2.0 });
    }
    let gap = if matches!(item, Item::Tool { .. }) && next_is_tool { 2.0 } else { 16.0 };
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
    row(el, gap)
}

/// Centres a transcript row in the content column.
fn row(el: AnyElement, gap: f32) -> AnyElement {
    div()
        .w_full()
        .flex()
        .justify_center()
        .px(px(24.0))
        .pb(px(gap))
        .child(div().w_full().max_w(px(CONTENT_MAX_W)).child(el))
        .into_any_element()
}
