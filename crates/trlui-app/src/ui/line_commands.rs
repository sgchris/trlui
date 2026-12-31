//! Line commands of `trlui_code::edit` on an editor, as every editor runs them.

use gpui::{App, Context, Entity, Window};
use gpui_component::input::EditorState;
use trlui_code::edit::{Edited, Sel};

pub fn selections(state: &EditorState) -> Vec<Sel> {
    state
        .selections()
        .into_iter()
        .map(|(range, reversed)| Sel { range, reversed })
        .collect()
}

pub fn select(state: &mut EditorState, sels: Vec<Sel>, cx: &mut Context<EditorState>) {
    let sels = sels.into_iter().map(|s| (s.range, s.reversed)).collect();
    state.set_selections(sels, cx);
}

/// Run a line command as one step that can be undone.
pub fn command(
    state: &Entity<EditorState>,
    window: &mut Window,
    cx: &mut App,
    run: impl FnOnce(&str, &[Sel]) -> Option<Edited>,
) {
    state.update(cx, |state, cx| {
        let text = state.text().to_string();
        let Some(edited) = run(&text, &selections(state)) else {
            return;
        };
        state.begin_undo_group();
        // From the end, so that earlier ranges stay where they are.
        for (range, new) in edited.edits.into_iter().rev() {
            state.set_selected_range(range, cx);
            state.replace(new, window, cx);
        }
        select(state, edited.sels, cx);
        state.end_undo_group();
    });
}
