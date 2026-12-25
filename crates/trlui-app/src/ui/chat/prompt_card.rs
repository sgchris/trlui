//! Question and permission cards (Spec §8.3).

use gpui::{
    AnyElement, AppContext as _, Context, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, Subscription, Window, div, px,
};
use gpui_component::{Disableable as _, Sizable as _};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::checkbox::Checkbox;
use gpui_component::input::{Input, InputEvent, InputState};
use serde_json::Value;
use trlui_core::transcript::Decision;

use super::ChatView;
use super::format::tool_header;
use crate::state::session_entity::PLAN_TOOL;
use crate::state::session_model::{
    Answer, PromptCard, Question, ask_updated_input, parse_questions,
};
use crate::theme::{META_FONT_SIZE, MONO_FONT_SIZE, Status, color, tokens};
use crate::ui::icon;
use gpui_kit_assets::IconName;
use gpui_component::ActiveTheme as _;

const ASK_TOOL: &str = "AskUserQuestion";

pub(super) struct PromptForm {
    questions: Vec<Question>,
    answers: Vec<Answer>,
    other_inputs: Vec<gpui::Entity<InputState>>,
    _subs: Vec<Subscription>,
}

impl PromptForm {
    fn collect(&self, cx: &gpui::App) -> Vec<Answer> {
        self.answers
            .iter()
            .zip(&self.other_inputs)
            .map(|(a, i)| Answer {
                selected: a.selected.clone(),
                other: i.read(cx).value().to_string(),
            })
            .collect()
    }
}

fn card_shell() -> gpui::Div {
    div()
        .w_full()
        .border_1()
        .border_color(color(tokens::BORDER))
        .rounded(px(10.0))
        .p(px(14.0))
        .flex()
        .flex_col()
        .gap_2()
}

pub(super) fn render_prompt_card(
    view: &mut ChatView,
    card: &PromptCard,
    row: usize,
    window: &mut Window,
    cx: &mut Context<ChatView>,
) -> AnyElement {
    if let Some((decision, answers)) = &card.resolved {
        return render_resolved(card, *decision, answers.as_ref());
    }
    if card.tool_name == ASK_TOOL {
        let questions = parse_questions(&card.input);
        if !questions.is_empty() {
            return render_question(view, card, questions, window, cx);
        }
    }
    if card.tool_name == PLAN_TOOL {
        return render_plan_approval(card, row, cx);
    }
    render_permission(view, card, row, cx)
}

/// The buttons under a plan; the plan itself is in its tool card above.
fn render_plan_approval(card: &PromptCard, row: usize, cx: &mut Context<ChatView>) -> AnyElement {
    let (rid_a, rid_k) = (card.request_id.clone(), card.request_id.clone());
    card_shell()
        .border_color(color(Status::Waiting.hex()))
        .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child("Claude's plan is ready"))
        .child(
            div()
                .text_color(color(tokens::TEXT_MUTED))
                .child("Approve it to start building in Auto mode, or keep planning."),
        )
        .child(
            div()
                .flex()
                .gap_2()
                .child(
                    Button::new(format!("approve-plan-{row}"))
                        .small()
                        .primary()
                        .label("Approve plan")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.session.update(cx, |s, cx| s.approve_plan(&rid_a, cx));
                        })),
                )
                .child(
                    Button::new(format!("keep-planning-{row}"))
                        .small()
                        .label("Keep planning")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.session
                                .update(cx, |s, cx| s.answer_permission(&rid_k, false, cx));
                        })),
                ),
        )
        .into_any_element()
}

fn render_resolved(card: &PromptCard, decision: Decision, answers: Option<&Value>) -> AnyElement {
    let plan = card.tool_name == PLAN_TOOL;
    let verdict = match decision {
        Decision::Allow if plan => "Plan approved",
        Decision::Deny if plan => "Kept planning",
        Decision::Allow => "Allowed",
        Decision::Deny => "Denied",
    };
    let mut root = card_shell()
        .gap_1()
        .text_color(color(tokens::TEXT_MUTED))
        .child(if plan { verdict.to_string() } else { format!("{} — {verdict}", card.tool_name) });
    if let Some(map) = answers.and_then(Value::as_object) {
        for (q, a) in map {
            let a = a.as_str().map(str::to_string).unwrap_or_else(|| a.to_string());
            root = root.child(format!("{q}: {a}"));
        }
    }
    root.into_any_element()
}

fn render_permission(
    view: &mut ChatView,
    card: &PromptCard,
    row: usize,
    cx: &mut Context<ChatView>,
) -> AnyElement {
    let worktree = view.worktree_path(cx);
    let raw_key = format!("raw-{}", card.request_id);
    let show_raw = view.expanded.contains(&raw_key);
    let (rid_a, rid_d) = (card.request_id.clone(), card.request_id.clone());

    // A card waiting for an answer stands out from the transcript.
    let mut root = card_shell()
        .border_color(color(Status::Waiting.hex()))
        .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child(format!(
            "Claude wants to use {}",
            card.tool_name
        )))
        .child(
            div()
                .text_color(color(tokens::TEXT_MUTED))
                .child(tool_header(&card.tool_name, &card.input, &worktree)),
        )
        .child(
            div()
                .id(format!("raw-toggle-{row}"))
                .cursor_pointer()
                .text_size(px(META_FONT_SIZE))
                .text_color(color(tokens::TEXT_MUTED))
                .child(if show_raw { "Hide input" } else { "Show input" })
                .on_click(cx.listener(move |this, _, _, cx| {
                    if !this.expanded.remove(&raw_key) {
                        this.expanded.insert(raw_key.clone());
                    }
                    this.remeasure_row(row, cx);
                    cx.notify();
                })),
        );
    if show_raw {
        root = root.child(
            div()
                .font_family(cx.theme().mono_font_family.clone())
                .text_size(px(MONO_FONT_SIZE))
                .child(serde_json::to_string_pretty(&card.input).unwrap_or_default()),
        );
    }
    root.child(
        div()
            .flex()
            .gap_2()
            .child(
                Button::new(format!("allow-{row}"))
                    .small()
                    .primary()
                    .label("Allow")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.session.update(cx, |s, cx| s.answer_permission(&rid_a, true, cx));
                    })),
            )
            .child(
                Button::new(format!("deny-{row}"))
                    .small()
                    .label("Deny")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.session.update(cx, |s, cx| s.answer_permission(&rid_d, false, cx));
                    })),
            ),
    )
    .into_any_element()
}

fn render_question(
    view: &mut ChatView,
    card: &PromptCard,
    questions: Vec<Question>,
    window: &mut Window,
    cx: &mut Context<ChatView>,
) -> AnyElement {
    let rid = card.request_id.clone();
    if !view.prompt_forms.contains_key(&rid) {
        let mut inputs = Vec::new();
        let mut subs = Vec::new();
        for _ in &questions {
            let input = cx.new(|cx| InputState::new(window, cx));
            subs.push(cx.subscribe(&input, |_, _, ev: &InputEvent, cx| {
                if matches!(ev, InputEvent::Change) {
                    cx.notify();
                }
            }));
            inputs.push(input);
        }
        view.prompt_forms.insert(
            rid.clone(),
            PromptForm {
                answers: vec![Answer::default(); questions.len()],
                questions: questions.clone(),
                other_inputs: inputs,
                _subs: subs,
            },
        );
    }
    let form = &view.prompt_forms[&rid];
    let answers = form.collect(cx);
    let ready = ask_updated_input(&card.input, &form.questions, &answers).is_some();
    let inputs = form.other_inputs.clone();

    let mut root = card_shell().border_color(color(Status::Waiting.hex()));
    for (qi, q) in questions.iter().enumerate() {
        let mut block = div().flex().flex_col().gap_1();
        if let Some(h) = &q.header {
            block = block.child(div().text_size(px(META_FONT_SIZE)).text_color(color(tokens::TEXT_MUTED)).child(h.clone()));
        }
        block = block.child(div().font_weight(gpui::FontWeight::SEMIBOLD).child(q.question.clone()));
        for (oi, opt) in q.options.iter().enumerate() {
            let selected = answers[qi].selected.contains(&oi);
            let rid2 = rid.clone();
            let mut line = div().flex().flex_col();
            let control: AnyElement = if q.multi_select {
                Checkbox::new(format!("opt-{rid}-{qi}-{oi}"))
                    .label(opt.label.clone())
                    .checked(selected)
                    .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                        if let Some(f) = this.prompt_forms.get_mut(&rid2) {
                            let sel = &mut f.answers[qi].selected;
                            sel.retain(|i| *i != oi);
                            if *checked {
                                sel.push(oi);
                            }
                        }
                        cx.notify();
                    }))
                    .into_any_element()
            } else {
                div()
                    .id(format!("opt-{rid}-{qi}-{oi}"))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(if selected {
                        icon(IconName::CircleDot, tokens::ACCENT)
                    } else {
                        icon(IconName::Circle, tokens::TEXT_MUTED)
                    })
                    .child(opt.label.clone())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(f) = this.prompt_forms.get_mut(&rid2) {
                            f.answers[qi].selected = vec![oi];
                        }
                        cx.notify();
                    }))
                    .into_any_element()
            };
            line = line.child(control);
            if let Some(d) = &opt.description {
                line = line.child(
                    div()
                        .pl(px(24.0))
                        .text_size(px(META_FONT_SIZE))
                        .text_color(color(tokens::TEXT_MUTED))
                        .child(d.clone()),
                );
            }
            block = block.child(line);
        }
        block = block.child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(div().text_size(px(META_FONT_SIZE)).text_color(color(tokens::TEXT_MUTED)).child("Other"))
                .child(div().flex_1().child(Input::new(&inputs[qi]).small())),
        );
        root = root.child(block);
    }
    let input = card.input.clone();
    let rid3 = rid.clone();
    root.child(
        Button::new(format!("submit-{rid}"))
            .small()
            .primary()
            .label("Submit")
            .disabled(!ready)
            .on_click(cx.listener(move |this, _, _, cx| {
                let Some(f) = this.prompt_forms.get(&rid3) else { return };
                let answers = f.collect(cx);
                let Some(updated) = ask_updated_input(&input, &f.questions, &answers) else {
                    return;
                };
                this.session
                    .update(cx, |s, cx| s.answer_question(&rid3, updated, cx));
            })),
    )
    .into_any_element()
}
