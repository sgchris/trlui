//! Auto-growing composer and Stop button (Spec §7.4, §8.5).

use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, FocusHandle, Focusable as _, InteractiveElement,
    IntoElement, MouseButton, ParentElement, Styled, Subscription, Window, div, px,
};
use gpui_component::button::ButtonVariants as _;
use gpui_component::input::{InputEvent, Textarea, TextareaState};
use gpui_component::{Disableable as _, h_flex, v_flex};
use gpui_kit_assets::IconName;
use trlui_core::ids::SessionId;

use super::{CONTENT_MAX_W, ChatView};
use crate::layout::{COMPOSER_MAX_LINES, COMPOSER_MIN_LINES};
use crate::state::{AppState, SessionEntity};
use crate::theme::{CHAT_FONT_SIZE, META_FONT_SIZE, Status, color, tokens};
use crate::ui::icon_button;

const PLACEHOLDER: &str = "Message Claude…";
const LOADING_COPY: &str = "Loading transcript…";
const WAITING_COPY: &str = "Answer the question above to continue.";

pub(super) struct Composer {
    input: Entity<TextareaState>,
    _sub: Subscription,
}

impl Composer {
    pub(super) fn new(draft: String, window: &mut Window, cx: &mut Context<ChatView>) -> Self {
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(COMPOSER_MIN_LINES, COMPOSER_MAX_LINES)
                .submit_on_enter(true)
                .placeholder(PLACEHOLDER)
        });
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
    fn save_draft(&mut self, cx: &mut Context<Self>) {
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
            icon_button("composer-stop", IconName::Square)
                .outline()
                .tooltip("Stop")
                .on_click(cx.listener(|this, _, _, cx| {
                    this.session.update(cx, |s, cx| s.stop_turn(cx));
                }))
        } else {
            icon_button("composer-send", IconName::ArrowUp)
                .primary()
                .tooltip("Send")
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
        let settings = self.render_settings_bar(running, cx);
        let field = v_flex()
            .w_full()
            .gap_1()
            .p(px(4.0))
            .rounded(px(12.0))
            // The padding around the textarea is part of the field.
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| this.focus_composer(window, cx)),
            )
            .border_1()
            .border_color(color(if focused { tokens::ACCENT_SOFT } else { tokens::BORDER }))
            .bg(color(if disabled && !running { tokens::CHROME } else { tokens::SURFACE }))
            .child(
                div().w_full().min_w_0().child(
                    // On the textarea itself: its own default size wins over a parent's.
                    Textarea::new(&self.composer.input)
                        .text_size(px(CHAT_FONT_SIZE))
                        .appearance(false)
                        .disabled(disabled && !running),
                ),
            )
            .child(
                h_flex()
                    .w_full()
                    .gap_1()
                    .items_center()
                    .justify_between()
                    // A click on a picker must not pull focus to the textarea.
                    .child(
                        div()
                            .min_w_0()
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .child(settings),
                    )
                    .child(button),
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

