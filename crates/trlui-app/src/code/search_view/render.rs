//! How the search looks.

use std::ops::Range;

use gpui::{
    AnyElement, Context, FontWeight, HighlightStyle, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, StrikethroughStyle,
    Styled as _, StyledText, Window, div, prelude::FluentBuilder as _, px, uniform_list,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::Input;
use gpui_component::{Disableable as _, Selectable as _, Sizable as _, h_flex, v_flex};
use gpui_kit_assets::IconName;
use trlui_code::search::{self, LineMatch};

use super::super::tree_view::file_icon;
use super::{
    CONTEXT, OpenResult, ROW_HEIGHT, Row, SearchView, SearchViewEvent, SelectDown, SelectUp, TYPED,
    count, name_of, sidebar_switch,
};
use crate::theme::{META_FONT_SIZE, Status, color, tokens};
use crate::ui::{cut_styled, cut_text, icon, icon_button};

/// How much of a line is kept before its first match, so that the match shows.
const BEFORE_MATCH: usize = 16;

/// A line as a row shows it: its matches marked and, when replacing, struck
/// through with the new text after them.
fn preview(
    line: &LineMatch,
    edits: &[(Range<usize>, String)],
) -> (String, Vec<(Range<usize>, HighlightStyle)>) {
    let marked = HighlightStyle {
        background_color: Some(color(tokens::WARNING_BG)),
        ..Default::default()
    };
    let struck = HighlightStyle {
        color: Some(color(tokens::TEXT_MUTED)),
        strikethrough: Some(StrikethroughStyle {
            thickness: px(1.0),
            color: None,
        }),
        ..marked
    };
    let text = &line.text;
    let mut start = text.len() - text.trim_start().len();
    let first = line.ranges.first().map_or(0, |r| r.start);
    let mut shown = String::new();
    if let Some((at, _)) = text[..first].char_indices().rev().nth(BEFORE_MATCH - 1)
        && at > start
    {
        start = at;
        shown.push('…');
    }
    let start = start.min(first);
    let mut highlights = Vec::new();
    let mut copied = start;
    for range in &line.ranges {
        if range.start >= text.len() {
            break;
        }
        let range = range.start..range.end.min(text.len());
        shown.push_str(&text[copied..range.start]);
        let new = edits.iter().find(|(r, _)| r.start == range.start);
        let at = shown.len();
        shown.push_str(&text[range.clone()]);
        highlights.push((at..shown.len(), if new.is_some() { struck } else { marked }));
        if let Some((_, new)) = new
            && !new.is_empty()
        {
            let at = shown.len();
            shown.push_str(new);
            highlights.push((at..shown.len(), marked));
        }
        copied = range.end;
    }
    shown.push_str(&text[copied..]);
    (shown, highlights)
}

impl SearchView {
    fn render_row(
        &self,
        index: usize,
        row: Row,
        focused: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let group: SharedString = format!("code-search-{index}").into();
        let selected = self.selected == Some(index);
        let shell = h_flex()
            .id(("code-search-row", index))
            .debug_selector(move || format!("code-search-row-{index}"))
            .group(group.clone())
            .w_full()
            .h(px(ROW_HEIGHT))
            .flex_none()
            .items_center()
            .gap_1()
            .px(px(4.0))
            .rounded(px(6.0))
            .cursor_pointer()
            .border_1()
            .border_color(if selected && focused {
                color(tokens::ACCENT)
            } else {
                gpui::transparent_black()
            })
            .when(selected, |r| r.bg(color(tokens::SELECTION_BG)))
            .when(!selected, |r| r.hover(|s| s.bg(color(tokens::HOVER))))
            .on_click(cx.listener(move |this, _, window, cx| {
                window.focus(&this.focus, cx);
                this.activate(index, false, window, cx);
            }));
        // Shown while the row is pointed at or selected.
        let shown = |button: Button| {
            div()
                .flex_none()
                .when(!selected, |b| {
                    b.opacity(0.0)
                        .group_hover(group.clone(), |b| b.opacity(1.0))
                })
                // Not reached by `Tab` while it can't be seen.
                .child(button.tab_stop(selected))
        };
        let button = |id: &'static str, name: IconName, tip: &'static str| {
            Button::new((id, index))
                .ghost()
                .xsmall()
                .icon(name)
                .tooltip(tip)
                .debug_selector(move || format!("{id}-{index}"))
        };
        let shell = match row {
            Row::File(i) => {
                let file = &self.results[i];
                let path = &file.matches.path;
                let folder = self
                    .root
                    .as_ref()
                    .and_then(|root| path.parent()?.strip_prefix(root).ok())
                    .map(|folder| folder.to_string_lossy().replace('\\', "/"))
                    .unwrap_or_default();
                let chevron = if file.folded {
                    IconName::ChevronRight
                } else {
                    IconName::ChevronDown
                };
                shell
                    .child(icon(chevron, tokens::TEXT_MUTED).size(px(14.0)))
                    .child(icon(file_icon(path), tokens::TEXT_MUTED))
                    .child(
                        cut_text(("code-search-name", index), name_of(path))
                            .flex_none()
                            .max_w(px(160.0)),
                    )
                    .child(
                        cut_text(("code-search-folder", index), folder)
                            .flex_1()
                            .text_ellipsis_start()
                            .text_size(px(META_FONT_SIZE))
                            .text_color(color(tokens::TEXT_MUTED)),
                    )
            }
            Row::Line(i, j) => {
                let line = &self.results[i].matches.lines[j];
                let edits = match &self.searched {
                    Some((_, matcher)) if self.show_replace => {
                        let with = self.replacement.read(cx).value();
                        search::replace_edits(&line.text, matcher, &with)
                    }
                    _ => Vec::new(),
                };
                let (text, highlights) = preview(line, &edits);
                // Replacing shows the new text too, which the line doesn't have.
                let full = if edits.is_empty() {
                    line.text.trim_start().to_string()
                } else {
                    text.clone()
                };
                let styled = StyledText::new(text).with_highlights(highlights);
                shell
                    .pl(px(24.0))
                    .child(cut_styled(("code-search-line", index), full, styled).flex_1())
            }
        };
        let replace = (self.show_replace && self.can_replace(cx)).then(|| {
            let replace = button("code-search-replace-row", IconName::Replace, "Replace");
            shown(replace.on_click(cx.listener(move |this, _, window, cx| {
                // Or the row would be opened too.
                cx.stop_propagation();
                if let Some(&row) = this.rows.get(index) {
                    let files = this.scope(row);
                    let with = this.replacement.read(cx).value().to_string();
                    this.replace(files, with, window, cx);
                }
            })))
        });
        let leave = button("code-search-leave", IconName::X, "Leave out");
        let leave = shown(leave.on_click(cx.listener(move |this, _, _, cx| {
            cx.stop_propagation();
            this.leave_out(index, cx);
        })));
        let count = match row {
            Row::File(i) => Some(count(&self.results[i].matches.lines)),
            Row::Line(..) => None,
        };
        shell
            .children(replace)
            .child(leave)
            .children(count.map(|count| {
                div()
                    .flex_none()
                    .px(px(4.0))
                    .text_size(px(META_FONT_SIZE))
                    .text_color(color(tokens::TEXT_MUTED))
                    .child(count.to_string())
            }))
            .into_any_element()
    }

    fn render_rows(
        &mut self,
        range: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let focused = self.focus.is_focused(window);
        range
            .filter_map(|index| {
                let row = *self.rows.get(index)?;
                Some(self.render_row(index, row, focused, cx))
            })
            .collect()
    }

    fn toggle(
        &self,
        id: &'static str,
        name: IconName,
        tip: &'static str,
        on: bool,
        flip: fn(&mut Self),
        cx: &mut Context<Self>,
    ) -> Button {
        Button::new(id)
            .ghost()
            .xsmall()
            .icon(name)
            .tooltip(tip)
            .selected(on)
            .debug_selector(move || id.into())
            .on_click(cx.listener(move |this, _, _, cx| {
                flip(this);
                this.debounce = None;
                if this.searched.is_some() || this.options(cx).text.chars().count() >= TYPED {
                    this.search_now(cx);
                }
                cx.notify();
            }))
    }

    fn inputs(&self, cx: &mut Context<Self>) -> AnyElement {
        let toggles = h_flex()
            .child(self.toggle(
                "code-search-case",
                IconName::CaseSensitive,
                "Match case",
                self.case,
                |this| this.case = !this.case,
                cx,
            ))
            .child(self.toggle(
                "code-search-word",
                IconName::WholeWord,
                "Match whole word",
                self.word,
                |this| this.word = !this.word,
                cx,
            ))
            .child(self.toggle(
                "code-search-regex",
                IconName::Regex,
                "Use regular expression",
                self.regex,
                |this| this.regex = !this.regex,
                cx,
            ));
        let fold = if self.show_replace {
            IconName::ChevronDown
        } else {
            IconName::ChevronRight
        };
        let row = |lead: AnyElement, field: AnyElement| {
            h_flex()
                .w_full()
                .gap(px(4.0))
                .items_center()
                .child(div().w(px(28.0)).flex_none().child(lead))
                .child(div().flex_1().min_w_0().child(field))
        };
        let empty = || div().into_any_element();
        let lead = icon_button("code-search-show-replace", fold)
            .tooltip("Replace")
            .debug_selector(|| "code-search-show-replace".into())
            .on_click(cx.listener(|this, _, _, cx| {
                this.show_replace = !this.show_replace;
                cx.notify();
            }))
            .into_any_element();
        let query = Input::new(&self.query)
            .small()
            .suffix(toggles)
            .into_any_element();
        let mut inputs = v_flex()
            .flex_none()
            .px(px(8.0))
            .gap(px(4.0))
            .child(row(lead, query));
        if self.show_replace {
            let tip = if self.cut {
                "Narrow the search first"
            } else {
                "Replace all"
            };
            let disabled = self.cut || self.searching || !self.can_replace(cx);
            let all = icon_button("code-search-replace-all", IconName::ReplaceAll)
                .tooltip(tip)
                .disabled(disabled)
                .debug_selector(|| "code-search-replace-all".into())
                .on_click(cx.listener(|this, _, window, cx| this.ask_replace_all(window, cx)));
            let field = h_flex()
                .gap(px(4.0))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .debug_selector(|| "code-search-replace".into())
                        .child(Input::new(&self.replacement).small()),
                )
                .child(all)
                .into_any_element();
            inputs = inputs.child(row(empty(), field));
        }
        if self.show_filters {
            for filter in [&self.include, &self.exclude] {
                inputs = inputs.child(row(empty(), Input::new(filter).small().into_any_element()));
            }
        }
        inputs.into_any_element()
    }

    fn banner(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let banner = self.banner.as_ref()?;
        let undo = banner.undo.is_some().then(|| {
            Button::new("code-search-undo")
                .ghost()
                .xsmall()
                .label("Undo")
                .debug_selector(|| "code-search-undo".into())
                .on_click(cx.listener(|this, _, window, cx| this.undo(window, cx)))
        });
        let notes = banner.notes.iter().map(|note| {
            div()
                .debug_selector(|| "code-search-skipped".into())
                .text_color(color(tokens::WARNING_TEXT))
                .child(note.clone())
        });
        Some(
            v_flex()
                .flex_none()
                .px(px(12.0))
                .py(px(4.0))
                .text_size(px(META_FONT_SIZE))
                .child(
                    h_flex()
                        .gap(px(8.0))
                        .child(div().flex_1().min_w_0().child(banner.text.clone()))
                        .children(undo),
                )
                .children(notes)
                .into_any_element(),
        )
    }
}

impl Render for SearchView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let this = cx.weak_entity();
        let switch = sidebar_switch(true, move |search, _, cx| {
            if !search {
                this.update(cx, |_, cx| cx.emit(SearchViewEvent::ShowFiles))
                    .ok();
            }
        });
        let status = h_flex()
            .flex_none()
            .px(px(8.0))
            .gap(px(4.0))
            .items_center()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .px(px(4.0))
                    .text_size(px(META_FONT_SIZE))
                    .text_color(color(if self.error.is_some() {
                        Status::Error.hex()
                    } else {
                        tokens::TEXT_MUTED
                    }))
                    .font_weight(FontWeight::NORMAL)
                    .debug_selector(|| "code-search-status".into())
                    .child(self.status_text(cx)),
            )
            .child(
                icon_button("code-search-filters", IconName::Ellipsis)
                    .tooltip("Include and exclude files")
                    .selected(self.show_filters)
                    .debug_selector(|| "code-search-filters".into())
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.show_filters = !this.show_filters;
                        cx.notify();
                    })),
            );
        v_flex()
            .size_full()
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .debug_selector(|| "code-search".into())
            .on_action(cx.listener(|this, _: &SelectUp, window, cx| this.step(false, window, cx)))
            .on_action(cx.listener(|this, _: &SelectDown, window, cx| this.step(true, window, cx)))
            .on_action(cx.listener(|this, _: &OpenResult, window, cx| {
                // On a button of the panel `Enter` presses it.
                if !this.focus.is_focused(window) {
                    cx.propagate();
                    return;
                }
                if let Some(row) = this.selected {
                    this.activate(row, true, window, cx);
                }
            }))
            .child(
                h_flex()
                    .w_full()
                    .h(px(36.0))
                    .flex_none()
                    .items_center()
                    .px(px(8.0))
                    .child(switch),
            )
            .child(self.inputs(cx))
            .child(status)
            .children(self.banner(cx))
            .child(
                div().flex_1().min_h_0().px(px(4.0)).child(
                    uniform_list(
                        "code-search-results",
                        self.rows.len(),
                        cx.processor(Self::render_rows),
                    )
                    .track_scroll(&self.scroll)
                    .size_full(),
                ),
            )
    }
}
