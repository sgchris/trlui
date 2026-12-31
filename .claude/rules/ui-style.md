# UI style

The app is light, calm and compact: white work surface, cool grey chrome, one indigo accent, thin rules instead of boxes, and hierarchy from type and indentation. New UI must look like it was always there. Spec §7 is the source of truth; this is how to stay inside it.

## Before building
- Read the closest existing screen and reuse its pieces: `ui/mod.rs` (`icon`, `icon_button`, `status_bar_shell`, `status_item`), `ui/sidebar` (`row_shell`, `row_body`, `rail_cell`), and `gpui-component` for buttons, inputs, menus and dialogs.
- Extend a shared helper rather than styling a one-off copy.

## Color
- Only `theme::tokens` and `Status` colors in UI code. No hex literals outside `theme.rs`, the terminal palette and the Code editor's theme files (`crates/trlui-app/assets/themes/`).
- An editor theme colours the Code editor only, and is light. Chrome, the Database editor and the chat keep `theme::tokens`.
- `STRIPE` is only for every second row or record of database results.
- `ACCENT_SOFT` at `OCCURRENCE_ALPHA` marks the other places of a selected word in the Code editor.
- Accent marks the primary action, selection, focus and running state. It is not decoration.
- Status colors mean status. No gradients, no dark surfaces.

## Type
- Sizes come from constants in `theme.rs`. Nothing below `META_FONT_SIZE` (12 px).
- The Code editor's text is the one size the user picks, between `EDITOR_FONT_MIN` and `EDITOR_FONT_MAX`.
- UI font for chrome, monospace only for code, paths in tool output and the terminal.
- Weight ladder: project names bold and largest, branch names medium, everything under them regular. Secondary information is `TEXT_MUTED`.

## Shape and space
- 4 px grid. Rows about 32 px, click targets at least 28 px.
- Radius: 6 px controls and rows, larger only for cards and the composer.
- Separate regions with a 1 px line (`BORDER`, or `RAIL` inside the sidebar) and whitespace, not nested boxes or drop shadows.
- Content never touches an edge; give text panes (terminal, transcript, Code editor) real padding (`EDITOR_PAD_RIGHT` for the editor).

## Sidebar hierarchy
- Project → branch → session/terminal must be readable at a glance: each level is smaller or lighter and further in than its parent, and projects are divided by a rule.

## Tab rows
- A row of tabs inside a screen (query tabs) is 36 px high with a 1 px `BORDER` line below. Its tabs match the window tabs: 28 px high, 6 px radius, at most 180 px wide.
- `×` shows on the active tab and on hover, and its space is reserved so tabs keep their width. **+** stays reachable when the tabs scroll.

## Interaction
- Lucide icons at 16 px through `icon`. No emoji or text glyphs as icons.
- Text that may not fit is drawn with `ui::cut_text` (or `cut_styled`), so a cut one shows in full on hover. Not inside something with a tooltip of its own: that tooltip then says the name.
- Every clickable thing has a hover state; keyboard focus is visible; icon-only buttons have a tooltip.
- Dragging to reorder: a small label follows the pointer and a 2 px `ACCENT` line marks where the item will land; no line where nothing would change.
- Secondary row actions appear on hover, selection or focus.
- A dialog focuses its first input on open, `Enter` does what the primary button does, `Escape` cancels. Test this for every new dialog.

## Voice
- Short sentence-case labels that name the action ("Create Worktree", "Use existing branch"). Errors say what failed, in plain words.

## Check
- Look at a screenshot of the change next to an existing screen before calling it done.
- A new token, size or pattern goes into `theme.rs`, Spec §7 and this file in the same commit.
