//! What the chat needs to run `claude`, given by the window.

use std::path::PathBuf;

use gpui::{App, Subscription};
use trlui_core::claude::ModelInfo;
use trlui_core::env::{EnvMap, ToolCheck};

#[derive(Debug, Clone)]
pub struct ClaudeAccess {
    pub claude_path: PathBuf,
    pub env: EnvMap,
    pub check: ToolCheck,
    pub idle_minutes: u32,
}

pub trait ClaudeHost: 'static {
    /// How to run `claude`, or why it can't be run yet.
    fn access(&self, cx: &App) -> Result<ClaudeAccess, String>;
    /// What `claude` offers; empty until [`ClaudeHost::load_models`] answers.
    fn models(&self, cx: &App) -> Vec<ModelInfo>;
    fn load_models(&self, cx: &mut App);
    /// Call `on_change` whenever one of the above may answer differently.
    fn observe(&self, on_change: Box<dyn Fn(&mut App)>, cx: &mut App) -> Subscription;
}
