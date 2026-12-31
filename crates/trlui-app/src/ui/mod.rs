pub mod banner;
pub mod line_commands;
pub mod modals;
pub mod sessions_screen;
pub mod sidebar;
#[cfg(test)]
mod thread_search_tests;
pub mod workspace;

use gpui::{
    AppContext as _, Div, ElementId, Empty, InteractiveElement as _, IntoElement, ParentElement as _,
    SharedString, Stateful, StatefulInteractiveElement as _, Styled as _, StyledText, div, px,
};
use gpui_component::Icon;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::tooltip::Tooltip;
use gpui_kit_assets::IconName;

use crate::theme::{CUT_TIP_WIDTH, META_FONT_SIZE, color, tokens};

/// A tooltip holds no more than this many characters.
const CUT_TIP_CHARS: usize = 500;

/// One line of text, cut with an ellipsis where it doesn't fit. Resting on a cut
/// one shows all of it.
pub fn cut_text(id: impl Into<ElementId>, text: impl Into<SharedString>) -> Stateful<Div> {
    let text = text.into();
    cut_styled(id, text.clone(), StyledText::new(text))
}

/// [`cut_text`] for a line with highlights, or one that stands for a longer
/// `full`: the tooltip shows `full` whenever something else is drawn.
pub fn cut_styled(
    id: impl Into<ElementId>,
    full: impl Into<SharedString>,
    styled: StyledText,
) -> Stateful<Div> {
    let full: SharedString = full.into();
    // Holds what was drawn once it has been.
    let drawn = styled.layout().clone();
    div()
        .id(id)
        .min_w_0()
        .truncate()
        .child(styled)
        .tooltip(move |window, cx| {
            if drawn.text() == full.as_ref() {
                return cx.new(|_| Empty).into();
            }
            let shown: SharedString = match full.char_indices().nth(CUT_TIP_CHARS) {
                Some((end, _)) => format!("{}…", &full[..end]).into(),
                None => full.clone(),
            };
            Tooltip::element(move |_, _| {
                div()
                    .max_w(px(CUT_TIP_WIDTH))
                    .debug_selector(|| "cut-full".into())
                    .child(shown.clone())
                    .into_any_element()
            })
            .build(window, cx)
        })
}

/// The 28 px bar under the chat and terminal.
pub fn status_bar_shell() -> Div {
    div()
        .w_full()
        .h(px(28.0))
        .flex_none()
        .flex()
        .items_center()
        .gap(px(16.0))
        .px(px(12.0))
        .bg(color(tokens::CHROME))
        .border_t_1()
        .border_color(color(tokens::BORDER))
        .text_size(px(META_FONT_SIZE))
        .text_color(color(tokens::TEXT_MUTED))
}

/// An icon and its value in the status bar.
pub fn status_item(name: IconName, text: impl Into<SharedString>) -> Div {
    let text = text.into();
    status_row(name, cut_text(SharedString::from(format!("status-{text}")), text))
}

/// [`status_item`] around a value that sees to its own tooltip.
pub fn status_row(name: IconName, value: impl IntoElement) -> Div {
    div()
        .flex()
        .items_center()
        .gap_1()
        .min_w_0()
        .child(icon(name, tokens::TEXT_MUTED).size(px(14.0)))
        .child(value)
}

/// The one icon size used in rows, bars and buttons.
pub fn icon(name: IconName, hex: u32) -> Icon {
    Icon::new(name).size(px(16.0)).text_color(color(hex))
}

/// Borderless icon-only button with a 28 px click target.
pub fn icon_button(id: impl Into<gpui::ElementId>, name: IconName) -> Button {
    Button::new(id).ghost().icon(name).w(px(28.0)).h(px(28.0))
}
pub mod chat;
pub mod composer;
pub mod message;
pub mod pickers;
pub mod terminal;

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use gpui::{
        Context, IntoElement, Modifiers, Render, TestAppContext, VisualTestContext, Window,
        point,
    };

    use super::*;

    const NAME: &str = "a_very_long_file_name_that_no_narrow_row_can_hold.rs";

    /// The name in a row this wide, beginning or end first.
    struct Row(f32, bool);

    impl Render for Row {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let name = cut_text("name", NAME);
            let name = if self.1 { name.text_ellipsis_start() } else { name };
            div().w(px(self.0)).child(name)
        }
    }

    /// Whether resting on the row shows the whole name.
    fn tells(width: f32, from_start: bool, cx: &mut TestAppContext) -> bool {
        cx.update(gpui_component::init);
        let (_, cx): (_, &mut VisualTestContext) = cx.add_window_view(|_, _| Row(width, from_start));
        cx.run_until_parked();
        cx.simulate_mouse_move(point(px(5.0), px(5.0)), None, Modifiers::default());
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.debug_bounds("cut-full").is_some()
    }

    #[gpui::test]
    fn a_cut_name_is_told_in_full(cx: &mut TestAppContext) {
        assert!(tells(80.0, false, cx));
    }

    #[gpui::test]
    fn a_name_cut_at_its_start_too(cx: &mut TestAppContext) {
        assert!(tells(80.0, true, cx));
    }

    #[gpui::test]
    fn a_name_that_fits_has_no_tooltip(cx: &mut TestAppContext) {
        assert!(!tells(900.0, false, cx));
    }
}
