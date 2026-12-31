//! The models the installed `claude` offers, read from its `initialize` answer.

use std::path::PathBuf;
use std::time::Duration;

use serde_json::Value;

use super::protocol::INIT_REQUEST_ID;
use super::{ClaudeError, ClaudeProcess, SessionArg, SpawnOptions, StopBudgets};
use crate::config::PermissionMode;
use crate::env::EnvMap;
use crate::ids::ClaudeSessionId;

/// Longer than a session's handshake: nothing waits on this but the menu.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelInfo {
    /// What `--model` takes. `default` stands for no flag.
    pub value: String,
    pub display_name: String,
    /// Empty when the model has no effort setting.
    pub effort_levels: Vec<String>,
    /// An earlier model the CLI keeps behind its main list.
    pub older: bool,
}

/// The models listed in an `initialize` response payload.
pub fn parse_models(payload: &Value) -> Vec<ModelInfo> {
    let Some(models) = payload["models"].as_array() else {
        return Vec::new();
    };
    models
        .iter()
        .filter_map(|m| {
            let value = m["value"].as_str()?.to_string();
            let display_name = m["displayName"].as_str().unwrap_or(&value).to_string();
            let effort_levels = m["supportedEffortLevels"]
                .as_array()
                .filter(|_| m["supportsEffort"].as_bool().unwrap_or(false))
                .map(|a| a.iter().filter_map(Value::as_str).map(String::from).collect())
                .unwrap_or_default();
            let older = m["overflow"].as_bool().unwrap_or(false);
            Some(ModelInfo { value, display_name, effort_levels, older })
        })
        .collect()
}

/// Ask `claude` for its models: handshake only, so no model is called and no
/// session is saved.
pub async fn fetch_models(
    claude_path: PathBuf,
    env: EnvMap,
    cwd: PathBuf,
) -> Result<Vec<ModelInfo>, ClaudeError> {
    let payload = initialize_payload(claude_path, env, cwd).await?;
    Ok(parse_models(&payload))
}

/// What a `claude` started in `cwd` answers to `initialize`; `Null` if it
/// answers nothing readable.
pub(super) async fn initialize_payload(
    claude_path: PathBuf,
    env: EnvMap,
    cwd: PathBuf,
) -> Result<Value, ClaudeError> {
    let (tap_tx, tap_rx) = smol::channel::unbounded();
    let mut opts = SpawnOptions::new(
        claude_path,
        cwd,
        env,
        PermissionMode::Manual,
        SessionArg::New(ClaudeSessionId::new()),
    );
    opts.handshake_timeout = HANDSHAKE_TIMEOUT;
    opts.raw_tap = Some(tap_tx);
    // Neither MCP servers nor a saved session are wanted for a listing.
    opts.extra_args = vec!["--no-session-persistence".into(), "--strict-mcp-config".into()];
    let (process, _events) = ClaudeProcess::spawn(opts).await?;
    let mut payload = Value::Null;
    // The answer was tapped before the handshake completed.
    while let Ok(line) = tap_rx.try_recv() {
        let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
        if v["response"]["request_id"] == INIT_REQUEST_ID {
            payload = v["response"]["response"].clone();
            break;
        }
    }
    process.stop(StopBudgets::single()).await;
    Ok(payload)
}
