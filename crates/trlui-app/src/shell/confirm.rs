//! The confirm dialog every screen uses.

use std::cell::Cell;
use std::rc::Rc;

use gpui::{
    App, InteractiveElement as _, ParentElement, SharedString, StatefulInteractiveElement as _,
    Styled, Window, div, prelude::FluentBuilder as _, px,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::dialog::DialogFooter;
use gpui_component::tooltip::Tooltip;
use gpui_component::{ActiveTheme as _, WindowExt as _, v_flex};

use crate::theme::{MONO_FONT_SIZE, color, tokens};

/// How much of a query the dialog shows.
const QUERY_LINES: usize = 8;
const QUERY_CHARS: usize = 400;

/// The start of `query`, and whether the rest was left out.
fn preview(query: &str) -> (String, bool) {
    let lines: Vec<&str> = query.lines().take(QUERY_LINES).collect();
    let mut shown: String = lines.join("\n").chars().take(QUERY_CHARS).collect();
    let cut = query.lines().count() > QUERY_LINES || query.chars().count() > QUERY_CHARS;
    if cut {
        shown.push_str("...");
    }
    (shown, cut)
}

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
    open(spec, None, false, on_confirm, window, cx);
}

/// A confirmation that starts on its primary button, so that `Enter` presses it.
pub fn open_confirm_on_primary(
    spec: ConfirmSpec,
    on_confirm: impl Fn(&mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) {
    open(spec, None, true, on_confirm, window, cx);
}

/// A confirmation that also shows the query it is about.
pub fn open_query_confirm(
    spec: ConfirmSpec,
    query: SharedString,
    on_confirm: impl Fn(&mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) {
    open(spec, Some(query), false, on_confirm, window, cx);
}

fn open(
    spec: ConfirmSpec,
    query: Option<SharedString>,
    on_primary: bool,
    on_confirm: impl Fn(&mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) {
    let spec = Rc::new(spec);
    let on_confirm = Rc::new(on_confirm);
    let (cancel, ok) = (cx.focus_handle(), cx.focus_handle());
    let first = Cell::new(true);
    window.open_dialog(cx, move |dialog, window, cx| {
        if first.replace(false) {
            if spec.focus_cancel {
                window.focus(&cancel, cx);
            } else if on_primary {
                window.focus(&ok, cx);
            }
        }
        let mut body = v_flex().gap_2().child(spec.body.clone());
        if let Some(query) = &query {
            let (shown, cut) = preview(query);
            let full = query.clone();
            let mono = cx.theme().mono_font_family.clone();
            body = body.child(
                div()
                    .id("confirm-query")
                    .debug_selector(|| "confirm-query".into())
                    .w_full()
                    .px(px(8.0))
                    .py(px(8.0))
                    .rounded(px(6.0))
                    .bg(color(tokens::CHROME))
                    .font_family(mono.clone())
                    .text_size(px(MONO_FONT_SIZE))
                    .child(shown)
                    .when(cut, |shown| {
                        shown.tooltip(move |window, cx| {
                            let (full, mono) = (full.clone(), mono.clone());
                            Tooltip::element(move |_, _| {
                                div()
                                    .max_w(px(640.0))
                                    .font_family(mono.clone())
                                    .child(full.clone())
                            })
                            .build(window, cx)
                        })
                    }),
            );
        }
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
            .when(on_primary, |b| b.track_focus(&ok))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_query_is_cut_with_dots() {
        assert_eq!(preview("delete from t"), ("delete from t".into(), false));
        let long = "é".repeat(QUERY_CHARS + 1);
        assert_eq!(
            preview(&long),
            (format!("{}...", "é".repeat(QUERY_CHARS)), true)
        );
        let tall = "a\n".repeat(QUERY_LINES + 1);
        assert_eq!(preview(&tall), (format!("{}a...", "a\n".repeat(7)), true));
    }
}
