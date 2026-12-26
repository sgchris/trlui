//! The block of cells selected in the results grid, and the text it copies as
//! (database spec §8.3).

use std::ops::Range;

use trlui_db::export::{plain, tsv};
use trlui_db::json::{json_keys, record};
use trlui_db::model::{Cell, Column, ResultSet};

/// A selected block, from an `anchor` cell to the `head` that moves.
#[derive(Debug, Clone, Copy)]
pub struct GridSelection {
    rows: usize,
    cols: usize,
    anchor: Option<(usize, usize)>,
    head: Option<(usize, usize)>,
    whole_rows: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Move {
    Up,
    Down,
    Left,
    Right,
    RowStart,
    RowEnd,
    PageUp(usize),
    PageDown(usize),
    Top,
    Bottom,
}

fn span(a: usize, b: usize) -> Range<usize> {
    a.min(b)..a.max(b) + 1
}

impl GridSelection {
    pub fn new(rows: usize, cols: usize) -> Self {
        Self {
            rows,
            cols,
            anchor: None,
            head: None,
            whole_rows: false,
        }
    }

    fn clamp(&self, (row, col): (usize, usize)) -> Option<(usize, usize)> {
        Some((
            row.min(self.rows.checked_sub(1)?),
            col.min(self.cols.checked_sub(1)?),
        ))
    }

    /// Select a cell; with `extend`, the block from the anchor to it.
    pub fn click(&mut self, cell: (usize, usize), extend: bool) {
        self.head = self.clamp(cell);
        if !extend || self.anchor.is_none() {
            self.anchor = self.head;
            self.whole_rows = false;
        }
    }

    pub fn click_row(&mut self, row: usize, extend: bool) {
        let col = self.head.map_or(0, |(_, col)| col);
        self.click((row, col), extend);
        self.whole_rows = true;
    }

    /// Move the head, keeping what kind of selection this is.
    pub fn drag_to(&mut self, cell: (usize, usize)) {
        if self.anchor.is_some() {
            self.head = self.clamp(cell);
        }
    }

    /// A key press; with nothing selected, it selects the first cell.
    pub fn step(&mut self, m: Move, extend: bool) {
        let Some((row, col)) = self.head else {
            self.click((0, 0), false);
            return;
        };
        let to = match m {
            Move::Up => (row.saturating_sub(1), col),
            Move::Down => (row + 1, col),
            Move::Left => (row, col.saturating_sub(1)),
            Move::Right => (row, col + 1),
            Move::RowStart => (row, 0),
            Move::RowEnd => (row, usize::MAX),
            Move::PageUp(page) => (row.saturating_sub(page), col),
            Move::PageDown(page) => (row.saturating_add(page), col),
            Move::Top => (0, 0),
            Move::Bottom => (usize::MAX, usize::MAX),
        };
        self.click(to, extend);
    }

    pub fn all(&mut self) {
        self.click_row(0, false);
        self.click_row(usize::MAX, true);
    }

    pub fn clear(&mut self) {
        self.anchor = None;
        self.head = None;
        self.whole_rows = false;
    }

    /// The selected rows and columns.
    pub fn range(&self) -> Option<(Range<usize>, Range<usize>)> {
        let (anchor, head) = (self.anchor?, self.head?);
        let cols = if self.whole_rows {
            0..self.cols
        } else {
            span(anchor.1, head.1)
        };
        Some((span(anchor.0, head.0), cols))
    }

    /// The selected cell, if it is only one.
    pub fn single(&self) -> Option<(usize, usize)> {
        let (rows, cols) = self.range()?;
        (!self.whole_rows && rows.len() == 1 && cols.len() == 1).then_some((rows.start, cols.start))
    }

    /// Whether rows were selected by their numbers.
    pub fn whole_rows(&self) -> bool {
        self.whole_rows
    }

    /// The cell that keys move from.
    pub fn head(&self) -> Option<(usize, usize)> {
        self.head
    }

    pub fn contains(&self, (row, col): (usize, usize)) -> bool {
        self.range()
            .is_some_and(|(rows, cols)| rows.contains(&row) && cols.contains(&col))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopyAs {
    Plain,
    WithHeaders,
    Json,
}

/// The selected part of each selected row.
fn selected<'a>(r: &'a ResultSet, s: &GridSelection) -> Option<(&'a [Column], Vec<&'a [Cell]>)> {
    let (rows, cols) = s.range()?;
    let columns = r.columns.get(cols.clone())?;
    let cells = r
        .rows
        .get(rows)?
        .iter()
        .map(|row| row.get(cols.clone()).unwrap_or_default())
        .collect();
    Some((columns, cells))
}

/// Bytes of the selected values.
pub fn selected_size(r: &ResultSet, s: &GridSelection) -> usize {
    selected(r, s).map_or(0, |(_, rows)| {
        rows.iter().flat_map(|row| row.iter()).map(Cell::size).sum()
    })
}

pub fn copy_text(r: &ResultSet, s: &GridSelection, how: CopyAs) -> Option<String> {
    let (columns, rows) = selected(r, s)?;
    Some(match how {
        // One value is pasted as it is, with nothing quoted.
        CopyAs::Plain if s.single().is_some() => plain(rows.first()?.first()?),
        CopyAs::Plain => tsv(None, &rows),
        CopyAs::WithHeaders => tsv(Some(columns), &rows),
        CopyAs::Json => {
            let keys = json_keys(columns);
            if let [row] = rows.as_slice() {
                record(&keys, row, 0)
            } else {
                let records: Vec<String> =
                    rows.iter().map(|row| record(&keys, row, 2)).collect();
                format!("[\n  {}\n]", records.join(",\n  "))
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use trlui_db::model::{Cell, Column, ResultSet, Rest};

    use super::*;

    fn result(names: &[&str], rows: Vec<Vec<Cell>>) -> ResultSet {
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

    fn text(s: &str) -> Cell {
        Cell::Text(s.into())
    }

    fn two_by_two() -> ResultSet {
        result(
            &["a", "b"],
            vec![
                vec![Cell::Number("1".into()), text("x\ty")],
                vec![Cell::Null, text("z")],
            ],
        )
    }

    #[test]
    fn drag_in_any_direction_gives_a_rectangle() {
        for (from, to) in [((1, 1), (3, 2)), ((3, 2), (1, 1)), ((1, 2), (3, 1)), ((3, 1), (1, 2))] {
            let mut s = GridSelection::new(5, 4);
            s.click(from, false);
            s.drag_to(to);
            assert_eq!(s.range(), Some((1..4, 1..3)), "{from:?} {to:?}");
            assert!(s.contains((2, 2)) && !s.contains((0, 1)) && !s.contains((1, 3)));
            assert_eq!(s.single(), None);
        }
    }

    #[test]
    fn shift_arrows_keep_the_anchor() {
        let mut s = GridSelection::new(5, 5);
        s.click((2, 2), false);
        assert_eq!(s.single(), Some((2, 2)));
        s.step(Move::Down, true);
        s.step(Move::Right, true);
        assert_eq!(s.range(), Some((2..4, 2..4)));
        s.step(Move::Up, true);
        s.step(Move::Up, true);
        assert_eq!(s.range(), Some((1..3, 2..4)));
        s.step(Move::Left, false);
        assert_eq!(s.single(), Some((1, 2)));
        s.click((4, 4), true);
        assert_eq!(s.range(), Some((1..5, 2..5)));
    }

    #[test]
    fn moves_stop_at_edges() {
        let mut s = GridSelection::new(10, 3);
        // With nothing selected, a key selects the first cell.
        s.step(Move::Down, false);
        assert_eq!(s.single(), Some((0, 0)));
        for (m, want) in [
            (Move::Up, (0, 0)),
            (Move::Left, (0, 0)),
            (Move::RowEnd, (0, 2)),
            (Move::Right, (0, 2)),
            (Move::PageDown(4), (4, 2)),
            (Move::PageDown(40), (9, 2)),
            (Move::Down, (9, 2)),
            (Move::PageUp(3), (6, 2)),
            (Move::RowStart, (6, 0)),
            (Move::Bottom, (9, 2)),
            (Move::Top, (0, 0)),
        ] {
            s.step(m, false);
            assert_eq!(s.single(), Some(want), "{m:?}");
        }
    }

    #[test]
    fn whole_rows_ignore_columns() {
        let mut s = GridSelection::new(5, 3);
        s.click_row(1, false);
        assert_eq!(s.range(), Some((1..2, 0..3)));
        assert_eq!(s.single(), None);
        s.drag_to((3, 1));
        assert_eq!(s.range(), Some((1..4, 0..3)));
        s.click_row(0, true);
        assert_eq!(s.range(), Some((0..2, 0..3)));
        s.click((2, 2), false);
        assert_eq!(s.range(), Some((2..3, 2..3)));
    }

    #[test]
    fn empty_grid_never_panics() {
        for (rows, cols) in [(0, 0), (0, 3), (3, 0)] {
            let mut s = GridSelection::new(rows, cols);
            s.click((0, 0), false);
            s.click((5, 5), true);
            s.click_row(0, false);
            s.click_row(2, true);
            s.drag_to((1, 1));
            for m in [Move::Up, Move::Down, Move::Left, Move::Right, Move::RowStart, Move::RowEnd, Move::PageUp(5), Move::PageDown(5), Move::Top, Move::Bottom] {
                s.step(m, false);
                s.step(m, true);
            }
            s.all();
            assert_eq!((s.range(), s.single(), s.head()), (None, None, None));
            assert!(!s.contains((0, 0)));
            s.clear();
            assert_eq!(copy_text(&result(&[], vec![]), &s, CopyAs::Plain), None);
        }
    }

    #[test]
    fn select_all_takes_every_row() {
        let mut s = GridSelection::new(3, 2);
        s.all();
        assert_eq!(s.range(), Some((0..3, 0..2)));
        s.clear();
        assert_eq!(s.range(), None);
    }

    fn copied(r: &ResultSet, cells: &[(usize, usize)], how: CopyAs) -> String {
        let mut s = GridSelection::new(r.rows.len(), r.columns.len());
        s.click(cells[0], false);
        if let Some(&to) = cells.get(1) {
            s.drag_to(to);
        }
        copy_text(r, &s, how).unwrap()
    }

    #[test]
    fn copy_one_cell_is_raw() {
        let r = result(&["a"], vec![vec![text("say \"hi\"\tnow\n")]]);
        assert_eq!(copied(&r, &[(0, 0)], CopyAs::Plain), "say \"hi\"\tnow\n");
        let r = result(&["a"], vec![vec![Cell::Null]]);
        assert_eq!(copied(&r, &[(0, 0)], CopyAs::Plain), "");
    }

    #[test]
    fn copy_block_is_tsv() {
        assert_eq!(
            copied(&two_by_two(), &[(0, 0), (1, 1)], CopyAs::Plain),
            trlui_db::export::tsv(None, &[&two_by_two().rows[0], &two_by_two().rows[1]])
        );
        assert!(copied(&two_by_two(), &[(0, 0), (1, 1)], CopyAs::Plain).contains("\"x\ty\""));
    }

    #[test]
    fn copy_with_headers() {
        let got = copied(&two_by_two(), &[(1, 1)], CopyAs::WithHeaders);
        assert_eq!(got, trlui_db::export::tsv(Some(&two_by_two().columns[1..]), &[&two_by_two().rows[1][1..]]));
        assert!(got.starts_with('b') && got.ends_with('z'), "{got:?}");
    }

    #[test]
    fn copy_uses_full_values() {
        let long = "é".repeat(1_000);
        let r = result(&["a", "b"], vec![vec![text(&long), text("x")]]);
        assert_eq!(copied(&r, &[(0, 0)], CopyAs::Plain), long);
        assert!(copied(&r, &[(0, 0), (0, 1)], CopyAs::Plain).starts_with(&long));
    }

    #[test]
    fn copy_json_nests() {
        let r = result(
            &["id", "id", "doc"],
            vec![
                vec![Cell::Number("1".into()), Cell::Null, text(r#"{"a":[1]}"#)],
                vec![Cell::Number("2".into()), Cell::Null, text("no")],
            ],
        );
        assert_eq!(
            copied(&r, &[(0, 2)], CopyAs::Json),
            "{\n  \"doc\": {\n    \"a\": [1]\n  }\n}"
        );
        assert_eq!(
            copied(&r, &[(0, 0), (1, 1)], CopyAs::Json),
            "[\n  {\n    \"id\": 1,\n    \"id_2\": null\n  },\n  {\n    \"id\": 2,\n    \"id_2\": null\n  }\n]"
        );
    }

    #[test]
    fn selected_size_counts_only_the_block() {
        let r = two_by_two();
        let mut s = GridSelection::new(2, 2);
        assert_eq!(selected_size(&r, &s), 0);
        s.click((0, 1), false);
        assert_eq!(selected_size(&r, &s), 3);
    }
}
