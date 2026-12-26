pub mod banner;
pub mod modals;
pub mod sessions_screen;
pub mod sidebar;
pub mod workspace;

use gpui_kit_assets::IconName;
use gpui::{Div, ParentElement as _, SharedString, Styled as _, div, px};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::Icon;

use crate::theme::{META_FONT_SIZE, color, tokens};

/// The 28 px bar under the chat and terminal.
pub fn status_bar_shell() -> Div {
    div()
        .w_full()
        .h(px(28.0))
        .flex_none()
        .flex()
        .items_center()
        .gap(px(16.0))
        .px(px(12.0))
        .bg(color(tokens::CHROME))
        .border_t_1()
        .border_color(color(tokens::BORDER))
        .text_size(px(META_FONT_SIZE))
        .text_color(color(tokens::TEXT_MUTED))
}

/// An icon and its value in the status bar.
pub fn status_item(name: IconName, text: impl Into<SharedString>) -> Div {
    div()
        .flex()
        .items_center()
        .gap_1()
        .min_w_0()
        .child(icon(name, tokens::TEXT_MUTED).size(px(14.0)))
        .child(div().min_w_0().truncate().child(text.into()))
}

/// The one icon size used in rows, bars and buttons.
pub fn icon(name: IconName, hex: u32) -> Icon {
    Icon::new(name).size(px(16.0)).text_color(color(hex))
}

/// Borderless icon-only button with a 28 px click target.
pub fn icon_button(id: impl Into<gpui::ElementId>, name: IconName) -> Button {
    Button::new(id).ghost().icon(name).w(px(28.0)).h(px(28.0))
}
pub mod chat;
pub mod terminal;
