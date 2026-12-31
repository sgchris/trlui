//! Display transcript records (`sessions/<id>.jsonl`, Spec §10.2).

pub mod search;
pub mod store;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

pub use crate::claude::protocol::Usage;
pub use store::{
    MAX_TOOL_RESULT_BYTES, TranscriptLoad, TranscriptWriter, read_transcript, truncate_tool_result,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    Allow,
    Deny,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DividerKind {
    Interrupted,
    Resumed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnStatus {
    Ok,
    Error,
    Interrupted,
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// One record, tagged by `t`. `ts` lives on [`TimedRecord`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum TranscriptRecord {
    User {
        text: String,
    },
    Assistant {
        message_id: String,
        text: String,
        /// Set for subagent text, so it nests under its `Task` card on reload.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        parent_tool_use_id: Option<String>,
    },
    ToolUse {
        id: String,
        name: String,
        input: serde_json::Value,
        #[serde(default)]
        parent_tool_use_id: Option<String>,
    },
    ToolResult {
        tool_use_id: String,
        content: String,
        #[serde(default)]
        is_error: bool,
        #[serde(default, skip_serializing_if = "is_false")]
        truncated: bool,
    },
    Permission {
        request_id: String,
        tool_name: String,
        decision: Decision,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        answers: Option<serde_json::Value>,
    },
    Divider {
        kind: DividerKind,
    },
    TurnEnd {
        status: TurnStatus,
        #[serde(default)]
        duration_ms: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        usage: Option<Usage>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cost_usd: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
}

impl TranscriptRecord {
    /// Build a `tool_result`, truncating `content` to the 64 KB limit.
    pub fn tool_result(tool_use_id: impl Into<String>, content: String, is_error: bool) -> Self {
        let (content, truncated) = truncate_tool_result(content);
        Self::ToolResult {
            tool_use_id: tool_use_id.into(),
            content,
            is_error,
            truncated,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TimedRecord {
    pub ts: DateTime<Utc>,
    #[serde(flatten)]
    pub record: TranscriptRecord,
}

impl TimedRecord {
    pub fn now(record: TranscriptRecord) -> Self {
        Self {
            ts: Utc::now(),
            record,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn assistant_without_parent_field_still_parses() {
        let line = r#"{"t":"assistant","ts":"2026-01-01T00:00:00Z","message_id":"m","text":"x"}"#;
        let r: TimedRecord = serde_json::from_str(line).unwrap();
        assert!(matches!(
            r.record,
            TranscriptRecord::Assistant { parent_tool_use_id: None, .. }
        ));
    }
}
