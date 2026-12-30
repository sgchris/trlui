//! The whole of one value, beside the grid (database spec §9).

use std::fmt::Write as _;
use std::sync::Arc;

use gpui::{
    AppContext as _, ClipboardItem, Context, Entity, EventEmitter, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, Styled as _, Task, Window, div,
    prelude::FluentBuilder as _,
    px,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::{Editor, EditorState, Escape};
use gpui_component::{Sizable as _, h_flex, v_flex};
use gpui_kit_assets::IconName;
use trlui_db::export::plain;
use trlui_db::json::{is_json_container, pretty};
use trlui_db::model::{Cell, Column, Outcome, RunReport};

use crate::theme::{META_FONT_SIZE, color, tokens};
use crate::ui::{cut_text, icon_button};

pub const MIN_WIDTH: f32 = 240.0;
/// Of the results' width.
const MAX_SHARE: f32 = 0.6;
/// The grid keeps at least this.
pub const GRID_MIN_WIDTH: f32 = 320.0;
/// Bytes of a binary value that are dumped.
const HEX_BYTES: usize = 64 * 1024;
const HEX_LINE: usize = 16;
/// Bytes of a text value that are shown; the editor would stall on more.
pub const MAX_SHOWN: usize = 5_000_000;
/// Values above this size are copied in the background.
const BACKGROUND_COPY: usize = 1_000_000;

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

/// Whether the panel shows only the start of this value.
pub fn is_cut(cell: &Cell) -> bool {
    matches!(cell, Cell::Text(s) | Cell::Number(s) | Cell::Json(s) if s.len() > MAX_SHOWN)
}

pub fn value_body(cell: &Cell) -> ValueBody {
    if let Cell::Text(s) | Cell::Number(s) | Cell::Json(s) = cell
        && s.len() > MAX_SHOWN
    {
        let mut end = MAX_SHOWN;
        while !s.is_char_boundary(end) {
            end -= 1;
        }
        // Unformatted: cut JSON doesn't parse.
        return ValueBody::Text(s[..end].to_string());
    }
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
    report: Arc<RunReport>,
    /// None while it is prepared, and for `NULL`.
    body: Option<Entity<EditorState>>,
    _build: Task<()>,
}

impl EventEmitter<CloseValue> for ValuePanel {}

fn column_at(report: &RunReport, (_, col): (usize, usize)) -> Option<&Column> {
    match &report.outcome {
        Outcome::Rows(set) => set.columns.get(col),
        _ => None,
    }
}

fn cell_at(report: &RunReport, (row, col): (usize, usize)) -> Option<&Cell> {
    match &report.outcome {
        Outcome::Rows(set) => set.rows.get(row)?.get(col),
        _ => None,
    }
}

impl ValuePanel {
    /// Shows at once; the value is prepared in the background, and dropped if
    /// the panel is replaced first.
    pub fn new(
        report: Arc<RunReport>,
        at: (usize, usize),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let source = report.clone();
        let body = cx.background_spawn(async move {
            match value_body(cell_at(&source, at)?) {
                ValueBody::Null => None,
                ValueBody::Text(text) | ValueBody::Hex(text) => Some((text, "text")),
                ValueBody::Json(text) => Some((text, "json")),
            }
        });
        let build = cx.spawn_in(window, async move |this, cx| {
            let Some((text, language)) = body.await else {
                return;
            };
            this.update_in(cx, |this, window, cx| {
                this.body = Some(cx.new(|cx| {
                    EditorState::new(window, cx)
                        .language(language)
                        .line_number(false)
                        .soft_wrap(true)
                        .folding(false)
                        .searchable(true)
                        .default_value(text)
                }));
                cx.notify();
            })
            .ok();
        });
        Self {
            at,
            report,
            body: None,
            _build: build,
        }
    }

    /// The value as stored, not as formatted here.
    fn copy(&mut self, cx: &mut Context<Self>) {
        let Some(cell) = cell_at(&self.report, self.at) else {
            return;
        };
        if cell.size() <= BACKGROUND_COPY {
            cx.write_to_clipboard(ClipboardItem::new_string(plain(cell)));
            return;
        }
        let (report, at) = (self.report.clone(), self.at);
        let text = cx.background_spawn(async move { cell_at(&report, at).map(plain) });
        cx.spawn(async move |_, cx| {
            if let Some(text) = text.await {
                cx.update(|cx| cx.write_to_clipboard(ClipboardItem::new_string(text)));
            }
        })
        .detach();
    }

    #[cfg(test)]
    pub fn text(&self, cx: &gpui::App) -> String {
        match (&self.body, cell_at(&self.report, self.at)) {
            (Some(body), _) => body.read(cx).value().to_string(),
            (None, Some(Cell::Null)) => "NULL".into(),
            _ => String::new(),
        }
    }
}

impl Render for ValuePanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let column = column_at(&self.report, self.at);
        let cell = cell_at(&self.report, self.at);
        let null = matches!(cell, Some(Cell::Null));
        let cut = cell.is_some_and(is_cut);
        let header = h_flex()
            .flex_none()
            .h(px(32.0))
            .pl(px(12.0))
            .pr(px(4.0))
            .gap_2()
            .border_b_1()
            .border_color(color(tokens::BORDER))
            .child(
                div()
                    .min_w_0()
                    .children(column.map(|c| cut_text("value-column", c.name.clone()))),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(META_FONT_SIZE))
                    .text_color(color(tokens::TEXT_MUTED))
                    .children(column.and_then(|c| c.type_name.clone()).map(|t| cut_text("value-type", t))),
            )
            .child(
                Button::new("value-copy")
                    .ghost()
                    .small()
                    .label("Copy")
                    .on_click(cx.listener(|this, _, _, cx| this.copy(cx))),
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
            .children(cut.then(|| {
                div()
                    .debug_selector(|| "value-cut".into())
                    .flex_none()
                    .px(px(12.0))
                    .py(px(4.0))
                    .text_size(px(META_FONT_SIZE))
                    .text_color(color(tokens::TEXT_MUTED))
                    .child("Only the first 5 MB are shown. Copy gives the whole value.")
            }))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .when(null, |d| {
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
    fn a_large_value_is_cut_and_not_formatted() {
        let long = format!("[\"{}\"]", "é".repeat(MAX_SHOWN));
        for cell in [Cell::Text(long.clone()), Cell::Json(long.clone())] {
            assert!(is_cut(&cell));
            let ValueBody::Text(shown) = value_body(&cell) else {
                panic!("formatted");
            };
            assert!(shown.len() <= MAX_SHOWN && shown.len() > MAX_SHOWN - 4);
            assert!(long.starts_with(&shown));
        }
        assert!(!is_cut(&Cell::Text("x".repeat(MAX_SHOWN))));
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
