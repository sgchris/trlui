//! The question before replacing in files.

use std::cell::Cell;
use std::rc::Rc;

use gpui::{App, InteractiveElement as _, ParentElement as _, SharedString, Window, div};
use gpui_component::WindowExt as _;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::dialog::DialogFooter;

/// `Enter` replaces and `Escape` cancels.
pub fn open(
    title: SharedString,
    body: SharedString,
    replace: impl Fn(&mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) {
    // The button and the dialog's own `Enter` may both ask for it.
    let replaced = Cell::new(false);
    let replace = Rc::new(move |window: &mut Window, cx: &mut App| {
        if !replaced.replace(true) {
            replace(window, cx);
        }
    });
    let focus = cx.focus_handle();
    let first = Cell::new(true);
    window.open_dialog(cx, move |dialog, window, cx| {
        if first.replace(false) {
            window.focus(&focus, cx);
        }
        let (ok, enter) = (replace.clone(), replace.clone());
        dialog
            .title(title.clone())
            .child(div().child(body.clone()))
            .on_ok(move |_, window, cx| {
                enter(window, cx);
                true
            })
            .footer(
                DialogFooter::new()
                    .child(
                        Button::new("replace-cancel")
                            .label("Cancel")
                            .debug_selector(|| "replace-cancel".into())
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        Button::new("replace-ok")
                            .primary()
                            .label("Replace")
                            .track_focus(&focus)
                            .debug_selector(|| "replace-ok".into())
                            .on_click(move |_, window, cx| {
                                window.close_dialog(cx);
                                ok(window, cx);
                            }),
                    ),
            )
    });
}
