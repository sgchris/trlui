//! The slash commands and skills `claude` offers, read from its `initialize`
//! answer.

use std::path::PathBuf;

use serde_json::Value;

use super::ClaudeError;
use super::models::initialize_payload;
use crate::env::EnvMap;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlashCommand {
    /// Typed after the `/`.
    pub name: String,
    pub description: String,
    /// Empty when it takes no argument.
    pub argument_hint: String,
    pub aliases: Vec<String>,
}

/// Built-ins that need a terminal, or that Trlui's own controls replace.
const TERMINAL_ONLY: &[&str] = &[
    "agents",
    "auto-mode-setup",
    "clear",
    "color",
    "config",
    "effort",
    "extra-usage",
    "fast",
    "focus",
    "heapdump",
    "import",
    "mcp",
    "model",
    "output-style",
    "rename",
    "usage-credits",
    "workflow-launch-exec",
];

/// The commands in an `initialize` response payload that work in a chat, by name.
pub fn parse_commands(payload: &Value) -> Vec<SlashCommand> {
    let Some(commands) = payload["commands"].as_array() else {
        return Vec::new();
    };
    let text = |v: &Value| v.as_str().unwrap_or_default().to_string();
    let mut listed: Vec<SlashCommand> = commands
        .iter()
        .filter_map(|c| {
            let name = c["name"].as_str()?;
            // A skill of the user's may carry a built-in's name.
            let hidden = c["builtin"].as_bool().unwrap_or(false)
                && (name.starts_with("__") || TERMINAL_ONLY.contains(&name));
            (!hidden).then(|| SlashCommand {
                name: name.to_string(),
                description: text(&c["description"]),
                argument_hint: text(&c["argumentHint"]),
                aliases: c["aliases"]
                    .as_array()
                    .map(|a| a.iter().map(text).collect())
                    .unwrap_or_default(),
            })
        })
        .collect();
    listed.sort_by(|a, b| a.name.cmp(&b.name));
    listed
}

/// Those that fit `query`, best first: the name, an alias or the part after the
/// plugin beginning with it, then the name holding it.
pub fn matching<'a>(commands: &'a [SlashCommand], query: &str) -> Vec<&'a SlashCommand> {
    let query = query.to_lowercase();
    let class = |c: &SlashCommand| {
        let starts = |s: &str| s.to_lowercase().starts_with(&query);
        let name = c.name.to_lowercase();
        if starts(&c.name) {
            Some(0)
        } else if c.aliases.iter().any(|a| starts(a))
            || c.name.rsplit(':').next().is_some_and(starts)
        {
            Some(1)
        } else {
            name.contains(&query).then_some(2)
        }
    };
    let mut found: Vec<(u8, &SlashCommand)> = commands
        .iter()
        .filter_map(|c| Some((class(c)?, c)))
        .collect();
    // Stable: by name within a class.
    found.sort_by_key(|(class, _)| *class);
    found.into_iter().map(|(_, c)| c).collect()
}

/// Ask `claude` what it offers in `cwd`, which decides the project's skills:
/// handshake only, so no model is called and no session is saved.
pub async fn fetch_commands(
    claude_path: PathBuf,
    env: EnvMap,
    cwd: PathBuf,
) -> Result<Vec<SlashCommand>, ClaudeError> {
    let payload = initialize_payload(claude_path, env, cwd).await?;
    Ok(parse_commands(&payload))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn listed() -> Vec<SlashCommand> {
        parse_commands(&json!({"commands": [
            {"name": "compact", "description": "Free up context", "argumentHint": "<notes>", "builtin": true},
            {"name": "superpowers:brainstorming", "description": "Think", "argumentHint": "", "aliases": ["brainstorming"]},
            {"name": "my-brand", "description": "Voice", "argumentHint": ""},
            {"name": "clear", "description": "Empty context", "argumentHint": "", "builtin": true},
            {"name": "__remote-workflow", "description": "", "argumentHint": "", "builtin": true},
            {"name": "config", "description": "A skill of the user's", "argumentHint": ""},
            {"description": "no name"},
        ]}))
    }

    fn names<'a>(found: impl IntoIterator<Item = &'a SlashCommand>) -> Vec<&'a str> {
        found.into_iter().map(|c| c.name.as_str()).collect()
    }

    #[test]
    fn terminal_only_commands_are_left_out() {
        let commands = listed();
        assert_eq!(
            names(&commands),
            ["compact", "config", "my-brand", "superpowers:brainstorming"]
        );
        assert_eq!(commands[0].argument_hint, "<notes>");
        assert!(parse_commands(&json!({})).is_empty());
    }

    #[test]
    fn a_name_beginning_as_typed_comes_first() {
        let commands = listed();
        let found = |query| names(matching(&commands, query));
        assert_eq!(found(""), names(&commands));
        assert_eq!(found("co"), ["compact", "config"]);
        // An alias, or the part after the plugin's name.
        assert_eq!(found("Brain"), ["superpowers:brainstorming"]);
        // Then anything holding the letters.
        assert_eq!(found("bra"), ["superpowers:brainstorming", "my-brand"]);
        assert!(found("zzz").is_empty());
    }
}
