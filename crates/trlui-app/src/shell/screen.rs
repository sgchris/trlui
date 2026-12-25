//! What one tab of the window is.
//!
//! A screen owns its state, files, shortcuts, notifications and shutdown, and
//! never refers to another screen. The frame knows it only through [`Screen`].
//! To add a tab: create its folder, implement `Screen`, and add one line to the
//! list in `main.rs`.

use gpui::{AnyElement, AnyView, App, SharedString, Task, Window};
use gpui_kit_assets::IconName;

/// "1 Claude session is still working", and an optional warning such as
/// "Uncommitted changes will be lost."
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnfinishedWork {
    pub text: String,
    pub warning: Option<String>,
}

/// Implementations are cheap handles around entities. Every method must work
/// while the screen is hidden.
pub trait Screen: 'static {
    /// Saved in the configuration; never change it.
    fn id(&self) -> &'static str;
    fn title(&self) -> SharedString;
    fn icon(&self) -> IconName;
    /// Draws everything below the title bar, including its own sidebar and banners.
    fn view(&self) -> AnyView;
    /// Extra control at the start of the title bar.
    fn title_bar(&self, _window: &mut Window, _cx: &mut App) -> Option<AnyElement> {
        None
    }
    /// Take the focus when there is no earlier focus to restore.
    fn focus(&self, window: &mut Window, cx: &mut App);
    /// Each time it becomes the active tab.
    fn shown(&self, _window: &mut Window, _cx: &mut App) {}
    /// What quitting now would interrupt.
    fn unfinished_work(&self, _cx: &App) -> Vec<UnfinishedWork> {
        vec![]
    }
    /// Refuse new work and stop gracefully.
    fn shutdown(&self, cx: &mut App) -> Task<()>;
    /// Stop at once, without blocking.
    fn kill(&self, cx: &mut App);
    /// Save everything now, synchronously.
    fn flush(&self, cx: &mut App);
}
