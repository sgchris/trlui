//! Composer, Stop button, resize handle and the `Cmd+.` binding (Spec §7.2, §8.5).

use gpui::{
    AnyElement, App, AppContext as _, Context, Empty, Entity, FocusHandle, Focusable as _, InteractiveElement,
    IntoElement, KeyBinding, ParentElement, Render, StatefulInteractiveElement, Styled, Subscription, Window, actions, div, px,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::{InputEvent, Textarea, TextareaState};
use gpui_component::{Disableable as _, Sizable as _, h_flex, v_flex};
use trlui_core::ids::SessionId;

use super::ChatView;
use crate::layout::HANDLE_HIT;
use crate::state::{AppState, SessionEntity};
use crate::theme::{Status, color, tokens};

actions!(chat, [StopTurn]);

const PLACEHOLDER: &str = "Message Claude…";
const LOADING_COPY: &str = "Loading transcript…";
const WAITING_COPY: &str = "Answer the question above to continue.";

pub fn bind_keys(cx: &mut App) {
    let key = if cfg!(target_os = "macos") { "cmd-." } else { "ctrl-." };
    cx.bind_keys([KeyBinding::new(key, StopTurn, Some("ChatView"))]);
}

pub(super) struct DraggedComposer;

impl Render for DraggedComposer {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        Empty
    }
}

pub(super) struct Composer {
    input: Entity<TextareaState>,
    pub(super) live_height: Option<f32>,
    _sub: Subscription,
}

impl Composer {
    pub(super) fn new(window: &mut Window, cx: &mut Context<ChatView>) -> Self {
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .submit_on_enter(true)
                .placeholder(PLACEHOLDER)
        });
        let sub = cx.subscribe_in(&input, window, |this, _, ev: &InputEvent, window, cx| match ev {
            InputEvent::PressEnter { shift: false, .. } => this.submit(window, cx),
            InputEvent::Change => cx.notify(),
            _ => {}
        });
        Self { input, live_height: None, _sub: sub }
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
        self.scroller.update(cx, |s, cx| s.scroll_to_end(cx));
    }

    pub(super) fn render_composer_handle(&mut self, _cx: &mut Context<Self>) -> AnyElement {
        div()
            .id("composer-handle")
            .w_full()
            .h(px(1.0))
            .flex_none()
            .bg(color(tokens::BORDER))
            .relative()
            .child(
                div()
                    .id("composer-handle-hit")
                    .absolute()
                    .left_0()
                    .top(px(-(HANDLE_HIT - 1.0) / 2.0))
                    .w_full()
                    .h(px(HANDLE_HIT))
                    .cursor_row_resize()
                    .on_drag(DraggedComposer, |_, _, _, cx| cx.new(|_| DraggedComposer)),
            )
            .into_any_element()
    }

    pub(super) fn render_composer(
        &mut self,
        height: f32,
        _window: &mut Window,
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
            Button::new("composer-stop")
                .small()
                .label("Stop")
                .on_click(cx.listener(|this, _, _, cx| {
                    this.session.update(cx, |s, cx| s.stop_turn(cx));
                }))
        } else {
            Button::new("composer-send")
                .small()
                .primary()
                .label("Send")
                .disabled(empty || disabled)
                .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx)))
        };

        let mut col = v_flex()
            .w_full()
            .h(px(height))
            .flex_none()
            .p(px(8.0))
            .gap_1()
            .bg(color(tokens::SURFACE));
        if let Some(r) = reason {
            col = col.child(div().text_xs().text_color(color(tokens::TEXT_MUTED)).child(r));
        }
        col.child(
            h_flex()
                .flex_1()
                .min_h_0()
                .gap_2()
                .items_end()
                .child(
                    div().flex_1().h_full().child(
                        Textarea::new(&self.composer.input)
                            .disabled(disabled && !running)
                            .h_full(),
                    ),
                )
                .child(button),
        )
        .into_any_element()
    }
}

