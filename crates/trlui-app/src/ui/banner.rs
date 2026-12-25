//! Persistent tool banner (Spec §2.1).

use gpui::{App, IntoElement, ParentElement, RenderOnce, SharedString, Styled, Window, div, px};
use trlui_core::claude::hints::claude_tool_message;
use trlui_core::env::{MIN_GIT, ToolCheck, ToolchainStatus};

use crate::theme::{Status, UI_FONT_SIZE, color, tokens};
use crate::ui::icon;
use gpui_kit_assets::IconName;

pub fn git_tool_message(check: &ToolCheck) -> Option<String> {
    match check {
        ToolCheck::Ok { .. } => None,
        ToolCheck::Missing => Some(format!(
            "`git` was not found. Git {MIN_GIT} or newer is required; project features are disabled."
        )),
        ToolCheck::TooOld { found, minimum, .. } => Some(format!(
            "`git` {found} is too old. Git {minimum} or newer is required; project features are disabled."
        )),
    }
}

/// Git line first, then claude line; empty when both are fine.
pub fn banner_messages(status: &ToolchainStatus) -> Vec<String> {
    git_tool_message(&status.git)
        .into_iter()
        .chain(claude_tool_message(&status.claude))
        .collect()
}

pub fn is_available(check: &ToolCheck) -> bool {
    matches!(check, ToolCheck::Ok { .. })
}

#[derive(IntoElement)]
pub struct ToolBanner {
    messages: Vec<SharedString>,
}

impl ToolBanner {
    pub fn new(messages: Vec<String>) -> Self {
        Self {
            messages: messages.into_iter().map(SharedString::from).collect(),
        }
    }
}

impl RenderOnce for ToolBanner {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        if self.messages.is_empty() {
            return div();
        }
        div()
            .w_full()
            .flex()
            .flex_row()
            .flex_none()
            .bg(color(tokens::CHROME))
            .border_b_1()
            .border_color(color(tokens::BORDER))
            .child(
                div()
                    .flex_none()
                    .pl_3()
                    .pt(px(10.0))
                    .child(icon(IconName::TriangleAlert, Status::Error.hex())),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .px_3()
                    .py_2()
                    .text_color(color(tokens::TEXT))
                    .text_size(px(UI_FONT_SIZE))
                    .children(self.messages.into_iter().map(|m| div().child(m))),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use trlui_core::env::Version;

    fn ok_check() -> ToolCheck {
        ToolCheck::Ok {
            path: "/usr/bin/git".into(),
            version: Version::new(2, 40, 0),
        }
    }

    fn status(git: ToolCheck, claude: ToolCheck) -> ToolchainStatus {
        ToolchainStatus {
            env: Default::default(),
            git,
            claude,
        }
    }

    #[test]
    fn git_missing_copy() {
        assert_eq!(
            git_tool_message(&ToolCheck::Missing).unwrap(),
            "`git` was not found. Git 2.36.0 or newer is required; project features are disabled."
        );
    }

    #[test]
    fn git_too_old_copy() {
        let c = ToolCheck::TooOld {
            path: "/usr/bin/git".into(),
            found: Version::new(2, 35, 1),
            minimum: MIN_GIT,
        };
        assert_eq!(
            git_tool_message(&c).unwrap(),
            "`git` 2.35.1 is too old. Git 2.36.0 or newer is required; project features are disabled."
        );
    }

    #[test]
    fn banner_order_and_ok() {
        assert!(banner_messages(&status(ok_check(), ok_check())).is_empty());
        let both = banner_messages(&status(ToolCheck::Missing, ToolCheck::Missing));
        assert_eq!(
            both,
            vec![
                git_tool_message(&ToolCheck::Missing).unwrap(),
                claude_tool_message(&ToolCheck::Missing).unwrap(),
            ]
        );
        let old = ToolCheck::TooOld {
            path: "/x/claude".into(),
            found: Version::new(2, 1, 300),
            minimum: trlui_core::env::MIN_CLAUDE,
        };
        assert_eq!(
            banner_messages(&status(ok_check(), old)),
            vec!["`claude` 2.1.300 is too old. Claude Code 2.1.352 or newer is required for Claude sessions."]
        );
    }

    #[test]
    fn availability() {
        assert!(is_available(&ok_check()));
        assert!(!is_available(&ToolCheck::Missing));
    }
}
