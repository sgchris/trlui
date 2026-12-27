//! The worktrees the tab may work on, as AI Sessions lists them.

use std::path::PathBuf;

use gpui::{App, SharedString, Subscription};

#[derive(Debug, Clone, PartialEq)]
pub struct KnownWorktree {
    pub path: PathBuf,
    pub project: SharedString,
    /// The live branch, "(detached at 1a2b3c4)", else the folder name.
    pub name: SharedString,
    /// The path, shortened.
    pub tilde: SharedString,
    /// Not on disk.
    pub missing: bool,
}

/// Implemented in `main.rs`, so that this tab never sees the other one's state.
pub trait WorktreeSource: 'static {
    /// In the order of the AI Sessions sidebar.
    fn worktrees(&self, cx: &App) -> Vec<KnownWorktree>;
    /// The worktree selected in AI Sessions.
    fn current(&self, cx: &App) -> Option<PathBuf>;
    /// `on_change` runs after a worktree is added or removed, or a branch changed.
    /// It may run when nothing did.
    fn observe(&self, on_change: Box<dyn Fn(&mut App)>, cx: &mut App) -> Subscription;
}

/// Those whose project, branch or path holds every word of `filter`.
pub fn matching<'a>(list: &'a [KnownWorktree], filter: &str) -> Vec<&'a KnownWorktree> {
    let words: Vec<String> = filter.split_whitespace().map(str::to_lowercase).collect();
    list.iter()
        .filter(|w| {
            let text = format!("{} {} {}", w.project, w.name, w.tilde).to_lowercase();
            words.iter().all(|word| text.contains(word))
        })
        .collect()
}

/// `text` in at most `max` characters, the middle left out.
pub fn middle_cut(text: &str, max: usize) -> String {
    let length = text.chars().count();
    if length <= max {
        return text.to_string();
    }
    let kept = max.saturating_sub(1);
    let (head, tail) = (kept.div_ceil(2), kept / 2);
    let start: String = text.chars().take(head).collect();
    let end: String = text.chars().skip(length - tail).collect();
    format!("{start}…{end}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::code::test_support::worktree;

    #[test]
    fn the_filter_needs_every_word() {
        let list = [
            worktree("trlui", "master", "/r/trlui"),
            worktree("trlui", "Code-Editor", "/r/trlui.worktrees/a"),
            worktree("shop", "master", "/r/shop"),
        ];
        let found = |filter| -> Vec<&str> {
            matching(&list, filter)
                .iter()
                .map(|w| w.path.to_str().unwrap())
                .collect()
        };
        assert_eq!(found("").len(), 3);
        assert_eq!(found("MASTER"), ["/r/trlui", "/r/shop"]);
        assert_eq!(found("trlui editor"), ["/r/trlui.worktrees/a"]);
        assert_eq!(found("worktrees/a"), ["/r/trlui.worktrees/a"]);
        assert!(found("trlui shop").is_empty());
    }

    #[test]
    fn long_names_are_cut_in_the_middle() {
        assert_eq!(middle_cut("master", 6), "master");
        assert_eq!(middle_cut("abcdefghij", 7), "abc…hij");
        assert_eq!(middle_cut("abcdefghij", 6), "abc…ij");
        assert_eq!(middle_cut("שלוםעולם", 5), "של…לם");
    }
}
