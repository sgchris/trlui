//! The results table's rows, columns and cell texts.

use std::collections::HashMap;
use std::sync::Arc;

use gpui::{
    App, Context, Font, FontStyle, InteractiveElement as _, IntoElement, ParentElement as _, Pixels,
    SharedString, StatefulInteractiveElement as _, Styled as _, TextRun, Window, div,
    prelude::FluentBuilder as _, px,
};
use gpui_component::ActiveTheme as _;
use gpui_component::table::{Column, TableDelegate, TableState};
use gpui_component::tooltip::Tooltip;
use trlui_db::model::{Cell, Outcome, ResultSet, RunReport};

use crate::theme::{UI_FONT_SIZE, color, tokens};

/// Characters of a cell that are drawn.
const CELL_CHARS: usize = 300;
/// Bytes of a binary value that are drawn.
const BINARY_BYTES: usize = 32;
/// Rows looked at for the initial widths.
const MEASURED_ROWS: usize = 200;
/// The texts of a column, widest by estimate, that are measured.
const MEASURED_TEXTS: usize = 8;
/// Each side of a cell's text.
const CELL_PADDING: f32 = 12.0;
/// The table keeps this much at a header's right for a sort icon, on columns
/// that have their own padding.
const HEADER_RESERVE: f32 = 8.0;
const MIN_WIDTH: f32 = 48.0;
const MAX_INITIAL_WIDTH: f32 = 400.0;
const MAX_WIDTH: f32 = 1_200.0;

fn size_text(bytes: usize) -> String {
    let kb = bytes as f64 / 1024.0;
    if bytes < 1024 {
        format!("{bytes} B")
    } else if kb < 1024.0 {
        format!("{kb:.1} KB")
    } else {
        format!("{:.1} MB", kb / 1024.0)
    }
}

/// `text` on one line, cut after [`CELL_CHARS`] characters.
fn one_line(text: &str) -> String {
    let mut out = String::new();
    let mut chars = text.chars().peekable();
    let mut count = 0;
    while let Some(c) = chars.next() {
        if count == CELL_CHARS {
            out.push('…');
            break;
        }
        match c {
            '\r' if chars.peek() == Some(&'\n') => continue,
            '\r' | '\n' | '\t' => out.push(' '),
            c => out.push(c),
        }
        count += 1;
    }
    out
}

pub fn cell_text(cell: &Cell) -> SharedString {
    match cell {
        Cell::Null => "NULL".into(),
        Cell::Text(s) | Cell::Number(s) | Cell::Json(s) => one_line(s).into(),
        Cell::Bool(b) => if *b { "true" } else { "false" }.into(),
        Cell::Binary(bytes) => {
            let hex: String = bytes
                .iter()
                .take(BINARY_BYTES)
                .map(|b| format!("{b:02x}"))
                .collect();
            let cut = if bytes.len() > BINARY_BYTES { "…" } else { "" };
            format!("0x{hex}{cut} ({})", size_text(bytes.len())).into()
        }
    }
}

/// The widest of each column's header and first rows, within limits.
///
/// Shaping every cell of a wide result would stall the window, so cells are
/// ranked by the sum of their characters' widths and only the widest are shaped.
pub fn initial_widths(result: &ResultSet, measure: impl Fn(&str) -> f32) -> Vec<f32> {
    let limit = MAX_INITIAL_WIDTH - 2.0 * CELL_PADDING;
    let mut chars: HashMap<char, f32> = HashMap::new();
    let mut estimate = |text: &str| {
        let mut width = 0.0;
        for c in text.chars() {
            width += *chars
                .entry(c)
                .or_insert_with(|| measure(c.encode_utf8(&mut [0; 4])));
            if width >= limit {
                break;
            }
        }
        width
    };
    (0..result.columns.len())
        .map(|column| {
            let mut texts: Vec<(f32, SharedString)> = result
                .rows
                .iter()
                .take(MEASURED_ROWS)
                .filter_map(|row| row.get(column).map(cell_text))
                .map(|text| (estimate(&text), text))
                .collect();
            texts.sort_by(|a, b| b.0.total_cmp(&a.0));
            texts.truncate(MEASURED_TEXTS);
            let header = measure(&result.columns[column].name) + HEADER_RESERVE;
            let widest = texts
                .iter()
                .map(|(_, text)| measure(text))
                .fold(header, f32::max);
            (widest + 2.0 * CELL_PADDING).clamp(MIN_WIDTH, MAX_INITIAL_WIDTH)
        })
        .collect()
}

/// The theme's UI font, which the table draws with. While a view renders, the
/// window's text style doesn't carry it yet.
fn cell_font(window: &Window, cx: &App) -> Font {
    Font {
        family: cx.theme().font_family.clone(),
        ..window.text_style().font()
    }
}

/// The width of one line of cell text.
fn measure(text: &str, font: &Font, window: &Window) -> f32 {
    let run = TextRun {
        len: text.len(),
        font: font.clone(),
        color: gpui::black(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let line = window.text_system().shape_line(
        SharedString::from(text.to_string()),
        px(UI_FONT_SIZE),
        &[run],
        None,
    );
    f32::from(line.width)
}

/// The first column numbers the rows and isn't part of the data.
pub struct GridDelegate {
    report: Arc<RunReport>,
    widths: Vec<f32>,
    number_width: f32,
}

impl GridDelegate {
    /// `report` must hold rows.
    pub fn new(report: Arc<RunReport>, window: &Window, cx: &App) -> Self {
        let font = cell_font(window, cx);
        let measure = |text: &str| measure(text, &font, window);
        let (widths, rows) = match &report.outcome {
            Outcome::Rows(set) => (initial_widths(set, measure), set.rows.len()),
            _ => (Vec::new(), 0),
        };
        let number_width = (measure(&rows.to_string()) + 2.0 * CELL_PADDING).max(MIN_WIDTH);
        Self {
            report,
            widths,
            number_width,
        }
    }

    fn set(&self) -> Option<&ResultSet> {
        match &self.report.outcome {
            Outcome::Rows(set) => Some(set),
            _ => None,
        }
    }
}

/// A cell's box, with the line to the next column.
fn boxed() -> gpui::Div {
    div()
        .size_full()
        .flex()
        .items_center()
        .pl(px(CELL_PADDING))
        // The line takes one of the pixels.
        .pr(px(CELL_PADDING - 1.0))
        .border_r_1()
        .border_color(color(tokens::BORDER))
}

impl TableDelegate for GridDelegate {
    fn columns_count(&self, _cx: &App) -> usize {
        self.set().map_or(0, |set| set.columns.len() + 1)
    }

    fn rows_count(&self, _cx: &App) -> usize {
        self.set().map_or(0, |set| set.rows.len())
    }

    fn column(&self, col_ix: usize, _cx: &App) -> Column {
        // Keys are positions, since names repeat.
        let column = Column::new(col_ix.to_string(), "").p_0().movable(false);
        let Some(index) = col_ix.checked_sub(1) else {
            return column
                .width(px(self.number_width))
                .fixed_left()
                .resizable(false);
        };
        let column = column
            .width(px(self.widths.get(index).copied().unwrap_or(MIN_WIDTH)))
            .min_width(px(MIN_WIDTH))
            .max_width(px(MAX_WIDTH));
        match self.set().and_then(|set| set.columns.get(index)) {
            Some(info) if info.numeric => column.text_right(),
            _ => column,
        }
    }

    /// A double click on a column's border returns to the initial width.
    fn fit_column(
        &mut self,
        col_ix: usize,
        _window: &mut Window,
        _cx: &mut Context<TableState<Self>>,
    ) -> Option<Pixels> {
        let index = col_ix.checked_sub(1)?;
        self.widths.get(index).map(|width| px(*width))
    }

    fn render_th(
        &mut self,
        col_ix: usize,
        _window: &mut Window,
        _cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let info = col_ix
            .checked_sub(1)
            .and_then(|i| self.set()?.columns.get(i));
        let name = info.map(|c| c.name.clone()).unwrap_or_default();
        let type_name = info.and_then(|c| c.type_name.clone());
        let selector = format!("header-{name}");
        boxed()
            .id(("header", col_ix))
            .debug_selector(move || selector)
            .when_some(type_name, |header, type_name| {
                header.tooltip(move |window, cx| {
                    Tooltip::new(type_name.clone()).build(window, cx)
                })
            })
            .child(div().min_w_0().truncate().child(name))
    }

    fn render_td(
        &mut self,
        row_ix: usize,
        col_ix: usize,
        _window: &mut Window,
        _cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let Some(index) = col_ix.checked_sub(1) else {
            return boxed()
                .justify_end()
                .text_color(color(tokens::TEXT_MUTED))
                .child((row_ix + 1).to_string());
        };
        let set = self.set();
        let cell = set.and_then(|set| set.rows.get(row_ix)?.get(index));
        let numeric = set
            .and_then(|set| set.columns.get(index))
            .is_some_and(|c| c.numeric);
        let text = cell.map(cell_text).unwrap_or_default();
        boxed()
            .when(numeric, |b| b.justify_end())
            .when(matches!(cell, Some(Cell::Null)), |mut b| {
                b.text_style().font_style = Some(FontStyle::Italic);
                b.text_color(color(tokens::TEXT_MUTED))
            })
            .child(div().min_w_0().truncate().child(text))
    }
}

#[cfg(test)]
mod tests {
    use trlui_db::model::{Cell, Column, ResultSet, Rest};

    use super::*;

    fn set(names: &[&str], rows: Vec<Vec<Cell>>) -> ResultSet {
        ResultSet {
            columns: names
                .iter()
                .map(|n| Column {
                    name: n.to_string(),
                    type_name: None,
                    numeric: false,
                })
                .collect(),
            rows,
            rest: Rest::None,
            size_limited: false,
            sql: String::new(),
            replayable: true,
        }
    }

    fn eight_px(text: &str) -> f32 {
        8.0 * text.chars().count() as f32
    }

    #[test]
    fn narrow_and_wide_columns() {
        let ids = (1..=5)
            .map(|i| vec![Cell::Number(i.to_string()), Cell::Text("x".repeat(2_000))])
            .collect();
        assert_eq!(
            initial_widths(&set(&["id", "text"], ids), eight_px),
            [48.0, 400.0]
        );
    }

    #[test]
    fn the_widest_text_counts_among_equally_long_ones() {
        let measure = |text: &str| {
            text.chars().map(|c| if c == '0' { 20.0 } else { 10.0 }).sum()
        };
        let rows = (11..=19)
            .chain([20])
            .map(|i| vec![Cell::Number(format!("{i}.5"))])
            .collect();
        assert_eq!(initial_widths(&set(&["n"], rows), measure), [74.0]);
    }

    #[test]
    fn a_header_has_room_beside_the_sort_icon_space() {
        let result = set(&["total"], vec![vec![Cell::Number("1".into())]]);
        // 40 of name, 24 of padding, 8 the table keeps at the header's right.
        assert_eq!(initial_widths(&result, eight_px), [72.0]);
    }

    #[test]
    fn measuring_is_bounded_for_many_similar_texts() {
        let shaped = std::cell::Cell::new(0);
        let measure = |text: &str| {
            if text.chars().count() > 1 {
                shaped.set(shaped.get() + 1);
            }
            eight_px(text)
        };
        let rows = (0..200)
            .map(|i| vec![Cell::Number(format!("{}", 100_000 + i))])
            .collect();
        assert_eq!(initial_widths(&set(&["id"], rows), measure), [72.0]);
        // The header and the widest few.
        assert!(shaped.get() <= 9, "{}", shaped.get());
    }

    #[test]
    fn widths_for_many_and_repeated_columns() {
        let mut names = vec!["id", "id"];
        names.resize(250, "value");
        let widths = initial_widths(&set(&names, vec![]), eight_px);
        assert_eq!(widths.len(), 250);
        assert_eq!(widths[0], widths[1]);
        assert!(initial_widths(&set(&[], vec![]), eight_px).is_empty());
    }

    #[gpui::test]
    fn widths_are_measured_in_the_font_the_cells_are_drawn_in(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_component::init);
        let window = cx.add_empty_window();
        window.update(|window, cx| {
            gpui_component::Theme::update(cx, |theme| theme.font_family = "Cell Font".into());
            assert_eq!(cell_font(window, cx).family, "Cell Font");
        });
    }

    #[test]
    fn cell_text_table() {
        let text = |cell: Cell| cell_text(&cell).to_string();
        assert_eq!(text(Cell::Text("a\r\nb\nc\td".into())), "a b c d");
        assert_eq!(text(Cell::Text("é".repeat(301))), format!("{}…", "é".repeat(300)));
        assert_eq!(text(Cell::Text("é".repeat(300))), "é".repeat(300));
        assert_eq!(text(Cell::Null), "NULL");
        assert_eq!(text(Cell::Text("NULL".into())), "NULL");
        assert_eq!(text(Cell::Bool(true)), "true");
        assert_eq!(text(Cell::Binary(vec![0xab, 1])), "0xab01 (2 B)");
        assert_eq!(
            text(Cell::Binary(vec![0; 40])),
            format!("0x{}… (40 B)", "00".repeat(32))
        );
        assert_eq!(
            text(Cell::Binary(vec![0; 1_229])),
            format!("0x{}… (1.2 KB)", "00".repeat(32))
        );
    }
}
