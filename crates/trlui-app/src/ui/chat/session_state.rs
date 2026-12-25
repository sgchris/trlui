//! Header chip saying whether the session is working, idle or finished (Spec §7.4).

use gpui::{AnyElement, App, IntoElement, ParentElement, Styled, div, px};
use gpui_component::h_flex;
use gpui_kit_assets::IconName;
use trlui_core::transcript::TurnStatus;

use super::ChatView;
use crate::theme::{META_FONT_SIZE, Status, color, tokens};
use crate::ui::icon;
use crate::ui::sidebar::status_node;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SessionState {
    NotStarted,
    Working,
    Waiting,
    Done,
    Stopped,
    Failed,
}

impl SessionState {
    fn of(status: Status, last_turn: Option<TurnStatus>) -> Self {
        match status {
            Status::Running => Self::Working,
            Status::Waiting => Self::Waiting,
            Status::Error => Self::Failed,
            Status::Idle => match last_turn {
                Some(TurnStatus::Ok) => Self::Done,
                Some(TurnStatus::Interrupted) => Self::Stopped,
                Some(TurnStatus::Error) => Self::Failed,
                None => Self::NotStarted,
            },
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::NotStarted => "Not working",
            Self::Working => "Working…",
            Self::Waiting => "Waiting for you",
            Self::Done => "Done",
            Self::Stopped => "Stopped",
            Self::Failed => "Failed",
        }
    }
}

impl ChatView {
    pub(super) fn render_session_state(&self, cx: &App) -> Option<AnyElement> {
        let session = self.session.read(cx);
        if !session.is_loaded() {
            return None;
        }
        let state = SessionState::of(session.status(), session.model().last_turn());
        let mark = match state {
            SessionState::Working => status_node(&self.session_id, Status::Running),
            SessionState::Waiting => status_node(&self.session_id, Status::Waiting),
            SessionState::Failed => status_node(&self.session_id, Status::Error),
            SessionState::Done => icon(IconName::CircleCheck, tokens::SUCCESS)
                .size(px(14.0))
                .into_any_element(),
            SessionState::NotStarted | SessionState::Stopped => {
                status_node(&self.session_id, Status::Idle)
            }
        };
        let text = match state {
            SessionState::Working => Status::Running.hex(),
            SessionState::Waiting => tokens::WARNING_TEXT,
            SessionState::Failed => Status::Error.hex(),
            _ => tokens::TEXT_MUTED,
        };
        Some(
            h_flex()
                .flex_none()
                .gap_1()
                .items_center()
                .child(mark)
                .child(
                    div()
                        .text_size(px(META_FONT_SIZE))
                        .text_color(color(text))
                        .child(state.label()),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_table() {
        use SessionState as S;
        assert_eq!(S::of(Status::Idle, None), S::NotStarted);
        assert_eq!(S::of(Status::Running, Some(TurnStatus::Ok)), S::Working);
        assert_eq!(S::of(Status::Waiting, None), S::Waiting);
        assert_eq!(S::of(Status::Idle, Some(TurnStatus::Ok)), S::Done);
        assert_eq!(S::of(Status::Idle, Some(TurnStatus::Interrupted)), S::Stopped);
        assert_eq!(S::of(Status::Idle, Some(TurnStatus::Error)), S::Failed);
        assert_eq!(S::of(Status::Error, None), S::Failed);
    }
}
