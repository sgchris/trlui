//! The colour themes of the editor: light ones, each a file in
//! `assets/themes`. `trlui` is the editor as the rest of the app is coloured.

use std::sync::{Arc, OnceLock};

use gpui::Hsla;
use gpui_component::highlighter::HighlightTheme;
use serde::Deserialize;

/// The id of the app's own colours, shown for an unknown one too.
pub const OWN: &str = "trlui";

#[derive(Debug, Deserialize)]
pub struct Colours {
    pub selection: Hsla,
    pub caret: Hsla,
    /// Indent guides.
    pub guide: Hsla,
    pub highlight: Arc<HighlightTheme>,
}

pub struct Theme {
    /// Saved in `code.json`; never change it.
    pub id: &'static str,
    pub name: &'static str,
    file: Option<&'static str>,
}

macro_rules! theme {
    ($id:literal, $name:literal) => {
        Theme {
            id: $id,
            name: $name,
            file: Some(include_str!(concat!("../../assets/themes/", $id, ".json"))),
        }
    };
}

/// In the order of the picker.
pub const THEMES: [Theme; 6] = [
    Theme { id: OWN, name: "Trlui", file: None },
    theme!("github-light", "GitHub Light"),
    theme!("one-light", "One Light"),
    theme!("solarized-light", "Solarized Light"),
    theme!("catppuccin-latte", "Catppuccin Latte"),
    theme!("gruvbox-light", "Gruvbox Light"),
];

/// The theme saved as `id`.
pub fn theme(id: &str) -> &'static Theme {
    THEMES.iter().find(|t| t.id == id).unwrap_or(&THEMES[0])
}

fn parse(file: &str) -> Result<Colours, serde_json::Error> {
    serde_json::from_str(file)
}

/// The colours of `id`; `None` for the app's own.
pub fn colours(id: &str) -> Option<&'static Colours> {
    static PARSED: OnceLock<Vec<Option<Colours>>> = OnceLock::new();
    let parsed = PARSED.get_or_init(|| {
        THEMES.iter().map(|t| t.file.and_then(|f| parse(f).ok())).collect()
    });
    let at = THEMES.iter().position(|t| t.id == id)?;
    parsed[at].as_ref()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_theme_is_a_whole_light_one() {
        for theme in &THEMES[1..] {
            let colours = parse(theme.file.unwrap()).unwrap_or_else(|e| panic!("{}: {e}", theme.id));
            let style = &colours.highlight.style;
            assert_eq!(colours.highlight.name, theme.name);
            let background = style.editor_background.expect(theme.id);
            let text = style.editor_foreground.expect(theme.id);
            assert!(background.l > 0.85 && text.l < 0.5, "{}", theme.id);
            assert!(style.editor_line_number.is_some() && style.editor_active_line.is_some());
            for name in ["keyword", "string", "comment", "number", "function", "type", "property"] {
                let coloured = style.syntax.style(name);
                assert!(coloured.is_some_and(|c| c.color.is_some()), "{}: {name}", theme.id);
            }
        }
    }

    #[test]
    fn ids_are_unique_and_an_unknown_one_is_the_own() {
        let mut ids: Vec<_> = THEMES.iter().map(|t| t.id).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), THEMES.len());
        assert_eq!(theme("neon").id, OWN);
        assert!(colours("neon").is_none() && colours(OWN).is_none());
        assert!(colours("one-light").is_some());
    }
}
