//! The whole of one value, beside the grid (database spec §9).

use std::fmt::Write as _;

use gpui::{
    AppContext as _, ClipboardItem, Context, Entity, EventEmitter, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, Styled as _, Window, div, prelude::FluentBuilder as _,
    px,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::{Editor, EditorState, Escape};
use gpui_component::{Sizable as _, h_flex, v_flex};
use gpui_kit_assets::IconName;
use trlui_db::export::plain;
use trlui_db::json::{is_json_container, pretty};
use trlui_db::model::{Cell, Column};

use crate::theme::{META_FONT_SIZE, color, tokens};
use crate::ui::icon_button;

pub const MIN_WIDTH: f32 = 240.0;
/// Of the results' width.
const MAX_SHARE: f32 = 0.6;
/// The grid keeps at least this.
pub const GRID_MIN_WIDTH: f32 = 320.0;
/// Bytes of a binary value that are dumped.
const HEX_BYTES: usize = 64 * 1024;
const HEX_LINE: usize = 16;

/// What the panel shows of a value.
#[derive(Debug, Clone, PartialEq)]
pub enum ValueBody {
    Null,
    Text(String),
    /// Formatted.
    Json(String),
    Hex(String),
}

fn hex_dump(bytes: &[u8]) -> String {
    let mut out = String::new();
    for (i, chunk) in bytes[..bytes.len().min(HEX_BYTES)]
        .chunks(HEX_LINE)
        .enumerate()
    {
        let hex: Vec<String> = chunk.iter().map(|b| format!("{b:02x}")).collect();
        let ascii: String = chunk
            .iter()
            .map(|&b| match b {
                b' '..=b'~' => b as char,
                _ => '.',
            })
            .collect();
        let newline = if i == 0 { "" } else { "\n" };
        let _ = write!(
            out,
            "{newline}{:08x}  {:<47}  {ascii}",
            i * HEX_LINE,
            hex.join(" ")
        );
    }
    if bytes.len() > HEX_BYTES {
        let _ = write!(
            out,
            "\nOnly the first 64 KB of {} bytes are shown.",
            bytes.len()
        );
    }
    out
}

pub fn value_body(cell: &Cell) -> ValueBody {
    let formatted = |json: &str| match pretty(json, 0) {
        Some(formatted) => ValueBody::Json(formatted),
        None => ValueBody::Text(json.to_string()),
    };
    match cell {
        Cell::Null => ValueBody::Null,
        Cell::Json(json) => formatted(json),
        Cell::Text(text) if is_json_container(text) => formatted(text),
        Cell::Binary(bytes) => ValueBody::Hex(hex_dump(bytes)),
        other => ValueBody::Text(plain(other)),
    }
}

/// The panel's width for a saved share of the `available` width.
pub fn panel_width(fraction: f32, available: f32) -> f32 {
    let max = (MAX_SHARE * available).min(available - GRID_MIN_WIDTH);
    (fraction * available).min(max).max(MIN_WIDTH)
}

pub struct CloseValue;

pub struct ValuePanel {
    /// Row and data column.
    pub at: (usize, usize),
    column: Column,
    cell: Cell,
    /// None for `NULL`.
    body: Option<Entity<EditorState>>,
}

impl EventEmitter<CloseValue> for ValuePanel {}

impl ValuePanel {
    pub fn new(
        at: (usize, usize),
        column: Column,
        cell: Cell,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let body = match value_body(&cell) {
            ValueBody::Null => None,
            ValueBody::Text(text) | ValueBody::Hex(text) => Some((text, "text")),
            ValueBody::Json(text) => Some((text, "json")),
        }
        .map(|(text, language)| {
            cx.new(|cx| {
                EditorState::new(window, cx)
                    .language(language)
                    .line_number(false)
                    .soft_wrap(true)
                    .folding(false)
                    .searchable(true)
                    .default_value(text)
            })
        });
        Self {
            at,
            column,
            cell,
            body,
        }
    }

    #[cfg(test)]
    pub fn text(&self, cx: &gpui::App) -> String {
        self.body
            .as_ref()
            .map_or_else(|| "NULL".into(), |b| b.read(cx).value().to_string())
    }
}

impl Render for ValuePanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let header = h_flex()
            .flex_none()
            .h(px(32.0))
            .pl(px(12.0))
            .pr(px(4.0))
            .gap_2()
            .border_b_1()
            .border_color(color(tokens::BORDER))
            .child(div().min_w_0().truncate().child(self.column.name.clone()))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(META_FONT_SIZE))
                    .text_color(color(tokens::TEXT_MUTED))
                    .children(self.column.type_name.clone()),
            )
            .child(
                Button::new("value-copy")
                    .ghost()
                    .small()
                    .label("Copy")
                    // The value as stored, not as formatted here.
                    .on_click(cx.listener(|this, _, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(plain(&this.cell)));
                    })),
            )
            .child(
                div().debug_selector(|| "value-close".into()).child(
                    icon_button("value-close", IconName::Close)
                        .tooltip("Close")
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(CloseValue))),
                ),
            );
        v_flex()
            .size_full()
            .debug_selector(|| "value-panel".into())
            .on_action(cx.listener(|_, _: &Escape, _, cx| cx.emit(CloseValue)))
            .child(header)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .when(self.body.is_none(), |d| {
                        d.px(px(12.0))
                            .py(px(8.0))
                            .italic()
                            .text_color(color(tokens::TEXT_MUTED))
                            .child("NULL")
                    })
                    .children(
                        self.body
                            .as_ref()
                            .map(|body| Editor::new(body).appearance(false).readonly(true).h_full()),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use trlui_db::model::Cell;

    use super::*;

    #[test]
    fn width_rules() {
        assert_eq!(panel_width(0.25, 1200.0), 300.0);
        assert_eq!(panel_width(0.25, 800.0), 240.0);
        assert_eq!(panel_width(0.9, 1000.0), 600.0);
        assert_eq!(panel_width(0.9, 700.0), 380.0);
        assert_eq!(panel_width(0.25, 500.0), 240.0);
    }

    #[test]
    fn body_table() {
        assert_eq!(value_body(&Cell::Null), ValueBody::Null);
        assert_eq!(value_body(&Cell::Text("a\nb".into())), ValueBody::Text("a\nb".into()));
        assert_eq!(value_body(&Cell::Text("123".into())), ValueBody::Text("123".into()));
        assert_eq!(value_body(&Cell::Number("1.50".into())), ValueBody::Text("1.50".into()));
        assert_eq!(value_body(&Cell::Bool(false)), ValueBody::Text("false".into()));
        let formatted = ValueBody::Json("{\n  \"a\": [1, 2]\n}".into());
        assert_eq!(value_body(&Cell::Text("{\"a\":[1,2]}".into())), formatted);
        assert_eq!(value_body(&Cell::Json("{\"a\":[1,2]}".into())), formatted);
        assert_eq!(value_body(&Cell::Json("{bad".into())), ValueBody::Text("{bad".into()));
        let bytes = b"Hello, world!\x00\x01\x02\x03".to_vec();
        assert_eq!(
            value_body(&Cell::Binary(bytes)),
            ValueBody::Hex(
                "00000000  48 65 6c 6c 6f 2c 20 77 6f 72 6c 64 21 00 01 02  Hello, world!...\n\
                 00000010  03                                               ."
                    .into()
            )
        );
    }

    #[test]
    fn hex_is_cut_at_64_kb() {
        let ValueBody::Hex(dump) = value_body(&Cell::Binary(vec![0; 70_000])) else {
            panic!("not hex");
        };
        let lines: Vec<&str> = dump.lines().collect();
        assert_eq!(lines.len(), 4096 + 1);
        assert!(lines[4095].starts_with("0000fff0  "));
        assert_eq!(lines[4096], "Only the first 64 KB of 70000 bytes are shown.");
    }
}
