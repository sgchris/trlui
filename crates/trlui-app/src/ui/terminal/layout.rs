//! Grid snapshot → background rects and text runs; pixel → grid mapping.

use alacritty_terminal::event::EventListener;
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line, Point, Side};
use alacritty_terminal::selection::SelectionRange;
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::{Term, TermMode, viewport_to_point};
use alacritty_terminal::vte::ansi::{Color, CursorShape, NamedColor};

use super::palette::cell_colors;

#[derive(Clone, Debug, PartialEq)]
pub struct CellSnap {
    pub ch: char,
    pub zerowidth: Vec<char>,
    pub fg: Color,
    pub bg: Color,
    pub flags: Flags,
}

impl CellSnap {
    pub fn blank() -> Self {
        Self {
            ch: ' ',
            zerowidth: Vec::new(),
            fg: Color::Named(NamedColor::Foreground),
            bg: Color::Named(NamedColor::Background),
            flags: Flags::empty(),
        }
    }
}

pub struct GridSnapshot {
    pub cols: usize,
    pub rows: Vec<Vec<CellSnap>>,
    pub selection: Option<SelectionRange>,
    /// Viewport `(row, col, shape)`; `None` when hidden or scrolled back.
    pub cursor: Option<(usize, usize, CursorShape)>,
    pub display_offset: usize,
    pub mode: TermMode,
}

/// Copies the visible rows. Call under the terminal lock and release it before painting.
pub fn snapshot<T: EventListener>(term: &Term<T>) -> GridSnapshot {
    let cols = term.columns();
    let n_rows = term.screen_lines();
    let content = term.renderable_content();
    let display_offset = content.display_offset;
    let mut rows = vec![vec![CellSnap::blank(); cols]; n_rows];
    for cell in content.display_iter {
        let row = cell.point.line.0 + display_offset as i32;
        let (Ok(row), col) = (usize::try_from(row), cell.point.column.0) else {
            continue;
        };
        if row >= n_rows || col >= cols {
            continue;
        }
        rows[row][col] = CellSnap {
            ch: cell.cell.c,
            zerowidth: cell.cell.zerowidth().map(<[char]>::to_vec).unwrap_or_default(),
            fg: cell.cell.fg,
            bg: cell.cell.bg,
            flags: cell.cell.flags,
        };
    }
    let cursor = (display_offset == 0
        && content.mode.contains(TermMode::SHOW_CURSOR)
        && content.cursor.shape != CursorShape::Hidden)
        .then(|| {
            let p = content.cursor.point;
            (p.line.0.max(0) as usize, p.column.0, content.cursor.shape)
        })
        .filter(|(r, c, _)| *r < n_rows && *c < cols);
    GridSnapshot {
        cols,
        rows,
        selection: content.selection,
        cursor,
        display_offset,
        mode: content.mode,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BgRect {
    pub row: usize,
    pub col: usize,
    pub len: usize,
    pub color: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextRunSpec {
    pub row: usize,
    pub col: usize,
    pub text: String,
    pub fg: u32,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
}

fn flush(run: &mut Option<TextRunSpec>, out: &mut Vec<TextRunSpec>) {
    if let Some(r) = run.take()
        && (r.underline || r.strike || r.text.chars().any(|c| c != ' '))
    {
        out.push(r);
    }
}

/// Builds per-row background rects and text runs.
///
/// A run breaks on any style change and right after a wide char, so every run
/// starts on its true grid column.
pub fn layout_rows(snap: &GridSnapshot) -> (Vec<BgRect>, Vec<TextRunSpec>) {
    let mut bgs: Vec<BgRect> = Vec::new();
    let mut runs: Vec<TextRunSpec> = Vec::new();
    for (row, cells) in snap.rows.iter().enumerate() {
        let mut run: Option<TextRunSpec> = None;
        let mut next_col = 0usize;
        let mut break_after_wide = false;
        let mut cur_bg: Option<BgRect> = None;
        for (col, cell) in cells.iter().enumerate() {
            let selected = snap.selection.is_some_and(|s| {
                s.contains(Point::new(
                    Line(row as i32 - snap.display_offset as i32),
                    Column(col),
                ))
            });
            let colors = cell_colors(&cell.fg, &cell.bg, cell.flags, selected);
            match (colors.bg, cur_bg.as_mut()) {
                (Some(c), Some(r)) if r.color == c && r.col + r.len == col => r.len += 1,
                (Some(c), _) => {
                    bgs.extend(cur_bg.take());
                    cur_bg = Some(BgRect { row, col, len: 1, color: c });
                }
                (None, _) => bgs.extend(cur_bg.take()),
            }
            if cell
                .flags
                .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
            {
                continue;
            }
            let bold = cell.flags.contains(Flags::BOLD);
            let italic = cell.flags.contains(Flags::ITALIC);
            let underline = cell.flags.intersects(Flags::ALL_UNDERLINES);
            let strike = cell.flags.contains(Flags::STRIKEOUT);
            let same_style = |r: &TextRunSpec| {
                r.fg == colors.fg
                    && r.bold == bold
                    && r.italic == italic
                    && r.underline == underline
                    && r.strike == strike
            };
            let continues = !break_after_wide
                && next_col == col
                && run.as_ref().is_some_and(same_style);
            if !continues {
                flush(&mut run, &mut runs);
                run = Some(TextRunSpec {
                    row,
                    col,
                    text: String::new(),
                    fg: colors.fg,
                    bold,
                    italic,
                    underline,
                    strike,
                });
            }
            if let Some(r) = run.as_mut() {
                r.text.push(cell.ch);
                r.text.extend(cell.zerowidth.iter());
            }
            let wide = cell.flags.contains(Flags::WIDE_CHAR);
            break_after_wide = wide;
            next_col = col + if wide { 2 } else { 1 };
        }
        bgs.extend(cur_bg.take());
        flush(&mut run, &mut runs);
    }
    (bgs, runs)
}

/// Grid point under a pixel offset (relative to the grid origin), clamped to the viewport.
pub fn pixel_to_point(
    x: f32,
    y: f32,
    cell_w: f32,
    line_h: f32,
    cols: usize,
    rows: usize,
    display_offset: usize,
) -> (Point, Side) {
    let fx = if cell_w > 0.0 && x.is_finite() { x / cell_w } else { 0.0 };
    let fy = if line_h > 0.0 && y.is_finite() { y / line_h } else { 0.0 };
    let col = (fx.floor().max(0.0) as usize).min(cols.saturating_sub(1));
    let row = (fy.floor().max(0.0) as usize).min(rows.saturating_sub(1));
    let side = if fx >= cols as f32 || fx.fract() >= 0.5 && fx >= 0.0 {
        Side::Right
    } else {
        Side::Left
    };
    (viewport_to_point(display_offset, Point::new(row, Column(col))), side)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::vte::ansi::Rgb;

    fn cell(ch: char) -> CellSnap {
        CellSnap { ch, ..CellSnap::blank() }
    }

    fn red_bg(ch: char) -> CellSnap {
        CellSnap {
            bg: Color::Spec(Rgb { r: 255, g: 0, b: 0 }),
            ..cell(ch)
        }
    }

    fn snap(cells: Vec<CellSnap>) -> GridSnapshot {
        GridSnapshot {
            cols: cells.len(),
            rows: vec![cells],
            selection: None,
            cursor: None,
            display_offset: 0,
            mode: TermMode::empty(),
        }
    }

    #[test]
    fn adjacent_backgrounds_merge() {
        let s = snap(vec![red_bg('a'), red_bg('b'), cell(' '), red_bg('c')]);
        let (bgs, _) = layout_rows(&s);
        assert_eq!(
            bgs,
            vec![
                BgRect { row: 0, col: 0, len: 2, color: 0xFF0000 },
                BgRect { row: 0, col: 3, len: 1, color: 0xFF0000 },
            ]
        );
    }

    #[test]
    fn wide_char_breaks_run_and_skips_spacer() {
        let wide = CellSnap { flags: Flags::WIDE_CHAR, ..cell('中') };
        let spacer = CellSnap { flags: Flags::WIDE_CHAR_SPACER, ..cell(' ') };
        let (_, runs) = layout_rows(&snap(vec![wide, spacer, cell('x')]));
        let got: Vec<(&str, usize)> = runs.iter().map(|r| (r.text.as_str(), r.col)).collect();
        assert_eq!(got, vec![("中", 0), ("x", 2)]);
    }

    #[test]
    fn style_change_breaks_run() {
        let bold = |c| CellSnap { flags: Flags::BOLD, ..cell(c) };
        let (_, runs) = layout_rows(&snap(vec![bold('a'), bold('b'), cell('c'), cell('d')]));
        let got: Vec<(&str, usize, bool)> =
            runs.iter().map(|r| (r.text.as_str(), r.col, r.bold)).collect();
        assert_eq!(got, vec![("ab", 0, true), ("cd", 2, false)]);
    }

    #[test]
    fn blank_runs_are_dropped_and_zerowidth_attached() {
        let (_, runs) = layout_rows(&snap(vec![cell(' '), cell(' ')]));
        assert!(runs.is_empty());
        let accent = CellSnap { zerowidth: vec!['\u{301}'], ..cell('e') };
        let (_, runs) = layout_rows(&snap(vec![accent]));
        assert_eq!(runs[0].text, "e\u{301}");
    }

    #[test]
    fn selection_paints_background() {
        let mut s = snap(vec![cell('a'), cell('b'), cell('c')]);
        s.selection = Some(SelectionRange::new(
            Point::new(Line(0), Column(1)),
            Point::new(Line(0), Column(2)),
            false,
        ));
        let (bgs, _) = layout_rows(&s);
        assert_eq!(
            bgs,
            vec![BgRect { row: 0, col: 1, len: 2, color: super::super::palette::SELECTION_BG }]
        );
    }

    #[test]
    fn pixel_to_point_maps_and_clamps() {
        let (p, side) = pixel_to_point(19.0, 40.0, 8.0, 17.0, 80, 24, 0);
        assert_eq!((p.line.0, p.column.0), (2, 2));
        assert_eq!(side, Side::Left);
        let (p, _) = pixel_to_point(-5.0, 9999.0, 8.0, 17.0, 80, 24, 3);
        assert_eq!((p.line.0, p.column.0), (23 - 3, 0));
        let (_, side) = pixel_to_point(4.0 * 8.0 + 5.0, 0.0, 8.0, 17.0, 80, 24, 0);
        assert_eq!(side, Side::Right);
    }

    #[test]
    fn snapshot_reads_term_cells() {
        use alacritty_terminal::term::test::mock_term;
        let term = mock_term("ab\ncd");
        let s = snapshot(&term);
        assert_eq!(s.rows.len(), term.screen_lines());
        assert_eq!(s.rows[0][0].ch, 'a');
        assert_eq!(s.rows[1][1].ch, 'd');
    }
}
