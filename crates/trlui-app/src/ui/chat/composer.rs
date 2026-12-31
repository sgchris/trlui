//! Auto-growing composer and Stop button (Spec §7.4, §8.5).

use std::rc::Rc;

use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, FocusHandle, Focusable as _,
    InteractiveElement as _, IntoElement, ParentElement, Styled, Subscription, Window, div, px,
};
use gpui_component::input::{InputEvent, TextareaState};
use gpui_component::{Disableable as _, v_flex};
use trlui_core::ids::SessionId;

use super::{CONTENT_MAX_W, ChatView, slash};
use crate::agent::SessionEntity;
use crate::state::AppState;
use crate::theme::{META_FONT_SIZE, Status, color, tokens};
use crate::ui::{composer, pickers};

const PLACEHOLDER: &str = "Message Claude…";
const LOADING_COPY: &str = "Loading transcript…";
const WAITING_COPY: &str = "Answer the question above to continue.";

pub(super) struct Composer {
    pub(super) input: Entity<TextareaState>,
    _sub: Subscription,
}

impl Composer {
    pub(super) fn new(draft: String, window: &mut Window, cx: &mut Context<ChatView>) -> Self {
        let input = cx.new(|cx| composer::state(PLACEHOLDER, window, cx));
        if !draft.is_empty() {
            // `set_value` leaves the caret at the start; typing resumes at the end.
            input.update(cx, |i, cx| {
                let end = draft.len();
                i.set_value(draft, window, cx);
                i.set_selected_range(end..end, cx);
            });
        }
        let sub = cx.subscribe_in(&input, window, |this, _, ev: &InputEvent, window, cx| match ev {
            InputEvent::PressEnter { shift: false, .. } => this.submit(window, cx),
            InputEvent::Change => {
                let text = this.composer.input.read(cx).value();
                this.slash.typed(&text);
                this.load_commands(cx);
                this.save_draft(cx);
                cx.notify();
            }
            _ => {}
        });
        Self { input, _sub: sub }
    }

    pub(super) fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.input.read(cx).focus_handle(cx)
    }
}

/// First matching reason the composer cannot take input.
pub(super) fn composer_disabled_reason(
    state: &AppState,
    session: &SessionEntity,
    id: &SessionId,
) -> Option<String> {
    if !session.is_loaded() {
        return Some(LOADING_COPY.into());
    }
    if session.status() == Status::Waiting {
        return Some(WAITING_COPY.into());
    }
    state.spawn_context(id).err()
}

impl ChatView {
    pub(super) fn save_draft(&mut self, cx: &mut Context<Self>) {
        let text = self.composer.input.read(cx).value().to_string();
        self.app_state
            .update(cx, |s, cx| s.set_draft(&self.session_id, text, cx));
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !matches!(self.session.read(cx).status(), Status::Idle | Status::Error) {
            return;
        }
        let text = self.composer.input.read(cx).value().trim().to_string();
        if text.is_empty() {
            return;
        }
        let Ok(ctx) = self.app_state.read(cx).spawn_context(&self.session_id) else {
            return;
        };
        self.session.update(cx, |s, cx| s.send_prompt(text, ctx, cx));
        self.composer
            .input
            .update(cx, |i, cx| i.set_value("", window, cx));
        self.save_draft(cx);
        self.scroller.update(cx, |s, cx| s.scroll_to_end(cx));
    }

    /// The session's model, effort and mode.
    fn render_pickers(&self, running: bool, cx: &mut Context<Self>) -> AnyElement {
        let state = self.app_state.read(cx);
        let models = state.models().to_vec();
        let picked = state.session_settings(&self.session_id);
        let mode = state.defaults().session_mode(picked.mode);
        let (state, id) = (self.app_state.clone(), self.session_id.clone());
        let on_pick: pickers::OnPick = Rc::new(move |next, cx| {
            state.update(cx, |s, cx| s.set_session_settings(&id, next, cx));
        });
        pickers::bar(&models, &picked, Some(mode), running, on_pick)
    }

    pub(super) fn render_composer(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let reason = composer_disabled_reason(
            self.app_state.read(cx),
            self.session.read(cx),
            &self.session_id,
        );
        let status = self.session.read(cx).status();
        let empty = self.composer.input.read(cx).value().trim().is_empty();
        let disabled = reason.is_some();
        let running = matches!(status, Status::Running | Status::Waiting);

        let button = if running {
            composer::stop_button().on_click(cx.listener(|this, _, _, cx| {
                this.session.update(cx, |s, cx| s.stop_turn(cx));
            }))
        } else {
            composer::send_button()
                .disabled(empty || disabled)
                .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx)))
        };
        let focused = self.composer.focus_handle(cx).contains_focused(window, cx);

        let mut col = v_flex().w_full().max_w(px(CONTENT_MAX_W)).gap_1();
        if let Some(r) = reason {
            col = col.child(
                div()
                    .text_size(px(META_FONT_SIZE))
                    .text_color(color(tokens::TEXT_MUTED))
                    .child(r),
            );
        }
        let slash = self.slash_list(cx);
        let open = matches!(slash, slash::Shown::Open(_));
        col = col.children(self.render_slash(&slash, cx));
        if open {
            col = col
                .key_context(slash::CONTEXT)
                .on_action(cx.listener(|this, _: &slash::SelectPrevious, _, cx| {
                    this.move_slash(false, cx);
                }))
                .on_action(cx.listener(|this, _: &slash::SelectNext, _, cx| {
                    this.move_slash(true, cx);
                }))
                .on_action(cx.listener(|this, _: &slash::Take, window, cx| {
                    this.take_command(false, window, cx);
                }))
                .on_action(cx.listener(|this, _: &slash::TakeOrSend, window, cx| {
                    this.take_command(true, window, cx);
                }))
                .on_action(cx.listener(|this, _: &slash::Dismiss, _, cx| {
                    this.dismiss_slash(cx);
                }));
        }
        let settings = self.render_pickers(running, cx);
        let field = composer::field(
            &self.composer.input,
            disabled && !running,
            focused,
            cx.listener(|this, _, window, cx| this.focus_composer(window, cx)),
            settings,
            button,
        );
        div()
            .w_full()
            .flex_none()
            .flex()
            .justify_center()
            .px(px(24.0))
            .py(px(8.0))
            .border_t_1()
            .border_color(color(tokens::BORDER))
            .bg(color(tokens::SURFACE))
            .child(col.child(field))
            .into_any_element()
    }
}

