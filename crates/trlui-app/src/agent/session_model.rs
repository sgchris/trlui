//! Pure display model for a Claude session transcript, plus small reducers
//! used by `SessionEntity`. Nothing here touches GPUI.

use std::collections::{HashMap, HashSet};

use serde_json::Value;
use trlui_core::claude::{ExitInfo, ExitIntent, TurnResult, TurnUsage};
use trlui_core::config::SessionStats;
use trlui_core::transcript::{Decision, DividerKind, TranscriptRecord, TurnStatus};

#[derive(Debug, Clone, PartialEq)]
pub enum Item {
    User { text: String },
    Assistant { message_id: String, text: String, streaming: bool },
    /// Key into [`TranscriptModel::tools`].
    Tool { id: String },
    Prompt(PromptCard),
    Error(ErrorCard),
    Divider(DividerKind),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Child {
    Assistant { message_id: String, text: String, streaming: bool },
    Tool { id: String },
}

#[derive(Debug, Clone, PartialEq)]
pub struct ToolCard {
    pub id: String,
    pub name: String,
    pub input: Value,
    pub parent: Option<String>,
    pub result: Option<ToolOutput>,
    pub children: Vec<Child>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ToolOutput {
    pub content: String,
    pub is_error: bool,
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PromptCard {
    pub request_id: String,
    pub tool_name: String,
    pub input: Value,
    pub resolved: Option<(Decision, Option<Value>)>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ErrorCard {
    pub text: String,
    /// Empty after a reload (stderr is not persisted).
    pub stderr_tail: String,
}

/// Rows `start..end` holding `count` consecutive top-level `Read` calls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReadRun {
    pub start: usize,
    pub end: usize,
    pub count: usize,
}

/// What changed in the top-level row list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListChange {
    None,
    /// `n` rows were appended at the end.
    Appended(usize),
    Updated(usize),
    Removed(usize),
    Reset,
}

#[derive(Debug, Default)]
pub struct TranscriptModel {
    pub items: Vec<Item>,
    pub tools: HashMap<String, ToolCard>,
    msg_rows: HashMap<String, usize>,
    tool_rows: HashMap<String, usize>,
    last_turn: Option<TurnStatus>,
}

impl TranscriptModel {
    pub fn from_records(records: &[TranscriptRecord]) -> Self {
        let mut m = Self::default();
        for r in records {
            m.apply(r);
        }
        m
    }

    fn push(&mut self, item: Item) -> ListChange {
        let row = self.items.len();
        match &item {
            Item::Assistant { message_id, .. } => {
                self.msg_rows.insert(message_id.clone(), row);
            }
            Item::Tool { id } => {
                self.tool_rows.insert(id.clone(), row);
            }
            _ => {}
        }
        self.items.push(item);
        ListChange::Appended(1)
    }

    fn reindex(&mut self) {
        self.msg_rows.clear();
        self.tool_rows.clear();
        for (i, item) in self.items.iter().enumerate() {
            match item {
                Item::Assistant { message_id, .. } => {
                    self.msg_rows.insert(message_id.clone(), i);
                }
                Item::Tool { id } => {
                    self.tool_rows.insert(id.clone(), i);
                }
                _ => {}
            }
        }
    }

    fn is_read_row(&self, ix: usize) -> bool {
        matches!(self.items.get(ix), Some(Item::Tool { id })
            if self.tools.get(id).is_some_and(|t| t.name == "Read"))
    }

    /// An assistant row with no text draws nothing, so it does not split a run.
    fn is_run_member(&self, ix: usize) -> bool {
        self.is_read_row(ix)
            || matches!(self.items.get(ix), Some(Item::Assistant { text, .. }) if text.is_empty())
    }

    /// The group of two or more reads that row `ix` belongs to.
    pub fn read_run(&self, ix: usize) -> Option<ReadRun> {
        if !self.is_run_member(ix) {
            return None;
        }
        let mut lo = ix;
        while lo > 0 && self.is_run_member(lo - 1) {
            lo -= 1;
        }
        let mut hi = ix;
        while self.is_run_member(hi + 1) {
            hi += 1;
        }
        let reads = || (lo..=hi).filter(|&i| self.is_read_row(i));
        let start = reads().next()?;
        let end = (lo..=hi).rev().find(|&i| self.is_read_row(i))? + 1;
        let count = reads().count();
        (count >= 2 && (start..end).contains(&ix)).then_some(ReadRun { start, end, count })
    }

    /// Key to open a group that just formed (two reads) around a read the user
    /// had open, so the output stays on screen.
    pub fn inherited_group_key(&self, ix: usize, expanded: &HashSet<String>) -> Option<String> {
        let run = self.read_run(ix).filter(|r| r.count == 2)?;
        match self.items.get(run.start) {
            Some(Item::Tool { id }) if expanded.contains(id) => Some(format!("reads-{id}")),
            _ => None,
        }
    }

    /// Top-level row holding the card (walks parents).
    pub fn row_of_tool(&self, id: &str) -> Option<usize> {
        let mut cur = self.tools.get(id)?;
        while let Some(p) = cur.parent.as_deref().and_then(|p| self.tools.get(p)) {
            cur = p;
        }
        self.tool_rows.get(&cur.id).copied()
    }

    fn known_parent(&self, parent: Option<&str>) -> Option<String> {
        parent.filter(|p| self.tools.contains_key(*p)).map(str::to_string)
    }

    /// How the latest turn ended; `None` before any turn or while one is open.
    pub fn last_turn(&self) -> Option<TurnStatus> {
        self.last_turn
    }

    pub fn apply(&mut self, r: &TranscriptRecord) -> ListChange {
        match r {
            TranscriptRecord::User { .. } => self.last_turn = None,
            TranscriptRecord::TurnEnd { status, .. } => self.last_turn = Some(*status),
            TranscriptRecord::Divider { kind: DividerKind::Interrupted } => {
                self.last_turn = Some(TurnStatus::Interrupted)
            }
            _ => {}
        }
        match r {
            TranscriptRecord::User { text } => self.push(Item::User { text: text.clone() }),
            TranscriptRecord::Assistant { message_id, text, parent_tool_use_id } => {
                self.apply_assistant(message_id, text, parent_tool_use_id.as_deref())
            }
            TranscriptRecord::ToolUse { id, name, input, parent_tool_use_id } => {
                if self.tools.contains_key(id) {
                    return ListChange::None;
                }
                let parent = self.known_parent(parent_tool_use_id.as_deref());
                self.tools.insert(
                    id.clone(),
                    ToolCard {
                        id: id.clone(),
                        name: name.clone(),
                        input: input.clone(),
                        parent: parent.clone(),
                        result: None,
                        children: Vec::new(),
                    },
                );
                match parent {
                    None => self.push(Item::Tool { id: id.clone() }),
                    Some(p) => {
                        if let Some(card) = self.tools.get_mut(&p) {
                            card.children.push(Child::Tool { id: id.clone() });
                        }
                        self.row_of_tool(&p).map_or(ListChange::None, ListChange::Updated)
                    }
                }
            }
            TranscriptRecord::ToolResult { tool_use_id, content, is_error, truncated } => {
                match self.tools.get_mut(tool_use_id) {
                    Some(card) => {
                        card.result = Some(ToolOutput {
                            content: content.clone(),
                            is_error: *is_error,
                            truncated: *truncated,
                        });
                        self.row_of_tool(tool_use_id).map_or(ListChange::None, ListChange::Updated)
                    }
                    None => {
                        tracing::debug!("tool_result for unknown tool_use_id {tool_use_id}");
                        ListChange::None
                    }
                }
            }
            TranscriptRecord::Permission { request_id, tool_name, decision, answers } => {
                let pos = self.items.iter().position(|i| {
                    matches!(i, Item::Prompt(c) if c.request_id == *request_id && c.resolved.is_none())
                });
                match pos {
                    Some(row) => {
                        if let Item::Prompt(c) = &mut self.items[row] {
                            c.resolved = Some((*decision, answers.clone()));
                        }
                        ListChange::Updated(row)
                    }
                    None => self.push(Item::Prompt(PromptCard {
                        request_id: request_id.clone(),
                        tool_name: tool_name.clone(),
                        input: Value::Null,
                        resolved: Some((*decision, answers.clone())),
                    })),
                }
            }
            TranscriptRecord::Divider { kind } => self.push(Item::Divider(*kind)),
            TranscriptRecord::TurnEnd { status: TurnStatus::Error, error, .. } => {
                self.push(Item::Error(ErrorCard {
                    text: error.clone().unwrap_or_default(),
                    stderr_tail: String::new(),
                }))
            }
            TranscriptRecord::TurnEnd { .. } => ListChange::None,
        }
    }

    fn apply_assistant(&mut self, message_id: &str, text: &str, parent: Option<&str>) -> ListChange {
        let parent = self.known_parent(parent);
        let merge = |cur: &mut String, streaming: &mut bool| -> bool {
            if *streaming {
                if !text.is_empty() {
                    *cur = text.to_string();
                }
                *streaming = false;
                true
            } else if text.is_empty() {
                false
            } else {
                if !cur.is_empty() {
                    cur.push_str("\n\n");
                }
                cur.push_str(text);
                true
            }
        };
        match parent {
            None => {
                if let Some(&row) = self.msg_rows.get(message_id)
                    && let Item::Assistant { text: cur, streaming, .. } = &mut self.items[row] {
                        return if merge(cur, streaming) {
                            ListChange::Updated(row)
                        } else {
                            ListChange::None
                        };
                    }
                if text.is_empty() {
                    return ListChange::None;
                }
                self.push(Item::Assistant {
                    message_id: message_id.to_string(),
                    text: text.to_string(),
                    streaming: false,
                })
            }
            Some(p) => {
                let Some(card) = self.tools.get_mut(&p) else {
                    return ListChange::None;
                };
                let existing = card.children.iter_mut().find_map(|c| match c {
                    Child::Assistant { message_id: id, text, streaming } if id == message_id => {
                        Some((text, streaming))
                    }
                    _ => None,
                });
                let changed = match existing {
                    Some((cur, streaming)) => merge(cur, streaming),
                    None if text.is_empty() => false,
                    None => {
                        card.children.push(Child::Assistant {
                            message_id: message_id.to_string(),
                            text: text.to_string(),
                            streaming: false,
                        });
                        true
                    }
                };
                if changed {
                    self.row_of_tool(&p).map_or(ListChange::None, ListChange::Updated)
                } else {
                    ListChange::None
                }
            }
        }
    }

    pub fn stream_start(&mut self, message_id: &str, parent: Option<&str>) -> ListChange {
        if message_id.is_empty() {
            return ListChange::None;
        }
        match self.known_parent(parent) {
            None => {
                if self.msg_rows.contains_key(message_id) {
                    return ListChange::None;
                }
                self.push(Item::Assistant {
                    message_id: message_id.to_string(),
                    text: String::new(),
                    streaming: true,
                })
            }
            Some(p) => {
                let Some(card) = self.tools.get_mut(&p) else {
                    return ListChange::None;
                };
                if card.children.iter().any(
                    |c| matches!(c, Child::Assistant { message_id: id, .. } if id == message_id),
                ) {
                    return ListChange::None;
                }
                card.children.push(Child::Assistant {
                    message_id: message_id.to_string(),
                    text: String::new(),
                    streaming: true,
                });
                self.row_of_tool(&p).map_or(ListChange::None, ListChange::Updated)
            }
        }
    }

    pub fn stream_delta(&mut self, text: &str, parent: Option<&str>) -> ListChange {
        match self.known_parent(parent) {
            None => {
                let found = self.items.iter().enumerate().rev().find_map(|(i, it)| match it {
                    Item::Assistant { streaming: true, .. } => Some(i),
                    _ => None,
                });
                match found {
                    Some(row) => {
                        if let Item::Assistant { text: cur, .. } = &mut self.items[row] {
                            cur.push_str(text);
                        }
                        ListChange::Updated(row)
                    }
                    None => ListChange::None,
                }
            }
            Some(p) => {
                let Some(card) = self.tools.get_mut(&p) else {
                    return ListChange::None;
                };
                let target = card.children.iter_mut().rev().find_map(|c| match c {
                    Child::Assistant { text, streaming: true, .. } => Some(text),
                    _ => None,
                });
                match target {
                    Some(cur) => {
                        cur.push_str(text);
                        self.row_of_tool(&p).map_or(ListChange::None, ListChange::Updated)
                    }
                    None => ListChange::None,
                }
            }
        }
    }

    pub fn push_prompt(&mut self, card: PromptCard) -> ListChange {
        self.push(Item::Prompt(card))
    }

    pub fn cancel_prompt(&mut self, request_id: &str) -> ListChange {
        let pos = self.items.iter().position(|i| {
            matches!(i, Item::Prompt(c) if c.request_id == request_id && c.resolved.is_none())
        });
        match pos {
            Some(row) => {
                self.items.remove(row);
                self.reindex();
                ListChange::Removed(row)
            }
            None => ListChange::None,
        }
    }

    pub fn pending_prompts(&self) -> usize {
        self.items
            .iter()
            .filter(|i| matches!(i, Item::Prompt(c) if c.resolved.is_none()))
            .count()
    }

    pub fn pending_prompt_ids(&self) -> Vec<(String, String)> {
        self.items
            .iter()
            .filter_map(|i| match i {
                Item::Prompt(c) if c.resolved.is_none() => {
                    Some((c.request_id.clone(), c.tool_name.clone()))
                }
                _ => None,
            })
            .collect()
    }

    pub fn attach_stderr_to_last_error(&mut self, stderr: &str) -> ListChange {
        let found = self.items.iter().rposition(|i| matches!(i, Item::Error(_)));
        match found {
            Some(row) => {
                if let Item::Error(e) = &mut self.items[row] {
                    e.stderr_tail = stderr.to_string();
                }
                ListChange::Updated(row)
            }
            None => ListChange::None,
        }
    }

    pub fn user_count(&self) -> usize {
        self.items.iter().filter(|i| matches!(i, Item::User { .. })).count()
    }
}

// ------------------------------------------------------------------ reducers

pub fn turn_end_status(result: &TurnResult, stopping: bool) -> TurnStatus {
    if stopping {
        TurnStatus::Interrupted
    } else if result.is_error {
        TurnStatus::Error
    } else {
        TurnStatus::Ok
    }
}

pub fn result_error_text(result: &TurnResult) -> String {
    match result.result.as_deref() {
        Some(t) if !t.is_empty() => t.to_string(),
        _ => format!(
            "Claude reported an error ({}).",
            result.subtype.as_deref().unwrap_or("unknown")
        ),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExitOutcome {
    StayIdle,
    Interrupted,
    Error(String),
}

pub fn exit_outcome(info: &ExitInfo, stopping: bool) -> ExitOutcome {
    if stopping {
        return if info.turn_was_running {
            ExitOutcome::Interrupted
        } else {
            ExitOutcome::StayIdle
        };
    }
    if info.intent == ExitIntent::IdleTimeout || !info.turn_was_running {
        return ExitOutcome::StayIdle;
    }
    ExitOutcome::Error(match info.code {
        Some(n) => format!("Claude exited unexpectedly (exit code {n})."),
        None => "Claude exited unexpectedly.".to_string(),
    })
}

pub fn apply_turn_stats(s: &mut SessionStats, u: &TurnUsage, duration_ms: u64, count_usage: bool) {
    s.turns += 1;
    s.turn_duration_ms += duration_ms;
    if count_usage {
        s.input_tokens += u.usage.input_tokens;
        s.output_tokens += u.usage.output_tokens;
        s.cache_read_tokens += u.usage.cache_read_input_tokens;
        s.cache_creation_tokens += u.usage.cache_creation_input_tokens;
        s.cost_usd_estimate += u.cost_usd;
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpawnPhase {
    NotRunning,
    Spawning { prompt: Option<String>, cancelled: bool },
    Live,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpawnedAction {
    SendPrompt(String),
    StopProcess,
    Nothing,
}

impl SpawnPhase {
    /// `true` when a spawn was in flight and is now cancelled.
    pub fn on_stop(&mut self) -> bool {
        match self {
            Self::Spawning { prompt, cancelled } => {
                *prompt = None;
                *cancelled = true;
                true
            }
            _ => false,
        }
    }

    pub fn on_spawned(&mut self) -> SpawnedAction {
        match std::mem::replace(self, Self::Live) {
            Self::Spawning { cancelled: true, .. } => {
                *self = Self::NotRunning;
                SpawnedAction::StopProcess
            }
            Self::Spawning { prompt: Some(p), .. } => SpawnedAction::SendPrompt(p),
            _ => SpawnedAction::Nothing,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Question {
    pub question: String,
    pub header: Option<String>,
    pub multi_select: bool,
    pub options: Vec<QOption>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct QOption {
    pub label: String,
    pub description: Option<String>,
}

pub fn parse_questions(input: &Value) -> Vec<Question> {
    let Some(arr) = input.get("questions").and_then(Value::as_array) else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|q| {
            let question = q.get("question")?.as_str()?.to_string();
            let options = q
                .get("options")?
                .as_array()?
                .iter()
                .filter_map(|o| {
                    Some(QOption {
                        label: o.get("label")?.as_str()?.to_string(),
                        description: o
                            .get("description")
                            .and_then(Value::as_str)
                            .map(str::to_string),
                    })
                })
                .collect();
            Some(Question {
                question,
                header: q.get("header").and_then(Value::as_str).map(str::to_string),
                multi_select: q.get("multiSelect").and_then(Value::as_bool).unwrap_or(false),
                options,
            })
        })
        .collect()
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Answer {
    pub selected: Vec<usize>,
    pub other: String,
}

pub fn answer_text(q: &Question, a: &Answer) -> Option<String> {
    let mut parts: Vec<String> = q
        .options
        .iter()
        .enumerate()
        .filter(|(i, _)| a.selected.contains(i))
        .map(|(_, o)| o.label.clone())
        .collect();
    let other = a.other.trim();
    if !other.is_empty() {
        parts.push(other.to_string());
    }
    (!parts.is_empty()).then(|| parts.join(", "))
}

pub fn ask_updated_input(input: &Value, questions: &[Question], answers: &[Answer]) -> Option<Value> {
    if questions.len() != answers.len() {
        return None;
    }
    let mut map = serde_json::Map::new();
    for (q, a) in questions.iter().zip(answers) {
        map.insert(q.question.clone(), Value::String(answer_text(q, a)?));
    }
    let mut out = input.clone();
    out.as_object_mut()?.insert("answers".into(), Value::Object(map));
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn asst(id: &str, text: &str, parent: Option<&str>) -> TranscriptRecord {
        TranscriptRecord::Assistant {
            message_id: id.into(),
            text: text.into(),
            parent_tool_use_id: parent.map(Into::into),
        }
    }
    fn tool(id: &str, name: &str, parent: Option<&str>) -> TranscriptRecord {
        TranscriptRecord::ToolUse {
            id: id.into(),
            name: name.into(),
            input: json!({}),
            parent_tool_use_id: parent.map(Into::into),
        }
    }
    fn res(id: &str, err: bool) -> TranscriptRecord {
        TranscriptRecord::tool_result(id, "out".into(), err)
    }
    fn card(id: &str) -> PromptCard {
        PromptCard { request_id: id.into(), tool_name: "Write".into(), input: json!({}), resolved: None }
    }

    #[test]
    fn last_turn_follows_the_latest_turn() {
        let user = TranscriptRecord::User { text: "hi".into() };
        let end = TranscriptRecord::TurnEnd {
            status: TurnStatus::Ok,
            duration_ms: 0,
            error: None,
            usage: Default::default(),
            cost_usd: None,
        };
        let mut m = TranscriptModel::default();
        assert_eq!(m.last_turn(), None);
        m.apply(&user);
        m.apply(&end);
        assert_eq!(m.last_turn(), Some(TurnStatus::Ok));
        m.apply(&user);
        assert_eq!(m.last_turn(), None);
        m.apply(&TranscriptRecord::Divider { kind: DividerKind::Interrupted });
        assert_eq!(m.last_turn(), Some(TurnStatus::Interrupted));
    }

    #[test]
    fn stream_then_final_replaces_placeholder() {
        let mut m = TranscriptModel::default();
        assert_eq!(m.stream_start("m1", None), ListChange::Appended(1));
        m.stream_delta("Hel", None);
        m.stream_delta("lo", None);
        assert!(matches!(&m.items[0], Item::Assistant { text, streaming: true, .. } if text == "Hello"));
        assert_eq!(m.apply(&asst("m1", "Hello!", None)), ListChange::Updated(0));
        assert!(matches!(&m.items[0], Item::Assistant { text, streaming: false, .. } if text == "Hello!"));
        assert_eq!(m.items.len(), 1);
    }

    #[test]
    fn assistant_events_sharing_message_id_merge() {
        let mut m = TranscriptModel::default();
        m.stream_start("m1", None);
        m.stream_delta("Let me look.", None);
        m.apply(&asst("m1", "Let me look.", None));
        m.apply(&tool("t1", "Read", None));
        m.apply(&asst("m1", "", None));
        let n = m.items.iter().filter(|i| matches!(i, Item::Assistant { .. })).count();
        assert_eq!(n, 1);
        assert!(matches!(&m.items[1], Item::Tool { id } if id == "t1"));
    }

    #[test]
    fn final_without_stream_is_appended() {
        let mut m = TranscriptModel::default();
        assert_eq!(m.apply(&asst("m2", "x", None)), ListChange::Appended(1));
    }

    #[test]
    fn subagent_messages_nest_under_task() {
        let mut m = TranscriptModel::default();
        m.apply(&tool("task1", "Task", None));
        assert_eq!(m.apply(&tool("c1", "Grep", Some("task1"))), ListChange::Updated(0));
        m.apply(&asst("sm1", "found it", Some("task1")));
        assert_eq!(m.items.len(), 1);
        assert_eq!(m.tools["task1"].children.len(), 2);
        assert_eq!(m.row_of_tool("c1"), Some(0));
    }

    #[test]
    fn tool_result_attaches_to_nested_child() {
        let mut m = TranscriptModel::default();
        m.apply(&tool("task1", "Task", None));
        m.apply(&tool("c1", "Grep", Some("task1")));
        assert_eq!(m.apply(&res("c1", true)), ListChange::Updated(0));
        assert!(m.tools["c1"].result.as_ref().unwrap().is_error);
    }

    #[test]
    fn tool_result_for_unknown_id_is_ignored() {
        let mut m = TranscriptModel::default();
        assert_eq!(m.apply(&res("nope", false)), ListChange::None);
        assert!(m.items.is_empty());
    }

    #[test]
    fn cancel_one_of_two_pending_keeps_waiting() {
        let mut m = TranscriptModel::default();
        m.push_prompt(card("r1"));
        m.push_prompt(card("r2"));
        assert_eq!(m.cancel_prompt("r1"), ListChange::Removed(0));
        assert_eq!(m.pending_prompts(), 1);
        assert_eq!(m.cancel_prompt("missing"), ListChange::None);
    }

    #[test]
    fn permission_record_resolves_pending_or_rebuilds_on_reload() {
        let mut m = TranscriptModel::default();
        m.push_prompt(card("r1"));
        let perm = |id: &str, d| TranscriptRecord::Permission {
            request_id: id.into(),
            tool_name: "Write".into(),
            decision: d,
            answers: None,
        };
        assert_eq!(m.apply(&perm("r1", Decision::Allow)), ListChange::Updated(0));
        assert_eq!(m.pending_prompts(), 0);
        let m = TranscriptModel::from_records(&[perm("r9", Decision::Deny)]);
        assert!(matches!(&m.items[0], Item::Prompt(c) if c.resolved == Some((Decision::Deny, None))));
    }

    #[test]
    fn consecutive_reads_form_a_run_across_empty_assistant_rows() {
        let mut m = TranscriptModel::default();
        m.apply(&tool("t1", "Read", None));
        m.stream_start("m1", None);
        m.apply(&tool("t2", "Read", None));
        m.stream_start("m2", None);
        m.apply(&tool("t3", "Bash", None));
        let run = Some(ReadRun { start: 0, end: 3, count: 2 });
        assert_eq!(m.read_run(0), run);
        assert_eq!(m.read_run(1), run);
        assert_eq!(m.read_run(2), run);
        assert_eq!(m.read_run(3), None, "trailing empty row is outside the run");
        assert_eq!(m.read_run(4), None);
    }

    #[test]
    fn single_reads_and_reads_split_by_text_are_not_grouped() {
        let mut m = TranscriptModel::default();
        m.apply(&tool("t1", "Read", None));
        m.apply(&asst("m1", "Now the other one.", None));
        m.apply(&tool("t2", "Read", None));
        assert_eq!(m.read_run(0), None);
        assert_eq!(m.read_run(1), None);
        assert_eq!(m.read_run(2), None);
        assert_eq!(m.read_run(9), None);
    }

    #[test]
    fn a_group_forming_around_an_open_read_starts_open() {
        let mut m = TranscriptModel::default();
        m.apply(&tool("t1", "Read", None));
        let open = HashSet::from(["t1".to_string()]);
        assert_eq!(m.inherited_group_key(0, &open), None);
        m.apply(&tool("t2", "Read", None));
        assert_eq!(m.inherited_group_key(1, &open), Some("reads-t1".into()));
        assert_eq!(m.inherited_group_key(1, &HashSet::new()), None);
        // Only when the group forms, so closing it sticks.
        m.apply(&tool("t3", "Read", None));
        assert_eq!(m.inherited_group_key(2, &open), None);
    }

    #[test]
    fn reload_concatenates_same_message_records() {
        let m = TranscriptModel::from_records(&[asst("m1", "a", None), asst("m1", "b", None)]);
        assert!(matches!(&m.items[0], Item::Assistant { text, .. } if text == "a\n\nb"));
    }

    #[test]
    fn error_turn_end_becomes_error_card() {
        let mut m = TranscriptModel::default();
        m.apply(&TranscriptRecord::TurnEnd {
            status: TurnStatus::Error,
            duration_ms: 0,
            usage: None,
            cost_usd: None,
            error: Some("boom".into()),
        });
        assert!(matches!(&m.items[0], Item::Error(e) if e.text == "boom" && e.stderr_tail.is_empty()));
        assert_eq!(m.attach_stderr_to_last_error("tail"), ListChange::Updated(0));
        assert!(matches!(&m.items[0], Item::Error(e) if e.stderr_tail == "tail"));
    }

    fn tr(is_error: bool, subtype: Option<&str>) -> TurnResult {
        TurnResult {
            is_error,
            subtype: subtype.map(Into::into),
            result: None,
            duration_ms: None,
            total_cost_usd: None,
            usage: None,
        }
    }

    #[test]
    fn interrupt_result_is_interrupted_not_error() {
        assert_eq!(turn_end_status(&tr(true, Some("error_during_execution")), true), TurnStatus::Interrupted);
        assert_eq!(turn_end_status(&tr(true, None), false), TurnStatus::Error);
        assert_eq!(turn_end_status(&tr(false, None), false), TurnStatus::Ok);
        assert_eq!(result_error_text(&tr(true, Some("x"))), "Claude reported an error (x).");
    }

    #[test]
    fn exit_outcomes() {
        let e = |intent, running, code| ExitInfo {
            code,
            success: false,
            intent,
            turn_was_running: running,
            stderr_tail: String::new(),
        };
        assert_eq!(exit_outcome(&e(ExitIntent::IdleTimeout, false, Some(0)), false), ExitOutcome::StayIdle);
        assert_eq!(exit_outcome(&e(ExitIntent::None, false, Some(1)), false), ExitOutcome::StayIdle);
        assert_eq!(
            exit_outcome(&e(ExitIntent::None, true, Some(1)), false),
            ExitOutcome::Error("Claude exited unexpectedly (exit code 1).".into())
        );
        assert_eq!(
            exit_outcome(&e(ExitIntent::None, true, None), false),
            ExitOutcome::Error("Claude exited unexpectedly.".into())
        );
        assert_eq!(exit_outcome(&e(ExitIntent::Stop, true, None), true), ExitOutcome::Interrupted);
    }

    #[test]
    fn stats_accumulate_and_skip_missing_usage() {
        let mut s = SessionStats::default();
        let u = TurnUsage {
            usage: trlui_core::claude::protocol::Usage {
                input_tokens: 10,
                output_tokens: 5,
                cache_read_input_tokens: 2,
                cache_creation_input_tokens: 1,
            },
            cost_usd: 0.5,
        };
        apply_turn_stats(&mut s, &u, 1000, true);
        apply_turn_stats(&mut s, &u, 1000, true);
        apply_turn_stats(&mut s, &u, 500, false);
        assert_eq!((s.turns, s.input_tokens, s.output_tokens), (3, 20, 10));
        assert_eq!((s.cache_read_tokens, s.cache_creation_tokens), (4, 2));
        assert_eq!(s.turn_duration_ms, 2500);
        assert_eq!(s.cost_usd_estimate, 1.0);
    }

    #[test]
    fn stop_during_spawn_cancels_prompt() {
        let mut p = SpawnPhase::Spawning { prompt: Some("hi".into()), cancelled: false };
        assert!(p.on_stop());
        assert_eq!(p.on_spawned(), SpawnedAction::StopProcess);
        let mut q = SpawnPhase::Spawning { prompt: Some("hi".into()), cancelled: false };
        assert_eq!(q.on_spawned(), SpawnedAction::SendPrompt("hi".into()));
        assert!(matches!(q, SpawnPhase::Live));
    }

    #[test]
    fn ask_answers_single_multi_other() {
        let input = json!({"questions":[
            {"question":"Color?","header":"C","multiSelect":false,"options":[{"label":"Red"},{"label":"Blue"}]},
            {"question":"Tags?","multiSelect":true,"options":[{"label":"a"},{"label":"b"},{"label":"c"}]}]});
        let qs = parse_questions(&input);
        assert_eq!(qs.len(), 2);
        let a = [
            Answer { selected: vec![1], other: "".into() },
            Answer { selected: vec![2, 0], other: " zz ".into() },
        ];
        let out = ask_updated_input(&input, &qs, &a).unwrap();
        assert_eq!(out["answers"]["Color?"], "Blue");
        assert_eq!(out["answers"]["Tags?"], "a, c, zz");
        assert_eq!(out["questions"], input["questions"]);
        let missing = [Answer { selected: vec![], other: " ".into() }, a[1].clone()];
        assert!(ask_updated_input(&input, &qs, &missing).is_none());
    }
}
