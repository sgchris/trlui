pub mod banner;
pub mod modals;
pub mod quit;
pub mod sidebar;
pub mod workspace;

use gpui_kit_assets::IconName;
use gpui::{Styled as _, px};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::Icon;

use crate::theme::color;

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
