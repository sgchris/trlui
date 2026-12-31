//! Showing the match the thread search was opened on: marked, and in the
//! middle of the transcript.

use std::cell::Cell;
use std::rc::Rc;

use gpui::{
    AnyElement, App, AppContext as _, Bounds, Context, Entity, HighlightStyle, IntoElement,
    ParentElement as _, Pixels, Styled as _, StyledText, Window, canvas, div, point, px,
};
use gpui_component::clipboard::Clipboard;
use gpui_component::text::{CaretAffinity, RangeHighlight, TextView, TextViewState};
use trlui_core::transcript::search::{At, Matcher};

use super::ChatView;
use crate::agent::session_model::Item;
use crate::ui::message;
use crate::theme::{CHAT_FONT_SIZE, CHAT_LINE_HEIGHT, color, tokens};

/// How many frames the match is waited for before the row is left where it is.
const FRAMES: u8 = 30;

pub(super) struct Found {
    serial: u64,
    at: At,
    matcher: Rc<Matcher>,
    /// Its row, once the transcript holds it.
    row: Option<usize>,
    /// The rendered markdown of a reply, which can carry marks, and how long
    /// the text in it is.
    reply: Option<(Entity<TextViewState>, usize)>,
    marked: Vec<String>,
    /// Frames left in which to scroll the match into the middle.
    centring: Rc<Cell<u8>>,
    /// Where the row was drawn last.
    row_top: Rc<Cell<Option<Pixels>>>,
    /// The middles of the match and of the transcript, as last drawn.
    seen: Rc<Cell<Option<(Pixels, Pixels)>>>,
}

/// The row of `items` that `at` stands for.
fn row_of(items: &[Item], at: &At) -> Option<usize> {
    match at {
        At::Title => None,
        At::User(n) => items
            .iter()
            .enumerate()
            .filter(|(_, item)| matches!(item, Item::User { .. }))
            .nth(*n)
            .map(|(row, _)| row),
        At::Assistant(id) => items.iter().position(
            |item| matches!(item, Item::Assistant { message_id, .. } if message_id == id),
        ),
    }
}

/// `content` with what scrolls it into the middle drawn over it. `middle` says
/// how far below the row's top the match is.
fn centred(
    content: impl IntoElement,
    found: &Found,
    middle: impl Fn(Pixels, &App) -> Option<Pixels> + 'static,
) -> AnyElement {
    let (centring, row_top, seen) = (
        found.centring.clone(),
        found.row_top.clone(),
        found.seen.clone(),
    );
    let waiting = centring.clone();
    let anchor = canvas(
        move |bounds, window: &mut Window, cx: &mut App| {
            let Some(below) = middle(bounds.top(), cx) else {
                return;
            };
            // Rows are drawn inside the transcript's mask.
            let view = window.content_mask().bounds;
            let at = bounds.top() + below;
            seen.set(Some((at, view.center().y)));
            if centring.replace(0) > 0 {
                // As tall as the view, so that either edge puts it in the middle.
                let around = point(view.left(), at - view.size.height / 2.0);
                window.request_autoscroll(Bounds::new(around, view.size));
            }
        },
        move |bounds, _, window, _| {
            row_top.set(Some(bounds.top()));
            // The match is measured from a drawn row, so another frame is due.
            if let Some(left) = waiting.get().checked_sub(1) {
                waiting.set(left);
                window.request_animation_frame();
            }
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full();
    div().relative().w_full().child(content).child(anchor).into_any_element()
}

impl ChatView {
    /// Take up, or drop, the match the search asks for.
    pub(super) fn follow_highlight(&mut self, cx: &mut Context<Self>) {
        let asked = self
            .app_state
            .read(cx)
            .highlight()
            .filter(|h| h.session == self.session_id)
            .cloned();
        if asked.as_ref().map(|h| h.serial) == self.found.as_ref().map(|f| f.serial) {
            return;
        }
        if let Some(row) = self.found.take().and_then(|f| f.row) {
            self.remeasure_row(row, cx);
        }
        let Some(asked) = asked else {
            return;
        };
        let Ok(matcher) = Matcher::new(&asked.query) else {
            return;
        };
        self.found = Some(Found {
            serial: asked.serial,
            at: asked.at,
            matcher: Rc::new(matcher),
            row: None,
            reply: None,
            marked: Vec::new(),
            centring: Rc::new(Cell::new(FRAMES)),
            row_top: Rc::default(),
            seen: Rc::default(),
        });
        self.locate_found(cx);
    }

    /// Scroll to the match's row, once the transcript is read.
    pub(super) fn locate_found(&mut self, cx: &mut Context<Self>) {
        let session = self.session.read(cx);
        let Some(found) = self.found.as_mut() else {
            return;
        };
        if !session.is_loaded() {
            return;
        }
        let Some(row) = row_of(&session.model().items, &found.at) else {
            return;
        };
        found.row = Some(row);
        found.centring.set(FRAMES);
        self.scroller.update(cx, |s, cx| {
            s.remeasure_items(row..row + 1, cx);
            s.scroll_to_item(row, cx);
        });
    }

    /// Row `ix` with its matches marked, when it is the one the search opened.
    pub(super) fn render_found(
        &mut self,
        ix: usize,
        item: &Item,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let found = self.found.as_mut().filter(|f| f.row == Some(ix))?;
        match item {
            Item::User { text } => {
                let ranges = found.matcher.find(text).map(|f| f.ranges).unwrap_or_default();
                found.marked = ranges.iter().map(|r| text[r.clone()].to_string()).collect();
                let first = ranges.first().map_or(0, |r| r.start);
                let mark = HighlightStyle {
                    background_color: Some(color(tokens::WARNING_BG)),
                    ..Default::default()
                };
                let styled = StyledText::new(text.clone())
                    .with_highlights(ranges.into_iter().map(|r| (r, mark)));
                let layout = styled.layout().clone();
                Some(centred(message::user_frame().child(styled), found, move |top, _| {
                    let at = layout.position_for_index(first)?;
                    Some(at.y - top + px(CHAT_LINE_HEIGHT / 2.0))
                }))
            }
            Item::Assistant { text, .. } => {
                let (state, length) = found.reply.get_or_insert_with(|| {
                    let state = cx.new(|cx| TextViewState::markdown(text, cx).hit_testable(true));
                    (state, text.len())
                });
                // A reply still being written only grows.
                if *length != text.len() {
                    *length = text.len();
                    state.update(cx, |state, cx| state.set_text(text, cx));
                    found.marked.clear();
                }
                let state = state.clone();
                if found.marked.is_empty() && !state.read(cx).is_parsing() {
                    let rendered = state.read(cx).rendered_text();
                    let shown = rendered.as_str();
                    let ranges = found.matcher.find(shown).map(|f| f.ranges).unwrap_or_default();
                    found.marked = ranges.iter().map(|r| shown[r.clone()].to_string()).collect();
                    let marks = ranges
                        .into_iter()
                        .map(|r| RangeHighlight::new(r, color(tokens::WARNING_BG)));
                    state.update(cx, |state, cx| {
                        if let Err(e) = state.set_range_highlights(marks, cx) {
                            tracing::debug!(%e, "match not marked");
                        }
                    });
                }
                // Where the match is in the markdown, which places are measured in.
                let first = found.matcher.find(text).and_then(|f| f.ranges.first().map(|r| r.start));
                let row_top = found.row_top.clone();
                let measured = state.clone();
                let view = TextView::new(&state)
                    .selectable(true)
                    .code_block_actions(|block, _, _| Clipboard::new("copy-code").value(block.code()));
                let block = div()
                    .w_full()
                    .text_size(px(CHAT_FONT_SIZE))
                    .line_height(px(CHAT_LINE_HEIGHT))
                    .child(view);
                Some(centred(block, found, move |_, cx| {
                    let caret = measured
                        .read(cx)
                        .bounds_for_source_offset(first?, CaretAffinity::Downstream)?;
                    Some(caret.center().y - row_top.get()?)
                }))
            }
            _ => None,
        }
    }

    /// The marked pieces, and how far the first is from the transcript's middle.
    #[cfg(test)]
    pub fn found(&self, _: &App) -> Option<(Vec<String>, f32)> {
        let found = self.found.as_ref()?;
        let (at, middle) = found.seen.get()?;
        Some((found.marked.clone(), f32::from(at - middle)))
    }
}
