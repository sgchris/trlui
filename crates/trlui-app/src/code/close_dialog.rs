//! The question before closing unsaved files.

use std::cell::Cell;
use std::rc::Rc;

use gpui::{App, InteractiveElement as _, ParentElement as _, SharedString, Styled as _, Window, div};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::dialog::DialogFooter;
use gpui_component::{WindowExt as _, v_flex};

use crate::theme::{color, tokens};

/// How many files the question names.
const NAMED: usize = 5;

/// The title and the lines under it.
fn question(names: &[String]) -> (SharedString, Vec<String>) {
    if let [name] = names {
        return (format!("Save changes to {name}?").into(), Vec::new());
    }
    let mut lines: Vec<String> = names.iter().take(NAMED).cloned().collect();
    if names.len() > NAMED {
        lines.push(format!("and {} more", names.len() - NAMED));
    }
    (
        format!("Save changes to {} files?", names.len()).into(),
        lines,
    )
}

/// Save, Don't save or Cancel. `Enter` saves and `Escape` cancels.
pub fn open(
    names: &[String],
    save: impl Fn(&mut Window, &mut App) + 'static,
    discard: impl Fn(&mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) {
    let (title, lines) = question(names);
    let label = if names.len() == 1 { "Save" } else { "Save all" };
    let save = Rc::new(save);
    let discard = Rc::new(discard);
    // The button and the dialog's own `Enter` may both ask for it.
    let saved = Rc::new(Cell::new(false));
    let save = Rc::new(move |window: &mut Window, cx: &mut App| {
        if !saved.replace(true) {
            save(window, cx);
        }
    });
    let focus = cx.focus_handle();
    let first = Cell::new(true);
    window.open_dialog(cx, move |dialog, window, cx| {
        if first.replace(false) {
            window.focus(&focus, cx);
        }
        let mut body = v_flex().gap_1().child("Your changes are lost if you don't save them.");
        for line in &lines {
            body = body.child(
                div()
                    .text_color(color(tokens::TEXT_MUTED))
                    .child(line.clone()),
            );
        }
        let (ok, enter, discard) = (save.clone(), save.clone(), discard.clone());
        dialog
            .title(title.clone())
            .child(body)
            .on_ok(move |_, window, cx| {
                enter(window, cx);
                true
            })
            .footer(
                DialogFooter::new()
                    .child(
                        Button::new("close-discard")
                            .label("Don't save")
                            .debug_selector(|| "close-discard".into())
                            .on_click(move |_, window, cx| {
                                window.close_dialog(cx);
                                discard(window, cx);
                            }),
                    )
                    .child(
                        Button::new("close-cancel")
                            .label("Cancel")
                            .debug_selector(|| "close-cancel".into())
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        Button::new("close-save")
                            .primary()
                            .label(label)
                            .track_focus(&focus)
                            .debug_selector(|| "close-save".into())
                            .on_click(move |_, window, cx| {
                                window.close_dialog(cx);
                                ok(window, cx);
                            }),
                    ),
            )
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_question_names_up_to_five() {
        let names: Vec<String> = (1..=9).map(|n| format!("{n}.rs")).collect();
        let (title, lines) = question(&names[..1]);
        assert_eq!(title.as_ref(), "Save changes to 1.rs?");
        assert!(lines.is_empty());
        let (title, lines) = question(&names[..3]);
        assert_eq!(title.as_ref(), "Save changes to 3 files?");
        assert_eq!(lines, ["1.rs", "2.rs", "3.rs"]);
        let (_, lines) = question(&names);
        assert_eq!(lines.len(), 6);
        assert_eq!(lines[5], "and 4 more");
    }
}
