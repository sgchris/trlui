//! The breadcrumb, the change bar and the status bar of the open file.

use std::path::PathBuf;

use gpui::{
    AnyElement, App, ClipboardItem, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Styled as _, Window, div, prelude::FluentBuilder as _, px,
};
use gpui_component::button::Button;
use gpui_component::input::RopeExt as _;
use gpui_component::{Sizable as _, h_flex};
use gpui_kit_assets::IconName;
use trlui_code::edit::Indent;

use super::document::{DiskState, Document};
use super::documents::{Close, Documents};
use crate::shell::confirm::{ConfirmSpec, open_confirm};
use crate::theme::{META_FONT_SIZE, color, tokens};
use crate::ui::{icon, status_bar_shell};

const BREADCRUMB_HEIGHT: f32 = 28.0;

/// The path of the file, from the worktree down.
pub fn breadcrumb(documents: &Documents, cx: &App) -> Option<AnyElement> {
    let path = documents.active()?.read(cx).path();
    let relative = documents
        .root()
        .and_then(|root| path.strip_prefix(root).ok())
        .unwrap_or(path);
    let parts: Vec<String> = relative
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    let last = parts.len().saturating_sub(1);
    let mut line = h_flex()
        .h(px(BREADCRUMB_HEIGHT))
        .flex_none()
        .px(px(12.0))
        .gap(px(4.0))
        .min_w_0()
        .overflow_hidden()
        .text_size(px(META_FONT_SIZE))
        .text_color(color(tokens::TEXT_MUTED))
        .debug_selector(|| "code-breadcrumb".into());
    for (i, part) in parts.into_iter().enumerate() {
        if i > 0 {
            line = line.child(icon(IconName::ChevronRight, tokens::TEXT_MUTED).size(px(12.0)));
        }
        line = line.child(
            div()
                .whitespace_nowrap()
                .when(i == last, |part| part.text_color(color(tokens::TEXT)))
                .child(part),
        );
    }
    Some(line.into_any_element())
}

/// What the change bar offers.
struct Offer {
    text: &'static str,
    buttons: Vec<Button>,
}

fn button(id: &'static str, label: &'static str) -> Button {
    Button::new(id)
        .label(label)
        .small()
        .debug_selector(move || id.into())
}

fn offer(
    documents: &Entity<Documents>,
    doc: &Document,
    gone: bool,
) -> Option<Offer> {
    let path: PathBuf = doc.path().to_path_buf();
    let act = |b: Button, run: fn(&mut Documents, &PathBuf, &mut Window, &mut gpui::Context<Documents>)| {
        let (documents, path) = (documents.clone(), path.clone());
        b.on_click(move |_, window, cx| {
            documents.update(cx, |d, cx| run(d, &path, window, cx));
        })
    };
    if gone {
        if !doc.dirty {
            return None;
        }
        let editor = doc.editor.clone();
        let copy = button("code-bar-copy", "Copy all text").on_click(move |_, _, cx| {
            if let Some(editor) = &editor {
                let text = editor.read(cx).value().to_string();
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            }
        });
        let close = act(button("code-bar-close", "Close"), |d, path, window, cx| {
            d.close(Close::One(path.clone()), window, cx)
        });
        return Some(Offer {
            text: "The worktree of this file was deleted.",
            buttons: vec![copy, close],
        });
    }
    let reload = || {
        act(button("code-bar-reload", "Reload"), |d, path, _, cx| {
            d.reload(path, cx)
        })
    };
    match doc.disk {
        DiskState::Same => None,
        DiskState::Changed => {
            let other = if doc.refused {
                act(
                    button("code-bar-overwrite", "Overwrite"),
                    |d, path, _, cx| d.save(path, true, cx).detach(),
                )
            } else {
                act(button("code-bar-keep", "Keep mine"), |d, path, _, cx| {
                    d.keep_mine(path, cx)
                })
            };
            Some(Offer {
                text: "This file changed on disk.",
                buttons: vec![reload(), other],
            })
        }
        DiskState::Deleted => Some(Offer {
            text: "This file was deleted.",
            buttons: vec![act(
                button("code-bar-save-anyway", "Save anyway"),
                |d, path, _, cx| d.save(path, true, cx).detach(),
            )],
        }),
    }
}

/// Shown when the file and the disk have gone different ways.
pub fn change_bar(documents: &Entity<Documents>, cx: &App) -> Option<AnyElement> {
    let all = documents.read(cx);
    let doc = all.active()?.read(cx);
    let gone = all.root().is_some_and(|root| all.is_root_gone(root));
    let offer = offer(documents, doc, gone)?;
    Some(
        h_flex()
            .flex_none()
            .gap(px(8.0))
            .px(px(12.0))
            .py(px(4.0))
            .bg(color(tokens::WARNING_BG))
            .border_b_1()
            .border_color(color(tokens::BORDER))
            .debug_selector(|| "code-change-bar".into())
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_color(color(tokens::WARNING_TEXT))
                    .child(offer.text),
            )
            .children(offer.buttons)
            .into_any_element(),
    )
}

/// Before closing a file whose worktree is gone: it can't be saved.
pub fn ask_discard(
    name: &str,
    discard: impl Fn(&mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) {
    open_confirm(
        ConfirmSpec {
            title: format!("Close {name} without saving?").into(),
            body: "Its worktree was deleted, so it can't be saved. The changes are lost.".into(),
            items: Vec::new(),
            confirm_label: "Close without saving".into(),
            destructive: true,
            focus_cancel: true,
        },
        discard,
        window,
        cx,
    );
}

/// "Ln 3, Col 9", both from 1, the column in characters.
fn position(doc: &Document, cx: &App) -> Option<(String, Option<String>)> {
    let editor = doc.editor.as_ref()?.read(cx);
    let text = editor.text();
    let cursor = editor.cursor();
    let at = editor.cursor_position();
    let line = at.line as usize;
    let column = text.slice(text.line_start_offset(line)..cursor).chars().count() + 1;
    let place = format!("Ln {}, Col {column}", at.line + 1);
    let cursors = doc.selections.len();
    let more = if cursors > 1 {
        Some(format!("{cursors} cursors"))
    } else {
        (doc.selected > 0).then(|| format!("{} selected", doc.selected))
    };
    Some((place, more))
}

pub fn status_bar(documents: &Documents, cx: &App) -> Option<AnyElement> {
    let doc = documents.active()?.read(cx);
    let (place, more) = position(doc, cx)?;
    let item = |selector: &'static str, text: String| {
        div()
            .whitespace_nowrap()
            .debug_selector(move || selector.into())
            .child(text)
    };
    let indent = match doc.indent {
        Indent::Tabs => "Tabs".to_string(),
        Indent::Spaces(n) => format!("Spaces: {n}"),
    };
    Some(
        status_bar_shell()
            .debug_selector(|| "code-status".into())
            .child(item("code-status-language", doc.language.name.to_string()))
            .child(item("code-status-position", place))
            .children(more.map(|more| item("code-status-selection", more)))
            .child(item("code-status-indent", indent))
            .child(item(
                "code-status-eol",
                Documents::eol_name(doc.eol).to_string(),
            ))
            .children(
                doc.large
                    .then(|| item("code-status-large", "Large file".to_string())),
            )
            .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::code::documents_tests::open;
    use gpui::TestAppContext;

    #[gpui::test]
    fn the_status_bar_says_where_and_what(cx: &mut TestAppContext) {
        let mut f = open(cx);
        std::fs::write(f.file("a.rs"), "é🙂x\r\nabc\r\n").unwrap();
        f.open("a.rs");
        let doc = f.doc("a.rs");
        let shown = |f: &mut crate::code::documents_tests::Fixture| {
            f.cx.update(|_, cx| position(doc.read(cx), cx)).unwrap()
        };
        let select = |f: &mut crate::code::documents_tests::Fixture,
                      sels: Vec<(std::ops::Range<usize>, bool)>| {
            let editor = f.cx.update(|_, cx| doc.read(cx).editor.clone().unwrap());
            f.cx
                .update(|_, cx| editor.update(cx, |e, cx| e.set_selections(sels, cx)));
            f.park();
        };
        assert_eq!(shown(&mut f), ("Ln 1, Col 1".into(), None));
        // Columns are characters, not bytes.
        select(&mut f, vec![(6..6, false)]);
        assert_eq!(shown(&mut f), ("Ln 1, Col 3".into(), None));
        select(&mut f, vec![(0..6, false)]);
        assert_eq!(
            shown(&mut f),
            ("Ln 1, Col 3".into(), Some("2 selected".into()))
        );
        select(&mut f, vec![(0..0, false), (8..8, false), (9..9, false)]);
        assert_eq!(shown(&mut f).1.as_deref(), Some("3 cursors"));
    }
}
