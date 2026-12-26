//! `config.json` schema (version 1). Branch names and runtime session status
//! are never stored.

pub mod store;

use std::path::PathBuf;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

pub use store::{ConfigLoadError, ConfigSaveError, ConfigStore, LoadOutcome};

use crate::ids::{ClaudeSessionId, ProjectId, SessionId, WorktreeId};

pub const SUPPORTED_CONFIG_VERSION: u32 = 1;

fn current_version() -> u32 {
    SUPPORTED_CONFIG_VERSION
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    #[serde(default = "current_version")]
    pub version: u32,
    pub ui: UiConfig,
    pub defaults: DefaultsConfig,
    pub projects: Vec<Project>,
    pub workspace: WorkspaceState,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            version: SUPPORTED_CONFIG_VERSION,
            ui: UiConfig::default(),
            defaults: DefaultsConfig::default(),
            projects: Vec::new(),
            workspace: WorkspaceState::default(),
        }
    }
}

/// What was on screen, restored on the next start.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct WorkspaceState {
    pub selected: Option<SavedSelection>,
    pub target: Option<(ProjectId, WorktreeId)>,
    pub collapsed: Vec<ProjectId>,
    pub terminals: Vec<SavedTerminal>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SavedSelection {
    Session(SessionId),
    /// Position in `WorkspaceState::terminals`.
    Terminal(usize),
}

/// A terminal row; the next start opens a fresh shell in `cwd`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SavedTerminal {
    pub project: ProjectId,
    pub worktree: WorktreeId,
    pub title: String,
    pub index: u32,
    pub cwd: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UiConfig {
    pub sidebar_width: f32,
    pub sidebar_visible: bool,
    pub composer_height: f32,
    pub window_bounds: Option<WindowBounds>,
    pub show_cost_estimate: bool,
    /// Id of the window tab shown last.
    pub active_tab: String,
}

impl Default for UiConfig {
    fn default() -> Self {
        Self {
            sidebar_width: 280.0,
            sidebar_visible: true,
            composer_height: 96.0,
            window_bounds: None,
            show_cost_estimate: false,
            active_tab: "sessions".into(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct WindowBounds {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum PermissionMode {
    #[default]
    #[serde(rename = "bypassPermissions")]
    BypassPermissions,
    #[serde(rename = "acceptEdits")]
    AcceptEdits,
    #[serde(rename = "auto")]
    Auto,
    #[serde(rename = "manual")]
    Manual,
    #[serde(rename = "dontAsk")]
    DontAsk,
    #[serde(rename = "plan")]
    Plan,
}

impl PermissionMode {
    /// Value passed to `claude --permission-mode`.
    pub fn as_cli_arg(&self) -> &'static str {
        match self {
            Self::BypassPermissions => "bypassPermissions",
            Self::AcceptEdits => "acceptEdits",
            Self::Auto => "auto",
            Self::Manual => "manual",
            Self::DontAsk => "dontAsk",
            Self::Plan => "plan",
        }
    }
}

/// The mode picked for a session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionMode {
    /// Claude's plan mode.
    Plan,
    /// Work without asking: `defaults.permission_mode`.
    Auto,
}

/// Model, effort and mode of a session. `None` leaves the choice to Claude
/// (model, effort) or to `defaults.permission_mode` (mode).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SessionSettings {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mode: Option<SessionMode>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DefaultsConfig {
    pub branch_user_prefix: Option<String>,
    pub permission_mode: PermissionMode,
    pub claude_idle_timeout_minutes: u32,
    pub claude_path: Option<PathBuf>,
    pub git_path: Option<PathBuf>,
}

impl DefaultsConfig {
    /// The mode a session is in, given what was picked for it.
    pub fn session_mode(&self, picked: Option<SessionMode>) -> SessionMode {
        picked.unwrap_or(match self.permission_mode {
            PermissionMode::Plan => SessionMode::Plan,
            _ => SessionMode::Auto,
        })
    }

    /// What `Auto` stands for, and what an approved plan switches to.
    pub fn auto_mode(&self) -> PermissionMode {
        match self.permission_mode {
            PermissionMode::Plan => PermissionMode::BypassPermissions,
            other => other,
        }
    }

    pub fn cli_mode(&self, picked: Option<SessionMode>) -> PermissionMode {
        match self.session_mode(picked) {
            SessionMode::Plan => PermissionMode::Plan,
            SessionMode::Auto => self.auto_mode(),
        }
    }
}

impl Default for DefaultsConfig {
    fn default() -> Self {
        Self {
            branch_user_prefix: None,
            permission_mode: PermissionMode::BypassPermissions,
            claude_idle_timeout_minutes: 30,
            claude_path: None,
            git_path: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Project {
    pub id: ProjectId,
    pub name: String,
    pub root_path: PathBuf,
    #[serde(default)]
    pub base_remote: Option<String>,
    #[serde(default)]
    pub default_branch: Option<String>,
    #[serde(default)]
    pub worktrees: Vec<Worktree>,
    /// The last settings picked in any session here; new sessions copy them.
    #[serde(default)]
    pub last_settings: SessionSettings,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Worktree {
    pub id: WorktreeId,
    pub path: PathBuf,
    #[serde(default)]
    pub is_main: bool,
    #[serde(default)]
    pub created_by_trlui: bool,
    #[serde(default)]
    pub owns_branch: bool,
    #[serde(default)]
    pub show_archived: bool,
    /// Folded in the sidebar.
    #[serde(default)]
    pub collapsed: bool,
    #[serde(default)]
    pub sessions: Vec<Session>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Session {
    pub id: SessionId,
    pub claude_session_id: ClaudeSessionId,
    #[serde(default)]
    pub claude_session_started: bool,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub title_is_custom: bool,
    #[serde(default)]
    pub archived: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    #[serde(default)]
    pub stats: SessionStats,
    /// Composer text not yet sent.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub draft: String,
    #[serde(default)]
    pub settings: SessionSettings,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SessionStats {
    pub turns: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_creation_tokens: u64,
    pub turn_duration_ms: u64,
    pub cost_usd_estimate: f64,
    pub last_model: Option<String>,
}
