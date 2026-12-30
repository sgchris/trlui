//! The marks drawn over the text of an open file.

use std::ops::Range;

use gpui::{App, Entity};
use gpui_component::input::{
    EditorState, RangeDecoration, RangeDecorationCollection, RangeDecorationStyle,
};
use trlui_code::edit::similar_words;

use crate::theme::{OCCURRENCE_ALPHA, color, tokens};

/// Handles to the collections; copies address the same marks.
#[derive(Clone)]
pub struct Marks {
    /// The other places of the selected word.
    similar: RangeDecorationCollection,
    /// The search result that was opened.
    found: RangeDecorationCollection,
}

impl Marks {
    pub fn new(editor: &Entity<EditorState>, cx: &mut App) -> Self {
        editor.update(cx, |editor, cx| Self {
            similar: editor.create_range_decorations_collection(Vec::new(), cx),
            found: editor.create_range_decorations_collection(Vec::new(), cx),
        })
    }

    pub fn show_found(&self, range: Range<usize>, cx: &mut App) {
        // The frame stays in sight around the selection.
        let fill = filled(vec![range.clone()], color(tokens::WARNING_BG));
        let frame = RangeDecoration::new(range)
            .with_style(RangeDecorationStyle::Frame)
            .with_color(color(tokens::WARNING_TEXT));
        self.found.set(fill.into_iter().chain([frame]).collect(), cx);
    }

    pub fn clear_found(&self, cx: &mut App) {
        self.found.clear(cx);
    }

    /// Where the marked search result is now.
    pub fn found(&self, cx: &App) -> Option<Range<usize>> {
        self.found.get_ranges(cx).into_iter().next()
    }

    /// Mark the other places of the selected word, if a whole word is what is
    /// selected. A `large` file is left unmarked.
    pub fn follow_selection(&self, editor: &Entity<EditorState>, large: bool, cx: &mut App) {
        let state = editor.read(cx);
        let selected = state.selected_range();
        let places = if large || selected.is_empty() {
            Vec::new()
        } else {
            similar_words(&state.text().to_string(), selected)
        };
        let fill = color(tokens::ACCENT_SOFT).opacity(OCCURRENCE_ALPHA);
        self.similar.set(filled(places, fill), cx);
    }

    #[cfg(test)]
    pub fn similar_ranges(&self, cx: &App) -> Vec<Range<usize>> {
        self.similar.get_ranges(cx)
    }
}

fn filled(ranges: Vec<Range<usize>>, fill: gpui::Hsla) -> Vec<RangeDecoration> {
    ranges
        .into_iter()
        .map(|range| {
            RangeDecoration::new(range)
                .with_style(RangeDecorationStyle::Fill)
                .with_color(fill)
        })
        .collect()
}
