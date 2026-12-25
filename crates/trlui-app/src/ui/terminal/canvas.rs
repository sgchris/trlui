//! Cell metrics and the GPUI paint pass for the terminal grid.

use std::cell::Cell;
use std::rc::Rc;

use gpui::{
    App, Bounds, BorderStyle, Entity, Font, IntoElement, Pixels, SharedString, Styled as _,
    StrikethroughStyle, TextAlign, TextRun, UnderlineStyle, Window, canvas, fill, outline, point,
    px, size,
};

use super::layout::{GridSnapshot, TextRunSpec, layout_rows, snapshot};
use super::palette::{CURSOR, DEFAULT_BG};
use crate::state::TerminalEntity;
use crate::state::terminal_model::grid_size;
use crate::theme::{TERMINAL_FONT_SIZE, color};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::vte::ansi::CursorShape;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CellMetrics {
    pub cell_width: Pixels,
    pub line_height: Pixels,
    pub ascent: Pixels,
}

/// Cell size from the monospace font: `m` advance by ascent + descent.
pub fn measure(window: &Window, font: &Font) -> CellMetrics {
    let text = window.text_system();
    let size = px(TERMINAL_FONT_SIZE);
    let id = text.resolve_font(font);
    let cell_width = text
        .advance(id, size, 'm')
        .map(|s| s.width)
        .unwrap_or(px(TERMINAL_FONT_SIZE * 0.6));
    let ascent = text.ascent(id, size);
    let descent = px(f32::from(text.descent(id, size)).abs());
    CellMetrics {
        cell_width,
        line_height: (ascent + descent).ceil(),
        ascent,
    }
}

struct Prepared {
    snap: Option<GridSnapshot>,
    running: bool,
}

fn run_font(base: &Font, spec: &TextRunSpec) -> Font {
    let mut f = base.clone();
    if spec.bold {
        f = f.bold();
    }
    if spec.italic {
        f = f.italic();
    }
    f
}

struct PaintRun {
    text: String,
    font: Font,
    fg: u32,
    underline: bool,
    strike: bool,
    origin: gpui::Point<Pixels>,
}

fn shape_and_paint(run: PaintRun, line_height: Pixels, window: &mut Window, cx: &mut App) {
    let PaintRun { text, font, fg, underline, strike, origin } = run;
    let hsla = color(fg);
    let run = TextRun {
        len: text.len(),
        font,
        color: hsla,
        background_color: None,
        underline: underline.then(|| UnderlineStyle {
            thickness: px(1.0),
            color: Some(hsla),
            wavy: false,
        }),
        strikethrough: strike.then(|| StrikethroughStyle {
            thickness: px(1.0),
            color: Some(hsla),
        }),
    };
    let line = window.text_system().shape_line(
        SharedString::from(text),
        px(TERMINAL_FONT_SIZE),
        &[run],
        None,
    );
    let _ = line.paint(origin, line_height, TextAlign::Left, None, window, cx);
}

/// The grid canvas. Resizes the PTY to the available bounds on prepaint and
/// records those bounds in `grid_bounds` for mouse mapping.
pub fn terminal_canvas(
    entity: Entity<TerminalEntity>,
    metrics: CellMetrics,
    font: Font,
    focused: bool,
    grid_bounds: Rc<Cell<Bounds<Pixels>>>,
) -> impl IntoElement {
    canvas(
        move |bounds, _window, cx| {
            grid_bounds.set(bounds);
            let (cols, rows) = grid_size(
                f32::from(bounds.size.width),
                f32::from(bounds.size.height),
                f32::from(metrics.cell_width),
                f32::from(metrics.line_height),
            );
            entity.update(cx, |e, _| {
                e.resize(
                    cols,
                    rows,
                    f32::from(metrics.cell_width) as u16,
                    f32::from(metrics.line_height) as u16,
                );
            });
            let e = entity.read(cx);
            let running = e.status().is_running();
            // Copy the visible rows and release the lock before shaping or painting.
            let snap = e.term().map(|t| {
                let guard = t.lock();
                snapshot(&guard)
            });
            Prepared { snap, running }
        },
        move |bounds, prepared, window, cx| {
            window.paint_quad(fill(bounds, color(DEFAULT_BG)));
            let Some(snap) = prepared.snap else { return };
            let (cw, lh) = (metrics.cell_width, metrics.line_height);
            let cell_origin =
                |row: usize, col: usize| bounds.origin + point(cw * col as f32, lh * row as f32);
            let (bgs, runs) = layout_rows(&snap);
            for r in bgs {
                window.paint_quad(fill(
                    Bounds::new(cell_origin(r.row, r.col), size(cw * r.len as f32, lh)),
                    color(r.color),
                ));
            }
            for r in runs {
                let font = run_font(&font, &r);
                let run = PaintRun {
                    origin: cell_origin(r.row, r.col),
                    text: r.text,
                    font,
                    fg: r.fg,
                    underline: r.underline,
                    strike: r.strike,
                };
                shape_and_paint(run, lh, window, cx);
            }
            if let (true, Some((row, col, shape))) = (prepared.running, snap.cursor) {
                let wide = snap
                    .rows
                    .get(row)
                    .and_then(|r| r.get(col))
                    .is_some_and(|c| c.flags.contains(Flags::WIDE_CHAR));
                let cell = Bounds::new(
                    cell_origin(row, col),
                    size(if wide { cw * 2.0 } else { cw }, lh),
                );
                let shape = if focused { shape } else { CursorShape::HollowBlock };
                match shape {
                    CursorShape::Block => {
                        window.paint_quad(fill(cell, color(CURSOR)));
                        if let Some(c) = snap.rows.get(row).and_then(|r| r.get(col))
                            && c.ch != ' '
                        {
                            let mut t = c.ch.to_string();
                            t.extend(c.zerowidth.iter());
                            let run = PaintRun {
                                text: t,
                                font: font.clone(),
                                fg: DEFAULT_BG,
                                underline: false,
                                strike: false,
                                origin: cell.origin,
                            };
                            shape_and_paint(run, lh, window, cx);
                        }
                    }
                    CursorShape::Underline => window.paint_quad(fill(
                        Bounds::new(
                            cell.origin + point(px(0.0), lh - px(2.0)),
                            size(cell.size.width, px(2.0)),
                        ),
                        color(CURSOR),
                    )),
                    CursorShape::Beam => window.paint_quad(fill(
                        Bounds::new(cell.origin, size(px(2.0), lh)),
                        color(CURSOR),
                    )),
                    CursorShape::HollowBlock => {
                        window.paint_quad(outline(cell, color(CURSOR), BorderStyle::Solid))
                    }
                    CursorShape::Hidden => {}
                }
            }
        },
    )
    .size_full()
}
