//! Collapsible tool cards with nested `Task` children (Spec §7.4).

use gpui::{
    AnyElement, Context, Div, FontWeight, InteractiveElement, IntoElement, ParentElement, Stateful,
    StatefulInteractiveElement, Styled, div, px,
};
use gpui_component::{ActiveTheme as _, Icon};
use gpui_kit_assets::IconName;

use super::format::{tool_header, tool_icon};
use super::{ChatView, message_block};
use crate::state::session_entity::PLAN_TOOL;
use crate::state::session_model::{Child, Item, ReadRun, ToolCard};
use crate::theme::{
    CHAT_FONT_SIZE, CHAT_LINE_HEIGHT, META_FONT_SIZE, MONO_FONT_SIZE, Status, color, tokens,
};
use crate::ui::{cut_text, icon};

const TRUNCATION_NOTE: &str = "Output truncated at 64 KB";
const OUTPUT_MAX_H: f32 = 400.0;

pub(super) fn render_tool_card(
    view: &mut ChatView,
    tool_id: &str,
    depth: usize,
    cx: &mut Context<ChatView>,
) -> AnyElement {
    let Some(card) = view.session.read(cx).model().tools.get(tool_id).cloned() else {
        return div().into_any_element();
    };
    if card.name == PLAN_TOOL
        && let Some(plan) = card.input["plan"].as_str()
    {
        return render_plan(tool_id, plan);
    }
    let worktree = view.worktree_path(cx);
    let expanded = view.expanded.contains(tool_id);
    let header = tool_header(&card.name, &card.input, &worktree);
    let detail = header
        .strip_prefix(card.name.as_str())
        .unwrap_or_default()
        .trim_start_matches([':', ' '])
        .to_string();
    let id = tool_id.to_string();

    let head = head_row(format!("tool-{tool_id}"), expanded)
        .child(icon(tool_icon(&card.name), tokens::TEXT_MUTED))
        .child(div().flex_none().font_weight(FontWeight::MEDIUM).child(card.name.clone()))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .font_family(cx.theme().mono_font_family.clone())
                .text_size(px(MONO_FONT_SIZE))
                .text_color(color(tokens::TEXT_MUTED))
                .child(cut_text(format!("tool-detail-{tool_id}"), detail)),
        )
        .children(result_mark(card.result.as_ref().map(|r| r.is_error)))
        .on_click(cx.listener(move |this, _, _, cx| {
            if !this.expanded.remove(&id) {
                this.expanded.insert(id.clone());
            }
            if let Some(row) = this.session.read(cx).model().row_of_tool(&id) {
                this.remeasure_row(row, cx);
            }
            cx.notify();
        }));

    let mut root = div().w_full().pl(px(16.0 * depth as f32)).child(head);
    if expanded {
        root = root.child(render_body(view, &card, depth, cx));
    }
    root.into_any_element()
}

/// A proposed plan is for reading, so it is shown open and as markdown.
fn render_plan(tool_id: &str, plan: &str) -> AnyElement {
    div()
        .w_full()
        .border_1()
        .border_color(color(tokens::BORDER))
        .rounded(px(10.0))
        .p(px(14.0))
        .flex()
        .flex_col()
        .gap_2()
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .text_size(px(META_FONT_SIZE))
                .text_color(color(tokens::TEXT_MUTED))
                .child(icon(IconName::ListTodo, tokens::TEXT_MUTED).size(px(14.0)))
                .child("Plan"),
        )
        .child(
            div()
                .text_size(px(CHAT_FONT_SIZE))
                .line_height(px(CHAT_LINE_HEIGHT))
                .child(message_block::markdown(format!("plan-{tool_id}"), plan)),
        )
        .into_any_element()
}

/// The clickable line shared by tool cards and read groups.
fn head_row(id: String, expanded: bool) -> Stateful<Div> {
    let chevron = if expanded { IconName::ChevronDown } else { IconName::ChevronRight };
    div()
        .id(id)
        .w_full()
        .h(px(30.0))
        .flex()
        .items_center()
        .gap_2()
        .px(px(6.0))
        .rounded(px(6.0))
        .cursor_pointer()
        .hover(|s| s.bg(color(tokens::CHROME)))
        .child(icon(chevron, tokens::TEXT_MUTED).size(px(14.0)))
}

/// Nothing while running, else a tick or a red cross.
fn result_mark(failed: Option<bool>) -> Option<Icon> {
    failed.map(|failed| {
        let (name, hex) = if failed {
            (IconName::CircleX, Status::Error.hex())
        } else {
            (IconName::Check, tokens::SUCCESS)
        };
        icon(name, hex).size(px(14.0))
    })
}

/// Expansion key of a group, stable while reads are appended to it.
pub(super) fn group_key(view: &ChatView, run: ReadRun, cx: &gpui::App) -> String {
    match view.session.read(cx).model().items.get(run.start) {
        Some(Item::Tool { id }) => format!("reads-{id}"),
        _ => String::new(),
    }
}

/// The "Read N files" line standing for a run of reads.
pub(super) fn render_read_group(
    view: &mut ChatView,
    run: ReadRun,
    key: String,
    open: bool,
    cx: &mut Context<ChatView>,
) -> AnyElement {
    let failed = {
        let model = view.session.read(cx).model();
        let results: Vec<Option<bool>> = model.items[run.start..run.end]
            .iter()
            .filter_map(|i| match i {
                Item::Tool { id } => model.tools.get(id),
                _ => None,
            })
            .map(|t| t.result.as_ref().map(|r| r.is_error))
            .collect();
        if results.contains(&Some(true)) {
            Some(true)
        } else {
            results.iter().all(Option::is_some).then_some(false)
        }
    };
    head_row(key.clone(), open)
        .child(icon(tool_icon("Read"), tokens::TEXT_MUTED))
        .child(
            div()
                .flex_1()
                .font_weight(FontWeight::MEDIUM)
                .child(format!("Read {} files", run.count)),
        )
        .children(result_mark(failed))
        .on_click(cx.listener(move |this, _, _, cx| {
            if !this.expanded.remove(&key) {
                this.expanded.insert(key.clone());
            }
            this.scroller.update(cx, |s, cx| {
                s.remeasure_items(run.start..run.end, cx);
            });
            cx.notify();
        }))
        .into_any_element()
}

fn mono_block(text: String, error: bool, cx: &gpui::App) -> gpui::Div {
    let c = if error { color(Status::Error.hex()) } else { color(tokens::TEXT) };
    div()
        .font_family(cx.theme().mono_font_family.clone())
        .text_size(px(MONO_FONT_SIZE))
        .text_color(c)
        .child(text)
}

fn label(text: &'static str) -> gpui::Div {
    div().text_size(px(META_FONT_SIZE)).text_color(color(tokens::TEXT_MUTED)).child(text)
}

fn render_body(
    view: &mut ChatView,
    card: &ToolCard,
    depth: usize,
    cx: &mut Context<ChatView>,
) -> AnyElement {
    let mut body = div()
        .w_full()
        .pl(px(28.0))
        .py(px(6.0))
        .flex()
        .flex_col()
        .gap_1();

    if card.name == "Task" {
        for (i, child) in card.children.iter().enumerate() {
            match child {
                Child::Assistant { message_id, text, .. } => {
                    body = body.child(message_block::markdown(
                        format!("sub-{}-{message_id}-{i}", card.id),
                        text,
                    ));
                }
                Child::Tool { id } => {
                    body = body.child(render_tool_card(view, id, depth + 1, cx));
                }
            }
        }
    }

    let input = serde_json::to_string_pretty(&card.input).unwrap_or_default();
    body = body.child(label("Input")).child(mono_block(input, false, cx));
    if let Some(out) = &card.result {
        body = body.child(label("Output")).child(
            div()
                .id(format!("tool-out-{}", card.id))
                .max_h(px(OUTPUT_MAX_H))
                .overflow_y_scroll()
                .child(mono_block(out.content.clone(), out.is_error, cx)),
        );
        if out.truncated {
            body = body.child(label(TRUNCATION_NOTE));
        }
    }
    body.into_any_element()
}
