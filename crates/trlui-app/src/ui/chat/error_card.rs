//! Error card with stderr tail and failure hints (Spec §8.6).

use gpui::{
    AnyElement, Context, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement,
    Styled, div, px,
};
use gpui_component::ActiveTheme as _;
use gpui_component::Sizable as _;
use gpui_component::button::Button;
use gpui_component::label::Label;
use trlui_core::claude::ActionHint;

use super::ChatView;
use crate::state::session_model::ErrorCard;
use crate::theme::{MONO_FONT_SIZE, Status, color, tokens};

pub(super) fn render_error_card(
    view: &mut ChatView,
    card: &ErrorCard,
    row: usize,
    cx: &mut Context<ChatView>,
) -> AnyElement {
    let hints = view.session.read(cx).error_hints(card);
    let location = view.location(cx);
    let key = format!("stderr-{row}");
    let open = view.expanded.contains(&key);

    let mut root = div()
        .w_full()
        .border_l_2()
        .border_color(color(Status::Error.hex()))
        .pl(px(10.0))
        .py(px(4.0))
        .flex()
        .flex_col()
        .gap_1()
        .child(Label::new(card.text.clone()).selectable(true));

    if !card.stderr_tail.is_empty() {
        let k = key.clone();
        root = root.child(
            div()
                .id(format!("stderr-toggle-{row}"))
                .cursor_pointer()
                .text_xs()
                .text_color(color(tokens::TEXT_MUTED))
                .child(format!("{} stderr", if open { "▾" } else { "▸" }))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if !this.expanded.remove(&k) {
                        this.expanded.insert(k.clone());
                    }
                    this.remeasure_row(row, cx);
                    cx.notify();
                })),
        );
        if open {
            root = root.child(
                div()
                    .id(format!("stderr-body-{row}"))
                    .max_h(px(240.0))
                    .overflow_y_scroll()
                    .font_family(cx.theme().mono_font_family.clone())
                    .text_size(px(MONO_FONT_SIZE))
                    .child(card.stderr_tail.clone()),
            );
        }
    }

    for (i, hint) in hints.into_iter().enumerate() {
        let mut line = div()
            .flex()
            .items_center()
            .gap_2()
            .text_color(color(tokens::TEXT_MUTED))
            .child(hint.message.clone());
        if hint.action == Some(ActionHint::OpenTerminal)
            && let Some((pid, wid, _)) = location.clone()
        {
            line = line.child(
                Button::new(format!("open-term-{row}-{i}"))
                    .small()
                    .label("Open Terminal")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.app_state
                            .update(cx, |s, cx| s.new_terminal(&pid, &wid, cx));
                    })),
            );
        }
        root = root.child(line);
    }
    root.into_any_element()
}
