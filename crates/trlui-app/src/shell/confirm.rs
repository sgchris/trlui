//! The confirm dialog every screen uses.

use std::cell::Cell;
use std::rc::Rc;

use gpui::{
    App, InteractiveElement as _, ParentElement, SharedString, Styled, Window,
    prelude::FluentBuilder as _,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::dialog::DialogFooter;
use gpui_component::{WindowExt as _, v_flex};

use crate::theme::{color, tokens};

pub struct ConfirmSpec {
    pub title: SharedString,
    pub body: SharedString,
    pub items: Vec<SharedString>,
    pub confirm_label: SharedString,
    pub destructive: bool,
    /// Start on Cancel, so that `Enter` does nothing destructive.
    pub focus_cancel: bool,
}

pub fn open_confirm(
    spec: ConfirmSpec,
    on_confirm: impl Fn(&mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) {
    let spec = Rc::new(spec);
    let on_confirm = Rc::new(on_confirm);
    let cancel = cx.focus_handle();
    let first = Cell::new(true);
    window.open_dialog(cx, move |dialog, window, cx| {
        if first.replace(false) && spec.focus_cancel {
            window.focus(&cancel, cx);
        }
        let mut body = v_flex().gap_2().child(spec.body.clone());
        if !spec.items.is_empty() {
            body = body.child("These will be stopped:");
            for item in &spec.items {
                body = body.child(
                    gpui::div()
                        .text_color(color(tokens::TEXT_MUTED))
                        .child(format!("• {item}")),
                );
            }
        }
        let on_confirm = on_confirm.clone();
        let mut confirm = Button::new("confirm-ok")
            .label(spec.confirm_label.clone())
            .on_click(move |_, window, cx| {
                window.close_dialog(cx);
                on_confirm(window, cx);
            });
        confirm = confirm.debug_selector(|| "confirm-ok".into());
        confirm = if spec.destructive {
            confirm.danger()
        } else {
            confirm.primary()
        };
        dialog.title(spec.title.clone()).child(body).footer(
            DialogFooter::new()
                .child(
                    Button::new("confirm-cancel")
                        .when(spec.focus_cancel, |b| b.track_focus(&cancel))
                        .label("Cancel")
                        .on_click(|_, window, cx| window.close_dialog(cx)),
                )
                .child(confirm),
        )
    });
}
