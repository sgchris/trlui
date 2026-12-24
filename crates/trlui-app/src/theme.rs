//! Spec §7.1 light theme tokens and their application to `gpui-component`.

use gpui::{App, Hsla, px};
use gpui_component::{Theme, ThemeMode};

pub mod tokens {
    pub const SURFACE: u32 = 0xFFFFFF;
    pub const CHROME: u32 = 0xF7F7F8;
    pub const BORDER: u32 = 0xE4E4E7;
    pub const TEXT: u32 = 0x18181B;
    pub const TEXT_MUTED: u32 = 0x71717A;
    pub const SELECTION_BG: u32 = 0xEEF2FF;
    pub const ACCENT: u32 = 0x4F46E5;
    pub const USER_MESSAGE_BG: u32 = 0xF4F4F5;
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

pub const UI_FONT_SIZE: f32 = 13.0;
pub const MONO_FONT_SIZE: f32 = 12.0;
pub const MONO_FONT_STACK: [&str; 3] = ["SF Mono", "JetBrains Mono", "Menlo"];

pub fn color(hex: u32) -> Hsla {
    gpui::rgb(hex).into()
}

/// First stack entry installed on the system, else `Menlo`.
pub fn pick_mono_font(available: &[String]) -> &'static str {
    MONO_FONT_STACK
        .iter()
        .copied()
        .find(|name| available.iter().any(|a| a == name))
        .unwrap_or("Menlo")
}

/// Call after `gpui_component::init(cx)`.
pub fn apply(cx: &mut App) {
    Theme::change(ThemeMode::Light, None, cx);
    let mono = pick_mono_font(&cx.text_system().all_font_names());
    Theme::update(cx, |theme| {
        theme.background = color(tokens::SURFACE);
        theme.sidebar = color(tokens::CHROME);
        theme.border = color(tokens::BORDER);
        theme.foreground = color(tokens::TEXT);
        theme.muted_foreground = color(tokens::TEXT_MUTED);
        theme.list_active = color(tokens::SELECTION_BG);
        theme.primary = color(tokens::ACCENT);
        theme.danger = color(Status::Error.hex());
        theme.warning = color(Status::Waiting.hex());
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
        assert_eq!(tokens::CHROME, 0xF7F7F8);
        assert_eq!(tokens::BORDER, 0xE4E4E7);
        assert_eq!(tokens::TEXT, 0x18181B);
        assert_eq!(tokens::TEXT_MUTED, 0x71717A);
        assert_eq!(tokens::SELECTION_BG, 0xEEF2FF);
        assert_eq!(tokens::ACCENT, 0x4F46E5);
        assert_eq!(tokens::USER_MESSAGE_BG, 0xF4F4F5);
        assert_eq!(Status::Idle.hex(), 0xA1A1AA);
        assert_eq!(Status::Running.hex(), 0x4F46E5);
        assert_eq!(Status::Waiting.hex(), 0xD97706);
        assert_eq!(Status::Error.hex(), 0xDC2626);
    }

    #[test]
    fn mono_font_fallback_order() {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert_eq!(pick_mono_font(&s(&["Menlo", "SF Mono"])), "SF Mono");
        assert_eq!(pick_mono_font(&s(&["Menlo", "JetBrains Mono"])), "JetBrains Mono");
        assert_eq!(pick_mono_font(&s(&["Arial"])), "Menlo");
    }
}
