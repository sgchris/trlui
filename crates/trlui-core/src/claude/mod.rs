//! Claude Code subprocess runtime: stream-json protocol, lifecycle, shutdown.

pub mod commands;
pub mod hints;
pub mod models;
pub mod process;
pub mod protocol;
pub mod ring_buffer;
pub mod shutdown;
pub mod title;

use std::time::Duration;

pub use commands::{SlashCommand, fetch_commands};
pub use hints::{ActionHint, FailureHint, classify_failure_hints};
pub use models::{ModelInfo, fetch_models};
pub use process::{ClaudeProcess, SessionArg, SpawnOptions};
pub use protocol::{Incoming, StatsMode, TurnResult, TurnStatsAccumulator, TurnUsage};
pub use shutdown::{StopOutcome, StopStage};
pub use title::extract_auto_title;

/// Why the process is going away; set before stdin is closed or a signal sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExitIntent {
    /// Nobody asked for the exit.
    None,
    /// The idle timeout closed stdin (Spec §6.1).
    IdleTimeout,
    /// Trlui stopped the process (Stop, archive, quit, ...).
    Stop,
}

/// Time allowed for each stage of stopping a process (Spec §11.1, Plan §3.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StopBudgets {
    pub interrupt: Duration,
    pub eof: Duration,
    pub sigterm: Duration,
}

impl StopBudgets {
    /// Archive, remove project, delete worktree.
    pub fn single() -> Self {
        Self {
            interrupt: Duration::from_secs(5),
            eof: Duration::from_secs(3),
            sigterm: Duration::from_secs(2),
        }
    }

    /// App quit: all processes in parallel under a 6 s total cap.
    pub fn quit() -> Self {
        Self {
            interrupt: Duration::from_millis(2500),
            eof: Duration::from_millis(1500),
            sigterm: Duration::from_millis(1500),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExitInfo {
    pub code: Option<i32>,
    pub success: bool,
    pub intent: ExitIntent,
    /// A turn was in flight when the process went away.
    pub turn_was_running: bool,
    /// Last 4 KB of stderr.
    pub stderr_tail: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ClaudeEvent {
    Message(Incoming),
    /// Always the last event of a process.
    Exited(ExitInfo),
}

#[derive(Debug, thiserror::Error)]
pub enum ClaudeError {
    #[error("failed to spawn claude: {0}")]
    Spawn(#[source] std::io::Error),
    #[error("claude did not answer the initialize handshake within {0:?}")]
    HandshakeTimeout(Duration),
    #[error("claude exited before completing the handshake")]
    ExitedEarly { stderr_tail: String },
    #[error("claude process is not accepting input")]
    NotRunning,
}

impl ClaudeError {
    pub fn stderr_tail(&self) -> Option<&str> {
        match self {
            Self::ExitedEarly { stderr_tail } => Some(stderr_tail),
            _ => None,
        }
    }
}
