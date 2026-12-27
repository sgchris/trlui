//! Typed identifiers: `proj_`/`wt_`/`sess_`/`db_`/`tab_` + ULID, and Claude's UUID v4.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::error::CoreError;

macro_rules! prefixed_id {
    ($name:ident, $prefix:literal) => {
        #[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(try_from = "String", into = "String")]
        pub struct $name(String);

        impl $name {
            pub const PREFIX: &'static str = $prefix;

            pub fn new() -> Self {
                Self(format!("{}{}", $prefix, ulid::Ulid::generate()))
            }

            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl Default for $name {
            fn default() -> Self {
                Self::new()
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }

        impl std::str::FromStr for $name {
            type Err = CoreError;
            fn from_str(s: &str) -> Result<Self, Self::Err> {
                let rest = s
                    .strip_prefix($prefix)
                    .ok_or_else(|| CoreError::InvalidId(s.to_string()))?;
                rest.parse::<ulid::Ulid>()
                    .map_err(|_| CoreError::InvalidId(s.to_string()))?;
                Ok(Self(s.to_string()))
            }
        }

        impl TryFrom<String> for $name {
            type Error = CoreError;
            fn try_from(s: String) -> Result<Self, Self::Error> {
                s.parse()
            }
        }

        impl From<$name> for String {
            fn from(id: $name) -> String {
                id.0
            }
        }
    };
}

prefixed_id!(ProjectId, "proj_");
prefixed_id!(WorktreeId, "wt_");
prefixed_id!(SessionId, "sess_");
prefixed_id!(ConnectionId, "db_");
prefixed_id!(TabId, "tab_");

impl TabId {
    /// The tab a connection's one query text moves to on upgrade: the same
    /// ULID, so it is found again after an interrupted upgrade.
    pub fn from_connection(id: &ConnectionId) -> TabId {
        let ulid = &id.as_str()[ConnectionId::PREFIX.len()..];
        Self(format!("{}{ulid}", Self::PREFIX))
    }
}

/// Claude Code's session UUID (v4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ClaudeSessionId(pub uuid::Uuid);

impl ClaudeSessionId {
    pub fn new() -> Self {
        Self(uuid::Uuid::new_v4())
    }
}

impl Default for ClaudeSessionId {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Display for ClaudeSessionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefixes_and_roundtrip() {
        let p = ProjectId::new();
        assert!(p.as_str().starts_with("proj_"));
        assert!(WorktreeId::new().as_str().starts_with("wt_"));
        assert!(SessionId::new().as_str().starts_with("sess_"));
        let json = serde_json::to_string(&p).unwrap();
        let back: ProjectId = serde_json::from_str(&json).unwrap();
        assert_eq!(p, back);
    }

    #[test]
    fn connection_id_round_trips() {
        let id = ConnectionId::new();
        assert!(id.as_str().starts_with("db_"));
        assert_eq!(id.as_str().parse::<ConnectionId>().unwrap(), id);
    }

    #[test]
    fn a_tab_id_from_a_connection_keeps_its_ulid() {
        let id = ConnectionId::new();
        let tab = TabId::from_connection(&id);
        assert_eq!(tab.as_str(), id.as_str().replacen("db_", "tab_", 1));
        assert_eq!(tab.as_str().parse::<TabId>().unwrap(), tab);
    }

    #[test]
    fn rejects_bad_ids() {
        assert!("wt_nonsense".parse::<WorktreeId>().is_err());
        assert!(format!("proj_{}", ulid::Ulid::generate()).parse::<WorktreeId>().is_err());
    }

    #[test]
    fn claude_id_is_v4() {
        assert_eq!(ClaudeSessionId::new().0.get_version_num(), 4);
    }
}
