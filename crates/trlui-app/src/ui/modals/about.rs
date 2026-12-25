//! About dialog.

use gpui::{App, ParentElement, Styled, Window};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::{WindowExt as _, h_flex, v_flex};

pub fn open(window: &mut Window, cx: &mut App) {
    window.open_dialog(cx, |dialog, _, _| {
        dialog.title("Trlui").child(
            v_flex()
                .gap_3()
                .child(concat!("Version ", env!("CARGO_PKG_VERSION")))
                .child(
                    h_flex().justify_end().child(
                        Button::new("about-ok")
                            .primary()
                            .label("OK")
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    ),
                ),
        )
    });
}
