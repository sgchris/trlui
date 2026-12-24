//! Known failure patterns for error cards (Spec §8.6).

use crate::env::ToolCheck;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionHint {
    /// Offer a button that opens a new terminal in this worktree.
    OpenTerminal,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailureHint {
    pub message: String,
    pub action: Option<ActionHint>,
}

pub const NOT_LOGGED_IN_HINT: &str = "Run `claude` in a terminal and sign in.";
pub const BYPASS_DISABLED_HINT: &str = "Your organization disables bypass mode. Set `defaults.permission_mode` to `acceptEdits` or `manual` in `~/.trlui/config.json`.";

/// Banner / hint text for a missing or outdated `claude` (Spec §2.1).
pub fn claude_tool_message(check: &ToolCheck) -> Option<String> {
    let min = crate::env::MIN_CLAUDE;
    match check {
        ToolCheck::Ok { .. } => None,
        ToolCheck::Missing => Some(format!(
            "`claude` was not found. Claude Code {min} or newer is required for Claude sessions."
        )),
        ToolCheck::TooOld { found, minimum, .. } => Some(format!(
            "`claude` {found} is too old. Claude Code {minimum} or newer is required for Claude sessions."
        )),
    }
}

pub fn classify_failure_hints(
    error_text: &str,
    stderr_tail: &str,
    claude_tool_check: &ToolCheck,
) -> Vec<FailureHint> {
    let haystack = format!("{error_text}\n{stderr_tail}").to_lowercase();
    let mut hints = Vec::new();

    if is_not_logged_in(&haystack) {
        hints.push(FailureHint {
            message: NOT_LOGGED_IN_HINT.to_string(),
            action: Some(ActionHint::OpenTerminal),
        });
    }
    if is_bypass_disabled(&haystack) {
        hints.push(FailureHint {
            message: BYPASS_DISABLED_HINT.to_string(),
            action: None,
        });
    }
    if let Some(message) = claude_tool_message(claude_tool_check) {
        hints.push(FailureHint {
            message,
            action: None,
        });
    }
    hints
}

fn is_not_logged_in(h: &str) -> bool {
    [
        "not logged in",
        "please run /login",
        "run /login",
        "claude login",
        "invalid api key",
        "oauth token has expired",
        "authentication_error",
        "failed to authenticate",
        "please log in",
    ]
    .iter()
    .any(|p| h.contains(p))
}

fn is_bypass_disabled(h: &str) -> bool {
    let mentions_bypass = h.contains("bypass permissions")
        || h.contains("bypasspermissions")
        || h.contains("dangerously-skip-permissions");
    let blocked = ["disabled", "not allowed", "not available", "policy", "managed settings"]
        .iter()
        .any(|p| h.contains(p));
    mentions_bypass && blocked
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::env::Version;
    use std::path::PathBuf;

    fn ok() -> ToolCheck {
        ToolCheck::Ok {
            path: PathBuf::from("claude"),
            version: Version::new(2, 1, 353),
        }
    }

    #[test]
    fn not_logged_in() {
        let h = classify_failure_hints("Not logged in · Please run /login", "", &ok());
        assert_eq!(h.len(), 1);
        assert_eq!(h[0].message, "Run `claude` in a terminal and sign in.");
        assert_eq!(h[0].action, Some(ActionHint::OpenTerminal));
        let h = classify_failure_hints("", "Error: Invalid API key", &ok());
        assert_eq!(h.len(), 1);
    }

    #[test]
    fn bypass_disabled_by_policy() {
        let h = classify_failure_hints(
            "",
            "bypassPermissions mode is disabled by your organization's policy",
            &ok(),
        );
        assert_eq!(h.len(), 1);
        assert_eq!(h[0].message, BYPASS_DISABLED_HINT);
        assert_eq!(h[0].action, None);
    }

    #[test]
    fn missing_or_old_binary() {
        let h = classify_failure_hints("boom", "", &ToolCheck::Missing);
        assert_eq!(h.len(), 1);
        assert!(h[0].message.contains("not found"));
        let old = ToolCheck::TooOld {
            path: PathBuf::from("claude"),
            found: Version::new(2, 0, 1),
            minimum: Version::new(2, 1, 352),
        };
        let h = classify_failure_hints("boom", "", &old);
        assert!(h[0].message.contains("2.0.1") && h[0].message.contains("2.1.352"));
    }

    #[test]
    fn unrelated_errors_give_no_hints() {
        assert!(classify_failure_hints("rate limited", "stack trace", &ok()).is_empty());
        // "disabled" alone is not enough without the bypass mention.
        assert!(classify_failure_hints("telemetry disabled", "", &ok()).is_empty());
    }

    #[test]
    fn multiple_matches_accumulate() {
        let h = classify_failure_hints("Not logged in", "bypass permissions disabled", &ToolCheck::Missing);
        assert_eq!(h.len(), 3);
    }
}
