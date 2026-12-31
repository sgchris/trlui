//! Light-theme terminal colors as `0xRRGGBB`.

use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::vte::ansi::{Color, NamedColor};

pub const DEFAULT_FG: u32 = 0x18181B;
pub const DEFAULT_BG: u32 = 0xFFFFFF;
pub const CURSOR: u32 = 0x18181B;
pub const SELECTION_BG: u32 = 0xEEF2FF;

pub const ANSI: [u32; 16] = [
    0x18181B, 0xC62828, 0x2E7D32, 0x9A6700, 0x1D4ED8, 0xA21CAF, 0x0E7490, 0x6E7781, // normal
    0x52525B, 0xDC2626, 0x16A34A, 0xB45309, 0x2563EB, 0xC026D3, 0x0891B2, 0x8C959F, // bright
];

const CUBE_LEVELS: [u32; 6] = [0, 95, 135, 175, 215, 255];

/// xterm-256 palette: 0–15 ANSI, 16–231 color cube, 232–255 grayscale.
pub fn indexed_rgb(i: u8) -> u32 {
    match i {
        0..=15 => ANSI[i as usize],
        16..=231 => {
            let n = (i - 16) as usize;
            let (r, g, b) = (n / 36, (n / 6) % 6, n % 6);
            (CUBE_LEVELS[r] << 16) | (CUBE_LEVELS[g] << 8) | CUBE_LEVELS[b]
        }
        232..=255 => {
            let v = 8 + 10 * (i as u32 - 232);
            (v << 16) | (v << 8) | v
        }
    }
}

/// The colour a program asks about: `0..=255` is the palette, then the
/// foreground, the background and the cursor.
pub fn query_rgb(index: usize) -> Option<u32> {
    match index {
        256 => Some(DEFAULT_FG),
        257 => Some(DEFAULT_BG),
        258 => Some(CURSOR),
        _ => u8::try_from(index).ok().map(indexed_rgb),
    }
}

pub fn resolve(c: &Color) -> u32 {
    use NamedColor::*;
    match c {
        Color::Spec(rgb) => ((rgb.r as u32) << 16) | ((rgb.g as u32) << 8) | rgb.b as u32,
        Color::Indexed(i) => indexed_rgb(*i),
        Color::Named(n) => match n {
            Black | DimBlack => ANSI[0],
            Red | DimRed => ANSI[1],
            Green | DimGreen => ANSI[2],
            Yellow | DimYellow => ANSI[3],
            Blue | DimBlue => ANSI[4],
            Magenta | DimMagenta => ANSI[5],
            Cyan | DimCyan => ANSI[6],
            White | DimWhite => ANSI[7],
            BrightBlack => ANSI[8],
            BrightRed => ANSI[9],
            BrightGreen => ANSI[10],
            BrightYellow => ANSI[11],
            BrightBlue => ANSI[12],
            BrightMagenta => ANSI[13],
            BrightCyan => ANSI[14],
            BrightWhite => ANSI[15],
            Foreground | BrightForeground | DimForeground => DEFAULT_FG,
            Background => DEFAULT_BG,
            Cursor => CURSOR,
        },
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CellColors {
    pub fg: u32,
    /// `None` is the default background, which the canvas fills once.
    pub bg: Option<u32>,
}

fn blend_half(a: u32, b: u32) -> u32 {
    let ch = |shift: u32| (((a >> shift) & 0xFF) + ((b >> shift) & 0xFF)) / 2;
    (ch(16) << 16) | (ch(8) << 8) | ch(0)
}

/// Final colors for one cell after bold / dim / inverse / hidden / selection.
pub fn cell_colors(fg: &Color, bg: &Color, flags: Flags, selected: bool) -> CellColors {
    let mut fg_rgb = match fg {
        Color::Named(n)
            if flags.contains(Flags::BOLD) && (*n as usize) < 8 =>
        {
            ANSI[*n as usize + 8]
        }
        c => resolve(c),
    };
    if flags.contains(Flags::DIM) {
        fg_rgb = blend_half(fg_rgb, DEFAULT_BG);
    }
    let mut bg_rgb = resolve(bg);
    let mut bg_painted = !matches!(bg, Color::Named(NamedColor::Background));
    if flags.contains(Flags::INVERSE) {
        std::mem::swap(&mut fg_rgb, &mut bg_rgb);
        bg_painted = true;
    }
    if flags.contains(Flags::HIDDEN) {
        fg_rgb = bg_rgb;
    }
    let bg = if selected {
        Some(SELECTION_BG)
    } else {
        bg_painted.then_some(bg_rgb)
    };
    CellColors { fg: fg_rgb, bg }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::vte::ansi::Rgb;

    fn named(n: NamedColor) -> Color {
        Color::Named(n)
    }

    #[test]
    fn cube_and_gray_ramp() {
        assert_eq!(indexed_rgb(16), 0x000000);
        assert_eq!(indexed_rgb(196), 0xFF0000);
        assert_eq!(indexed_rgb(231), 0xFFFFFF);
        assert_eq!(indexed_rgb(232), 0x080808);
        assert_eq!(indexed_rgb(255), 0xEEEEEE);
        assert_eq!(indexed_rgb(3), ANSI[3]);
    }

    #[test]
    fn truecolor_passthrough() {
        assert_eq!(resolve(&Color::Spec(Rgb { r: 1, g: 2, b: 3 })), 0x010203);
    }

    #[test]
    fn default_bg_is_not_painted() {
        let c = cell_colors(
            &named(NamedColor::Foreground),
            &named(NamedColor::Background),
            Flags::empty(),
            false,
        );
        assert_eq!((c.fg, c.bg), (DEFAULT_FG, None));
    }

    #[test]
    fn inverse_swaps() {
        let c = cell_colors(
            &named(NamedColor::Foreground),
            &named(NamedColor::Background),
            Flags::INVERSE,
            false,
        );
        assert_eq!((c.fg, c.bg), (DEFAULT_BG, Some(DEFAULT_FG)));
    }

    #[test]
    fn bold_brightens_named() {
        let c = cell_colors(
            &named(NamedColor::Red),
            &named(NamedColor::Background),
            Flags::BOLD,
            false,
        );
        assert_eq!(c.fg, ANSI[9]);
    }

    #[test]
    fn selection_tints_bg() {
        let c = cell_colors(
            &named(NamedColor::Foreground),
            &named(NamedColor::Background),
            Flags::empty(),
            true,
        );
        assert_eq!(c.bg, Some(SELECTION_BG));
    }

    #[test]
    fn dim_blends_toward_background_and_hidden_hides() {
        let dim = cell_colors(
            &Color::Spec(Rgb { r: 0, g: 0, b: 0 }),
            &named(NamedColor::Background),
            Flags::DIM,
            false,
        );
        assert_eq!(dim.fg, 0x7F7F7F);
        let hidden = cell_colors(
            &named(NamedColor::Red),
            &named(NamedColor::Background),
            Flags::HIDDEN,
            false,
        );
        assert_eq!(hidden.fg, DEFAULT_BG);
    }
}
