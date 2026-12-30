//! The results table's rows, columns and cell texts, and the block selected in it.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    Action, App, AppContext as _, Bounds, ClipboardItem, Context, Entity, Focusable as _, Font,
    FontStyle, InteractiveElement as _, IntoElement, KeyBinding, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, ParentElement as _, Pixels, Point, ScrollStrategy, SharedString,
    StatefulInteractiveElement as _, Styled as _, Task, TextRun, Window, actions, canvas, div,
    prelude::FluentBuilder as _, px,
};
use gpui_component::ActiveTheme as _;
use gpui_component::menu::PopupMenu;
use gpui_component::table::{Column, DataTable, TableDelegate, TableState};
use gpui_component::tooltip::Tooltip;
use gpui_component::{Sizable as _, Size};
use trlui_db::model::{Cell, Outcome, ResultSet, RunReport};

use super::selection::{CopyAs, GridSelection, Move, copy_text, selected_size};
use crate::ui::cut_text;
use crate::theme::{UI_FONT_SIZE, color, tokens};

/// A key or menu item that moves the selection.
#[derive(Clone, PartialEq, Action)]
#[action(namespace = results_grid, no_json)]
pub struct MoveSelection {
    to: Key,
    extend: bool,
}

/// [`Move`] before the page size is known.
#[derive(Clone, Copy, PartialEq)]
enum Key {
    Up,
    Down,
    Left,
    Right,
    RowStart,
    RowEnd,
    PageUp,
    PageDown,
    Top,
    Bottom,
}

actions!(
    results_grid,
    [
        SelectAllRows,
        CopyCells,
        CopyWithHeaders,
        CopyAsJson,
        OpenValue,
        Dismiss
    ]
);

/// Where the grid's keys apply: the table inside it, so they win over its own.
const CONTEXT: &str = "ResultsGrid > DataTable";
const ROW_HEIGHT: f32 = 28.0;
/// Between steps while a drag is past an edge.
const SCROLL_EVERY: Duration = Duration::from_millis(50);
/// Text above this size is built in the background.
const BACKGROUND_COPY: usize = 1_000_000;

/// Call after `gpui_component::init`, so these win over the table's keys.
pub fn bind_keys(cx: &mut App) {
    let main = if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    };
    let moves = [
        ("up", Key::Up),
        ("down", Key::Down),
        ("left", Key::Left),
        ("right", Key::Right),
        ("home", Key::RowStart),
        ("end", Key::RowEnd),
        ("pageup", Key::PageUp),
        ("pagedown", Key::PageDown),
    ];
    let mut bindings = Vec::new();
    for (key, to) in moves {
        for (key, extend) in [(key.to_string(), false), (format!("shift-{key}"), true)] {
            bindings.push(KeyBinding::new(key.leak(), MoveSelection { to, extend }, Some(CONTEXT)));
        }
    }
    for (key, to) in [("home", Key::Top), ("end", Key::Bottom)] {
        for (shift, extend) in [("", false), ("shift-", true)] {
            let key = format!("{main}-{shift}{key}").leak();
            bindings.push(KeyBinding::new(key, MoveSelection { to, extend }, Some(CONTEXT)));
        }
    }
    bindings.push(KeyBinding::new(format!("{main}-a").leak(), SelectAllRows, Some(CONTEXT)));
    bindings.push(KeyBinding::new(format!("{main}-c").leak(), CopyCells, Some(CONTEXT)));
    bindings.push(KeyBinding::new("enter", OpenValue, Some(CONTEXT)));
    bindings.push(KeyBinding::new("escape", Dismiss, Some(CONTEXT)));
    cx.bind_keys(bindings);
}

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
    selection: GridSelection,
    /// The left button went down on a cell and hasn't come up.
    dragging: bool,
    /// Which way past the grid's edges the drag is.
    edge: (i8, i8),
    scroller: Option<Task<()>>,
    /// The value panel was asked for and not yet closed.
    pub value_open: bool,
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
        let selection = GridSelection::new(rows, widths.len());
        Self {
            report,
            widths,
            number_width,
            selection,
            dragging: false,
            edge: (0, 0),
            scroller: None,
            value_open: false,
        }
    }

    pub fn selection(&self) -> GridSelection {
        self.selection
    }

    pub fn report(&self) -> Arc<RunReport> {
        self.report.clone()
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

    fn context_menu(
        &mut self,
        _row_ix: usize,
        menu: PopupMenu,
        _window: &mut Window,
        _cx: &mut Context<TableState<Self>>,
    ) -> PopupMenu {
        menu.menu("Copy", Box::new(CopyCells))
            .menu("Copy with headers", Box::new(CopyWithHeaders))
            .menu("Copy as JSON", Box::new(CopyAsJson))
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
            .map(|header| match type_name {
                // Its tooltip names the column too, which may be cut.
                Some(type_name) => {
                    let tip = format!("{name} · {type_name}");
                    header
                        .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                        .child(div().min_w_0().truncate().child(name))
                }
                None => header.child(cut_text(("header-name", col_ix), name)),
            })
    }

    fn render_td(
        &mut self,
        row_ix: usize,
        col_ix: usize,
        _window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let Some(index) = col_ix.checked_sub(1) else {
            let selector = format!("row-{row_ix}");
            let number = boxed()
                .justify_end()
                .text_color(color(tokens::TEXT_MUTED))
                .debug_selector(move || selector)
                .child((row_ix + 1).to_string());
            return mouse(number, (row_ix, None), cx);
        };
        let set = self.set();
        let cell = set.and_then(|set| set.rows.get(row_ix)?.get(index));
        let numeric = set
            .and_then(|set| set.columns.get(index))
            .is_some_and(|c| c.numeric);
        let text = cell.map(cell_text).unwrap_or_default();
        let selected = self.selection.contains((row_ix, index));
        let head = selected && self.selection.head() == Some((row_ix, index));
        let selector = format!("cell-{row_ix}-{index}");
        let cell = boxed()
            .relative()
            .debug_selector(move || selector)
            .when(numeric, |b| b.justify_end())
            .when(selected, |b| b.bg(color(tokens::SELECTION_BG)))
            .when(matches!(cell, Some(Cell::Null)), |mut b| {
                b.text_style().font_style = Some(FontStyle::Italic);
                b.text_color(color(tokens::TEXT_MUTED))
            })
            .child(cut_text(SharedString::from(format!("cell-text-{row_ix}-{col_ix}")), text))
            .children(head.then(|| {
                div()
                    .absolute()
                    .inset_0()
                    .border_1()
                    .border_color(color(tokens::ACCENT))
            }));
        mouse(cell, (row_ix, Some(index)), cx)
    }
}

/// Selects with the mouse. A cell without a column is a row's number.
fn mouse(
    cell: gpui::Div,
    (row, col): (usize, Option<usize>),
    cx: &mut Context<TableState<GridDelegate>>,
) -> gpui::Div {
    cell.on_mouse_down(
        MouseButton::Left,
        cx.listener(move |table, event: &MouseDownEvent, window, cx| {
            window.focus(&table.focus_handle(cx), cx);
            let delegate = table.delegate_mut();
            let extend = event.modifiers.shift;
            match col {
                Some(col) => delegate.selection.click((row, col), extend),
                None => delegate.selection.click_row(row, extend),
            }
            delegate.dragging = true;
            delegate.value_open |= event.click_count == 2 && col.is_some();
            cx.notify();
        }),
    )
    // A right click keeps a selection it lands in, so the menu copies all of it.
    .on_mouse_down(
        MouseButton::Right,
        cx.listener(move |table, _, window, cx| {
            window.focus(&table.focus_handle(cx), cx);
            let selection = &mut table.delegate_mut().selection;
            match col {
                Some(col) if !selection.contains((row, col)) => selection.click((row, col), false),
                None if !selection.contains((row, 0)) => selection.click_row(row, false),
                _ => {}
            }
            cx.notify();
        }),
    )
    .on_mouse_move(cx.listener(move |table, _: &MouseMoveEvent, _, cx| {
        let delegate = table.delegate_mut();
        if delegate.dragging {
            let col = col.or_else(|| delegate.selection.head().map(|(_, col)| col));
            delegate.selection.drag_to((row, col.unwrap_or(0)));
            cx.notify();
        }
    }))
}

/// Keep the cell keys move from in view.
fn reveal(table: &mut TableState<GridDelegate>, cx: &mut Context<TableState<GridDelegate>>) {
    if let Some((row, col)) = table.delegate().selection.head() {
        table
            .vertical_scroll_handle
            .scroll_to_item(row, ScrollStrategy::Nearest);
        table.scroll_to_col(col + 1, cx);
    }
    cx.notify();
}

fn press(table: &mut TableState<GridDelegate>, key: &MoveSelection, cx: &mut Context<TableState<GridDelegate>>) {
    let page = table.visible_range().rows().len().saturating_sub(1).max(1);
    let to = match key.to {
        Key::Up => Move::Up,
        Key::Down => Move::Down,
        Key::Left => Move::Left,
        Key::Right => Move::Right,
        Key::RowStart => Move::RowStart,
        Key::RowEnd => Move::RowEnd,
        Key::PageUp => Move::PageUp(page),
        Key::PageDown => Move::PageDown(page),
        Key::Top => Move::Top,
        Key::Bottom => Move::Bottom,
    };
    table.delegate_mut().selection.step(to, key.extend);
    reveal(table, cx);
}

fn copy(table: &mut TableState<GridDelegate>, how: CopyAs, cx: &mut Context<TableState<GridDelegate>>) {
    let delegate = table.delegate();
    let Some(set) = delegate.set() else {
        return;
    };
    let selection = delegate.selection;
    if selected_size(set, &selection) <= BACKGROUND_COPY {
        if let Some(text) = copy_text(set, &selection, how) {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
        return;
    }
    let report = delegate.report.clone();
    let text = cx.background_spawn(async move {
        match &report.outcome {
            Outcome::Rows(set) => copy_text(set, &selection, how),
            _ => None,
        }
    });
    cx.spawn(async move |_, cx| {
        if let Some(text) = text.await {
            cx.update(|cx| cx.write_to_clipboard(ClipboardItem::new_string(text)));
        }
    })
    .detach();
}

impl GridDelegate {
    /// One row and column towards the edge the drag is past.
    fn scroll_drag(&mut self) -> bool {
        let Some((row, col)) = self.selection.head() else {
            return false;
        };
        let (x, y) = self.edge;
        if !self.dragging || (x, y) == (0, 0) {
            return false;
        }
        let shift = |at: usize, by: i8| at.saturating_add_signed(by.into());
        self.selection.drag_to((shift(row, y), shift(col, x)));
        true
    }
}

/// Follow a drag anywhere, also outside the window, and scroll past the edges.
fn drag_moved(
    table: &mut TableState<GridDelegate>,
    at: Point<Pixels>,
    pressed: Option<MouseButton>,
    bounds: Bounds<Pixels>,
    cx: &mut Context<TableState<GridDelegate>>,
) {
    let delegate = table.delegate_mut();
    if !delegate.dragging {
        return;
    }
    if pressed != Some(MouseButton::Left) {
        end_drag(table);
        return;
    }
    let past = |at: Pixels, from: Pixels, to: Pixels| match () {
        () if at < from => -1,
        () if at > to => 1,
        () => 0,
    };
    // Whole rows are dragged over their numbers, left of the cells.
    let x = if delegate.selection.whole_rows() {
        0
    } else {
        past(at.x, bounds.left() + px(delegate.number_width), bounds.right())
    };
    delegate.edge = (
        x,
        // The header takes the first row's height.
        past(at.y, bounds.top() + px(ROW_HEIGHT), bounds.bottom()),
    );
    if delegate.edge == (0, 0) {
        delegate.scroller = None;
    } else if delegate.scroller.is_none() {
        delegate.scroller = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(SCROLL_EVERY).await;
                let scrolled = this.update(cx, |table, cx| {
                    let scrolled = table.delegate_mut().scroll_drag();
                    if scrolled {
                        reveal(table, cx);
                    }
                    scrolled
                });
                if !matches!(scrolled, Ok(true)) {
                    return;
                }
            }
        }));
    }
}

fn end_drag(table: &mut TableState<GridDelegate>) {
    let delegate = table.delegate_mut();
    delegate.dragging = false;
    delegate.edge = (0, 0);
    delegate.scroller = None;
}

/// The table with its keys and the selection's mouse handling.
pub fn grid(table: &Entity<TableState<GridDelegate>>) -> impl IntoElement {
    let rows = DataTable::new(table)
        .stripe(true)
        .bordered(false)
        .with_size(Size::Size(px(ROW_HEIGHT)));
    let dragged = table.clone();
    let tracker = canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let table = dragged.clone();
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                if phase.bubble() {
                    table.update(cx, |table, cx| {
                        drag_moved(table, event.position, event.pressed_button, bounds, cx)
                    });
                }
            });
            let table = dragged.clone();
            window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                if phase.bubble() && event.button == MouseButton::Left {
                    table.update(cx, |table, _| end_drag(table));
                }
            });
        },
    )
    // Without an inset it would lie below the table, and every drag would
    // count as past its top.
    .absolute()
    .top_0()
    .left_0()
    .size_full();
    let on = |how| {
        let table = table.clone();
        move |cx: &mut App| table.update(cx, |table, cx| copy(table, how, cx))
    };
    let (plain, headers, json) = (on(CopyAs::Plain), on(CopyAs::WithHeaders), on(CopyAs::Json));
    let (moved, all) = (table.clone(), table.clone());
    let (opened, dismissed) = (table.clone(), table.clone());
    div()
        .size_full()
        .relative()
        .key_context("ResultsGrid")
        .on_action(move |key: &MoveSelection, _, cx| {
            moved.update(cx, |table, cx| press(table, key, cx));
        })
        .on_action(move |_: &SelectAllRows, _, cx| {
            all.update(cx, |table, cx| {
                table.delegate_mut().selection.all();
                cx.notify();
            });
        })
        .on_action(move |_: &OpenValue, _, cx| {
            opened.update(cx, |table, cx| {
                let delegate = table.delegate_mut();
                delegate.value_open |= delegate.selection.head().is_some();
                cx.notify();
            });
        })
        // The value panel closes first, then the selection goes.
        .on_action(move |_: &Dismiss, _, cx| {
            dismissed.update(cx, |table, cx| {
                let delegate = table.delegate_mut();
                if !std::mem::take(&mut delegate.value_open) {
                    delegate.selection.clear();
                }
                cx.notify();
            });
        })
        .on_action(move |_: &CopyCells, _, cx| plain(cx))
        .on_action(move |_: &CopyWithHeaders, _, cx| headers(cx))
        .on_action(move |_: &CopyAsJson, _, cx| json(cx))
        .child(rows)
        .child(tracker)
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
