//! The growing prompt field with its pickers and Send or Stop button, as every
//! chat draws it (Spec §7.4).

use gpui::{
    AnyElement, App, Context, Div, Entity, InteractiveElement as _, IntoElement, MouseButton,
    MouseDownEvent, ParentElement as _, Styled as _, Window, div, px,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::{Textarea, TextareaState};
use gpui_component::{h_flex, v_flex};
use gpui_kit_assets::IconName;

use crate::layout::{COMPOSER_MAX_LINES, COMPOSER_MIN_LINES};
use crate::theme::{CHAT_FONT_SIZE, color, tokens};
use crate::ui::icon_button;

/// The text of a composer: grows with its lines, `Enter` sends, `Shift+Enter`
/// adds a line.
pub fn state(
    placeholder: &'static str,
    window: &mut Window,
    cx: &mut Context<TextareaState>,
) -> TextareaState {
    TextareaState::new(window, cx)
        .auto_grow(COMPOSER_MIN_LINES, COMPOSER_MAX_LINES)
        .submit_on_enter(true)
        .placeholder(placeholder)
}

pub fn stop_button() -> Button {
    icon_button("composer-stop", IconName::Square)
        .outline()
        .tooltip("Stop")
}

pub fn send_button() -> Button {
    icon_button("composer-send", IconName::ArrowUp)
        .primary()
        .tooltip("Send")
}

/// The bordered field: the text, then `pickers` at the left and `button` at the
/// right. `off` takes no typing.
pub fn field(
    input: &Entity<TextareaState>,
    off: bool,
    focused: bool,
    on_press: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
    pickers: AnyElement,
    button: impl IntoElement,
) -> Div {
    v_flex()
        .w_full()
        .gap_1()
        .p(px(4.0))
        .rounded(px(12.0))
        // The padding around the textarea is part of the field.
        .on_mouse_down(MouseButton::Left, on_press)
        .border_1()
        .border_color(color(if focused { tokens::ACCENT_SOFT } else { tokens::BORDER }))
        .bg(color(if off { tokens::CHROME } else { tokens::SURFACE }))
        .child(
            div().w_full().min_w_0().child(
                // On the textarea itself: its own default size wins over a parent's.
                Textarea::new(input)
                    .text_size(px(CHAT_FONT_SIZE))
                    .appearance(false)
                    .disabled(off),
            ),
        )
        .child(
            h_flex()
                .w_full()
                .gap_1()
                .items_center()
                .justify_between()
                // A click on a picker must not pull focus to the textarea.
                .child(
                    div()
                        .min_w_0()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(pickers),
                )
                .child(button),
        )
}
