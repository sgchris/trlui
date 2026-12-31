//! One Claude conversation, for any screen: the process, its transcript and the
//! model of what it shows. Knows nothing about projects or databases.

pub mod quit;
pub mod session_entity;
pub mod session_model;

pub use session_entity::{LaunchSettings, SessionEntity, SessionEvent, SpawnContext};

/// The entry of `claude`'s model list that means: pass no `--model`.
pub const DEFAULT_MODEL: &str = "default";

/// The flags for a picked model and effort: an effort the listed model cannot
/// take is left out.
pub fn launch_settings(
    model: Option<&str>,
    effort: Option<&str>,
    models: &[trlui_core::claude::ModelInfo],
    permission_mode: trlui_core::config::PermissionMode,
) -> LaunchSettings {
    let model = model.filter(|m| *m != DEFAULT_MODEL);
    let listed = models.iter().find(|m| m.value == model.unwrap_or(DEFAULT_MODEL));
    let effort = effort.filter(|e| listed.is_none_or(|m| m.effort_levels.iter().any(|l| l == e)));
    LaunchSettings {
        model: model.map(String::from),
        effort: effort.map(String::from),
        permission_mode,
    }
}
