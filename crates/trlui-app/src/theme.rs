//! Spec §7.1 light theme tokens and their application to `gpui-component`.

use gpui::{App, Hsla, px};
use gpui_component::{Theme, ThemeMode};

pub mod tokens {
    pub const SURFACE: u32 = 0xFFFFFF;
    pub const CHROME: u32 = 0xF5F5F9;
    pub const BORDER: u32 = 0xE3E3EC;
    pub const TEXT: u32 = 0x1B1A24;
    pub const TEXT_MUTED: u32 = 0x6A6878;
    pub const SELECTION_BG: u32 = 0xECEBFD;
    pub const HOVER: u32 = 0xEBEBF2;
    pub const ACCENT: u32 = 0x4F46E5;
    pub const ACCENT_HOVER: u32 = 0x4338CA;
    pub const ACCENT_ACTIVE: u32 = 0x3730A3;
    /// Border of a focused input, a tint of the accent.
    pub const ACCENT_SOFT: u32 = 0xB6B2F4;
    pub const USER_MESSAGE_BG: u32 = 0xF5F5F9;
    /// Every second row of the results table and record of the JSON view.
    pub const STRIPE: u32 = 0xF8F8FB;
    /// The sidebar's branch rail.
    pub const RAIL: u32 = 0xD3D3E0;
    pub const WARNING_BG: u32 = 0xFEF3C7;
    pub const WARNING_TEXT: u32 = 0xB45309;
    pub const SUCCESS: u32 = 0x16A34A;
    pub const DANGER_BG: u32 = 0xFEF2F2;
    pub const DANGER_BORDER: u32 = 0xFECACA;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Idle,
    Running,
    Waiting,
    Error,
}

impl Status {
    pub const fn hex(self) -> u32 {
        match self {
            Status::Idle => 0xA1A1AA,
            Status::Running => 0x4F46E5,
            Status::Waiting => 0xD97706,
            Status::Error => 0xDC2626,
        }
    }
}

pub const UI_FONT_SIZE: f32 = 14.0;
/// Project names, the top level of the sidebar tree.
pub const PROJECT_FONT_SIZE: f32 = 17.0;
/// Paths, hints, status bar. Nothing is smaller.
pub const META_FONT_SIZE: f32 = 12.0;
pub const CHAT_FONT_SIZE: f32 = 15.0;
pub const CHAT_LINE_HEIGHT: f32 = 24.0;
/// The row of query tabs in the Database screen.
pub const QUERY_TAB_BAR_HEIGHT: f32 = 36.0;
pub const QUERY_TAB_MAX_WIDTH: f32 = 180.0;
/// Code in chat, tool cards and dialogs.
pub const MONO_FONT_SIZE: f32 = 13.0;
pub const TERMINAL_FONT_SIZE: f32 = 15.0;
/// The text size the user may pick in the Code editor; it starts at `MONO_FONT_SIZE`.
/// How wide the tooltip with the whole of a cut-off text gets before it wraps.
pub const CUT_TIP_WIDTH: f32 = 480.0;

pub const EDITOR_FONT_MIN: f32 = META_FONT_SIZE;
pub const EDITOR_FONT_MAX: f32 = 24.0;
/// Between the Code editor, its scrollbar included, and the right edge.
pub const EDITOR_PAD_RIGHT: f32 = 12.0;
/// How strong `ACCENT_SOFT` is behind the other places of a selected word.
pub const OCCURRENCE_ALPHA: f32 = 0.35;
pub const MONO_FONT_STACK: [&str; 5] =
    ["SF Mono", "JetBrains Mono", "Menlo", "Cascadia Mono", "Consolas"];
const UI_FONT_STACK: [&str; 3] = ["Segoe UI Variable Text", "Segoe UI Variable", "Segoe UI"];

pub fn color(hex: u32) -> Hsla {
    gpui::rgb(hex).into()
}

fn first_installed(stack: &[&'static str], available: &[String]) -> Option<&'static str> {
    stack.iter().copied().find(|name| available.iter().any(|a| a == name))
}

/// First stack entry installed on the system, else the platform's stock monospace font.
pub fn pick_mono_font(available: &[String]) -> &'static str {
    first_installed(&MONO_FONT_STACK, available)
        .unwrap_or(if cfg!(windows) { "Consolas" } else { "Menlo" })
}

/// Segoe UI on Windows, else the system UI font.
pub fn pick_ui_font(available: &[String]) -> &'static str {
    first_installed(&UI_FONT_STACK, available).unwrap_or(".SystemUIFont")
}

/// Call after `gpui_component::init(cx)`.
pub fn apply(cx: &mut App) {
    Theme::change(ThemeMode::Light, None, cx);
    let available = cx.text_system().all_font_names();
    let mono = pick_mono_font(&available);
    let ui = pick_ui_font(&available);
    Theme::update(cx, |theme| {
        theme.background = color(tokens::SURFACE);
        theme.sidebar = color(tokens::CHROME);
        theme.title_bar = color(tokens::CHROME);
        theme.title_bar_border = color(tokens::BORDER);
        theme.border = color(tokens::BORDER);
        theme.input = color(tokens::BORDER);
        theme.foreground = color(tokens::TEXT);
        theme.muted = color(tokens::CHROME);
        theme.muted_foreground = color(tokens::TEXT_MUTED);
        theme.list_active = color(tokens::SELECTION_BG);
        theme.list_hover = color(tokens::HOVER);
        theme.accent = color(tokens::HOVER);
        theme.table_even = color(tokens::STRIPE);
        theme.table_head = color(tokens::CHROME);
        theme.table_hover = color(tokens::HOVER);
        theme.table_row_border = gpui::transparent_black();
        theme.accent_foreground = color(tokens::TEXT);
        theme.secondary = color(tokens::CHROME);
        theme.secondary_hover = color(tokens::HOVER);
        theme.secondary_active = color(tokens::BORDER);
        theme.secondary_foreground = color(tokens::TEXT);
        theme.primary = color(tokens::ACCENT);
        theme.primary_hover = color(tokens::ACCENT_HOVER);
        theme.primary_active = color(tokens::ACCENT_ACTIVE);
        theme.primary_foreground = color(tokens::SURFACE);
        theme.button_primary = color(tokens::ACCENT);
        theme.button_primary_hover = color(tokens::ACCENT_HOVER);
        theme.button_primary_active = color(tokens::ACCENT_ACTIVE);
        theme.button_primary_foreground = color(tokens::SURFACE);
        theme.ring = color(tokens::ACCENT_SOFT);
        theme.caret = color(tokens::ACCENT);
        theme.link = color(tokens::ACCENT);
        theme.danger = color(Status::Error.hex());
        theme.warning = color(Status::Waiting.hex());
        theme.radius = px(6.0);
        theme.radius_lg = px(12.0);
        theme.font_family = ui.into();
        theme.font_size = px(UI_FONT_SIZE);
        theme.mono_font_size = px(MONO_FONT_SIZE);
        theme.mono_font_family = mono.into();
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_match_spec() {
        assert_eq!(tokens::SURFACE, 0xFFFFFF);
        assert_eq!(tokens::CHROME, 0xF5F5F9);
        assert_eq!(tokens::BORDER, 0xE3E3EC);
        assert_eq!(tokens::TEXT, 0x1B1A24);
        assert_eq!(tokens::TEXT_MUTED, 0x6A6878);
        assert_eq!(tokens::SELECTION_BG, 0xECEBFD);
        assert_eq!(tokens::ACCENT, 0x4F46E5);
        assert_eq!(tokens::USER_MESSAGE_BG, 0xF5F5F9);
        assert_eq!(tokens::STRIPE, 0xF8F8FB);
        assert_eq!(Status::Idle.hex(), 0xA1A1AA);
        assert_eq!(Status::Running.hex(), 0x4F46E5);
        assert_eq!(Status::Waiting.hex(), 0xD97706);
        assert_eq!(Status::Error.hex(), 0xDC2626);
    }

    #[gpui::test]
    fn tables_stripe_with_the_token(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            gpui_component::init(cx);
            apply(cx);
            let theme = gpui_component::Theme::global(cx);
            assert_eq!(theme.tokens.table_even.background, color(tokens::STRIPE).into());
            assert_eq!(theme.table_row_border.a, 0.0, "no lines between rows");
        });
    }

    fn names(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn mono_font_fallback_order() {
        assert_eq!(pick_mono_font(&names(&["Menlo", "SF Mono"])), "SF Mono");
        assert_eq!(pick_mono_font(&names(&["Menlo", "JetBrains Mono"])), "JetBrains Mono");
        assert_eq!(pick_mono_font(&names(&["Consolas", "Cascadia Mono"])), "Cascadia Mono");
        assert_eq!(pick_mono_font(&names(&["Arial", "Consolas"])), "Consolas");
    }

    #[test]
    fn ui_font_prefers_segoe_variable_then_system() {
        assert_eq!(pick_ui_font(&names(&["Segoe UI", "Segoe UI Variable Text"])), "Segoe UI Variable Text");
        assert_eq!(pick_ui_font(&names(&["Arial"])), ".SystemUIFont");
    }
}
