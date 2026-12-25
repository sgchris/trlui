//! Stream-JSON wire types for the Claude CLI control protocol (Spec §8).
//!
//! Incoming lines are parsed from `serde_json::Value` so unknown fields and
//! unknown message types never break parsing.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Request id used for the `initialize` handshake.
pub const INIT_REQUEST_ID: &str = "trlui-1";

// ---------------------------------------------------------------- outgoing

pub fn initialize_request(request_id: &str) -> String {
    json!({"type":"control_request","request_id":request_id,"request":{"subtype":"initialize"}})
        .to_string()
}

pub fn interrupt_request(request_id: &str) -> String {
    json!({"type":"control_request","request_id":request_id,"request":{"subtype":"interrupt"}})
        .to_string()
}

pub fn user_prompt(text: &str, claude_session_id: &str) -> String {
    json!({
        "type": "user",
        "message": {"role": "user", "content": [{"type": "text", "text": text}]},
        "parent_tool_use_id": null,
        "session_id": claude_session_id,
    })
    .to_string()
}

pub fn allow_response(request_id: &str, updated_input: &Value) -> String {
    json!({"type":"control_response","response":{
        "subtype":"success","request_id":request_id,
        "response":{"behavior":"allow","updatedInput":updated_input}}})
    .to_string()
}

pub fn allow_response_with_mode(request_id: &str, updated_input: &Value, mode: &str) -> String {
    json!({"type":"control_response","response":{
        "subtype":"success","request_id":request_id,
        "response":{"behavior":"allow","updatedInput":updated_input,
            "updatedPermissions":[{"type":"setMode","mode":mode,"destination":"session"}]}}})
    .to_string()
}

pub fn deny_response(request_id: &str, message: &str) -> String {
    json!({"type":"control_response","response":{
        "subtype":"success","request_id":request_id,
        "response":{"behavior":"deny","message":message}}})
    .to_string()
}

// ---------------------------------------------------------------- incoming

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_input_tokens: u64,
    pub cache_creation_input_tokens: u64,
}

impl Usage {
    fn from_value(v: &Value) -> Option<Usage> {
        let obj = v.as_object()?;
        let n = |k: &str| obj.get(k).and_then(Value::as_u64).unwrap_or(0);
        Some(Usage {
            input_tokens: n("input_tokens"),
            output_tokens: n("output_tokens"),
            cache_read_input_tokens: n("cache_read_input_tokens"),
            cache_creation_input_tokens: n("cache_creation_input_tokens"),
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum AssistantBlock {
    Text(String),
    ToolUse {
        id: String,
        name: String,
        input: Value,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct AssistantMessage {
    pub message_id: String,
    pub parent_tool_use_id: Option<String>,
    pub blocks: Vec<AssistantBlock>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ToolResultBlock {
    pub tool_use_id: String,
    /// String content, or the text blocks of an array joined by newlines.
    pub content: String,
    pub is_error: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TurnResult {
    pub is_error: bool,
    pub subtype: Option<String>,
    /// The `result` text (the error text when `is_error`).
    pub result: Option<String>,
    pub duration_ms: Option<u64>,
    pub total_cost_usd: Option<f64>,
    pub usage: Option<Usage>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Incoming {
    SystemInit {
        model: Option<String>,
        session_id: String,
    },
    /// The permission mode changed, by a tool or an approved plan.
    ModeChanged {
        mode: String,
    },
    MessageStart {
        message_id: String,
        parent_tool_use_id: Option<String>,
    },
    TextDelta {
        text: String,
        parent_tool_use_id: Option<String>,
    },
    Assistant(AssistantMessage),
    ToolResults {
        parent_tool_use_id: Option<String>,
        results: Vec<ToolResultBlock>,
    },
    CanUseTool {
        request_id: String,
        tool_name: String,
        input: Value,
        tool_use_id: Option<String>,
    },
    ControlCancel {
        request_id: String,
    },
    ControlResponse {
        request_id: String,
        success: bool,
    },
    Result(TurnResult),
    /// Any message type or subtype Trlui does not act on.
    Other(String),
}

pub fn parse_line(line: &str) -> Result<Incoming, serde_json::Error> {
    let v: Value = serde_json::from_str(line)?;
    Ok(Incoming::from_value(&v))
}

fn str_of(v: &Value, key: &str) -> Option<String> {
    v.get(key).and_then(Value::as_str).map(str::to_owned)
}

impl Incoming {
    pub fn from_value(v: &Value) -> Incoming {
        let ty = v.get("type").and_then(Value::as_str).unwrap_or("");
        let parent = str_of(v, "parent_tool_use_id");
        let other = || Incoming::Other(ty.to_string());
        match ty {
            "system" => match v.get("subtype").and_then(Value::as_str) {
                Some("init") => match str_of(v, "session_id") {
                    Some(session_id) => Incoming::SystemInit {
                        model: str_of(v, "model"),
                        session_id,
                    },
                    None => other(),
                },
                Some("status") => match str_of(v, "permissionMode") {
                    Some(mode) => Incoming::ModeChanged { mode },
                    None => other(),
                },
                _ => other(),
            },
            "stream_event" => {
                let ev = &v["event"];
                match ev.get("type").and_then(Value::as_str) {
                    Some("message_start") => match str_of(&ev["message"], "id") {
                        Some(message_id) => Incoming::MessageStart {
                            message_id,
                            parent_tool_use_id: parent,
                        },
                        None => other(),
                    },
                    Some("content_block_delta")
                        if ev["delta"].get("type").and_then(Value::as_str)
                            == Some("text_delta") =>
                    {
                        Incoming::TextDelta {
                            text: str_of(&ev["delta"], "text").unwrap_or_default(),
                            parent_tool_use_id: parent,
                        }
                    }
                    _ => other(),
                }
            }
            "assistant" => {
                let msg = &v["message"];
                let Some(message_id) = str_of(msg, "id") else {
                    return other();
                };
                let blocks = msg["content"]
                    .as_array()
                    .map(|a| a.iter().filter_map(assistant_block).collect())
                    .unwrap_or_default();
                Incoming::Assistant(AssistantMessage {
                    message_id,
                    parent_tool_use_id: parent,
                    blocks,
                })
            }
            "user" => {
                let results: Vec<ToolResultBlock> = v["message"]["content"]
                    .as_array()
                    .map(|a| a.iter().filter_map(tool_result_block).collect())
                    .unwrap_or_default();
                if results.is_empty() {
                    other()
                } else {
                    Incoming::ToolResults {
                        parent_tool_use_id: parent,
                        results,
                    }
                }
            }
            "control_request" => {
                let req = &v["request"];
                match (
                    req.get("subtype").and_then(Value::as_str),
                    str_of(v, "request_id"),
                ) {
                    (Some("can_use_tool"), Some(request_id)) => Incoming::CanUseTool {
                        request_id,
                        tool_name: str_of(req, "tool_name").unwrap_or_default(),
                        input: req.get("input").cloned().unwrap_or(Value::Null),
                        tool_use_id: str_of(req, "tool_use_id"),
                    },
                    _ => other(),
                }
            }
            "control_cancel_request" => match str_of(v, "request_id") {
                Some(request_id) => Incoming::ControlCancel { request_id },
                None => other(),
            },
            "control_response" => {
                let r = &v["response"];
                match str_of(r, "request_id") {
                    Some(request_id) => Incoming::ControlResponse {
                        request_id,
                        success: r.get("subtype").and_then(Value::as_str) == Some("success"),
                    },
                    None => other(),
                }
            }
            "result" => Incoming::Result(TurnResult {
                is_error: v.get("is_error").and_then(Value::as_bool).unwrap_or(false),
                subtype: str_of(v, "subtype"),
                result: str_of(v, "result"),
                duration_ms: v.get("duration_ms").and_then(Value::as_u64),
                total_cost_usd: v.get("total_cost_usd").and_then(Value::as_f64),
                usage: v.get("usage").and_then(Usage::from_value),
            }),
            _ => other(),
        }
    }
}

fn assistant_block(b: &Value) -> Option<AssistantBlock> {
    match b.get("type").and_then(Value::as_str)? {
        "text" => Some(AssistantBlock::Text(str_of(b, "text").unwrap_or_default())),
        "tool_use" => Some(AssistantBlock::ToolUse {
            id: str_of(b, "id")?,
            name: str_of(b, "name").unwrap_or_default(),
            input: b.get("input").cloned().unwrap_or(Value::Null),
        }),
        _ => None,
    }
}

fn tool_result_block(b: &Value) -> Option<ToolResultBlock> {
    if b.get("type").and_then(Value::as_str)? != "tool_result" {
        return None;
    }
    let content = match b.get("content") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(items)) => items
            .iter()
            .map(|i| match i.get("type").and_then(Value::as_str) {
                Some("text") => str_of(i, "text").unwrap_or_default(),
                Some(other) => format!("[{other}]"),
                None => i.as_str().unwrap_or_default().to_string(),
            })
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    };
    Some(ToolResultBlock {
        tool_use_id: str_of(b, "tool_use_id")?,
        content,
        is_error: b.get("is_error").and_then(Value::as_bool).unwrap_or(false),
    })
}

// ------------------------------------------------------------------- stats

/// How a number on `result` relates across the turns of one process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatsMode {
    /// The value already covers only that turn.
    PerTurn,
    /// The value accumulates for the life of the process: add only the difference.
    Cumulative,
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct TurnUsage {
    pub usage: Usage,
    pub cost_usd: f64,
}

/// Converts the numbers on successive `result` events into per-turn amounts.
/// Create one per process: cumulative baselines reset when the process respawns.
///
/// §15 check #4 against claude 2.1.353: `usage` is per turn, while
/// `total_cost_usd` is cumulative for the process (it equals
/// `modelUsage.<model>.costUSD`, which sums every turn so far).
#[derive(Debug, Clone)]
pub struct TurnStatsAccumulator {
    usage_mode: StatsMode,
    cost_mode: StatsMode,
    last_usage: Usage,
    last_cost: f64,
}

impl Default for TurnStatsAccumulator {
    fn default() -> Self {
        Self::new(StatsMode::PerTurn, StatsMode::Cumulative)
    }
}

impl TurnStatsAccumulator {
    pub fn new(usage_mode: StatsMode, cost_mode: StatsMode) -> Self {
        Self {
            usage_mode,
            cost_mode,
            last_usage: Usage::default(),
            last_cost: 0.0,
        }
    }

    pub fn modes(&self) -> (StatsMode, StatsMode) {
        (self.usage_mode, self.cost_mode)
    }

    /// Amount to add to the session stats for this `result`.
    pub fn accept(&mut self, result: &TurnResult) -> TurnUsage {
        let usage = result.usage.unwrap_or_default();
        let cost = result.total_cost_usd.unwrap_or(0.0);
        let usage_out = match self.usage_mode {
            StatsMode::PerTurn => usage,
            StatsMode::Cumulative => {
                let prev = std::mem::replace(&mut self.last_usage, usage);
                Usage {
                    input_tokens: usage.input_tokens.saturating_sub(prev.input_tokens),
                    output_tokens: usage.output_tokens.saturating_sub(prev.output_tokens),
                    cache_read_input_tokens: usage
                        .cache_read_input_tokens
                        .saturating_sub(prev.cache_read_input_tokens),
                    cache_creation_input_tokens: usage
                        .cache_creation_input_tokens
                        .saturating_sub(prev.cache_creation_input_tokens),
                }
            }
        };
        let cost_out = match self.cost_mode {
            StatsMode::PerTurn => cost,
            StatsMode::Cumulative => {
                let prev = std::mem::replace(&mut self.last_cost, cost);
                (cost - prev).max(0.0)
            }
        };
        TurnUsage {
            usage: usage_out,
            cost_usd: cost_out,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> Incoming {
        parse_line(s).unwrap()
    }

    #[test]
    fn outgoing_shapes() {
        let v: Value = serde_json::from_str(&initialize_request("trlui-1")).unwrap();
        assert_eq!(v["request"]["subtype"], "initialize");
        assert_eq!(v["request_id"], "trlui-1");
        let v: Value = serde_json::from_str(&interrupt_request("trlui-3")).unwrap();
        assert_eq!(v["request"]["subtype"], "interrupt");
        let v: Value = serde_json::from_str(&user_prompt("hi\nthere", "sid")).unwrap();
        assert_eq!(v["message"]["content"][0]["text"], "hi\nthere");
        assert_eq!(v["session_id"], "sid");
        assert!(v["parent_tool_use_id"].is_null());
        assert!(!user_prompt("a\nb", "s").contains('\n'));
        let v: Value =
            serde_json::from_str(&allow_response("r1", &json!({"a": 1, "answers": {"Q": "A"}})))
                .unwrap();
        assert_eq!(v["response"]["request_id"], "r1");
        assert_eq!(v["response"]["subtype"], "success");
        assert_eq!(v["response"]["response"]["behavior"], "allow");
        assert_eq!(v["response"]["response"]["updatedInput"]["answers"]["Q"], "A");
        let v: Value = serde_json::from_str(&deny_response("r2", "Denied by user")).unwrap();
        assert_eq!(v["response"]["response"]["behavior"], "deny");
        assert_eq!(v["response"]["response"]["message"], "Denied by user");
    }

    #[test]
    fn system_init() {
        let e = p(r#"{"type":"system","subtype":"init","model":"m","session_id":"s","extra":[1]}"#);
        assert_eq!(
            e,
            Incoming::SystemInit {
                model: Some("m".into()),
                session_id: "s".into()
            }
        );
        assert!(matches!(p(r#"{"type":"system","subtype":"status"}"#), Incoming::Other(_)));
    }

    #[test]
    fn stream_events() {
        let e = p(r#"{"type":"stream_event","event":{"type":"message_start","message":{"id":"m1"}},"parent_tool_use_id":"t"}"#);
        assert_eq!(
            e,
            Incoming::MessageStart {
                message_id: "m1".into(),
                parent_tool_use_id: Some("t".into())
            }
        );
        let e = p(r#"{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"hel"}}}"#);
        assert_eq!(
            e,
            Incoming::TextDelta {
                text: "hel".into(),
                parent_tool_use_id: None
            }
        );
        let e = p(r#"{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"input_json_delta","partial_json":"{"}}}"#);
        assert!(matches!(e, Incoming::Other(_)));
        assert!(matches!(
            p(r#"{"type":"stream_event","event":{"type":"message_stop"}}"#),
            Incoming::Other(_)
        ));
    }

    #[test]
    fn assistant_blocks() {
        let e = p(r#"{"type":"assistant","parent_tool_use_id":"task1","message":{"id":"m2","content":[
            {"type":"thinking","thinking":"x"},
            {"type":"text","text":"hello"},
            {"type":"tool_use","id":"tu1","name":"Bash","input":{"command":"ls"}}]}}"#);
        let Incoming::Assistant(a) = e else { panic!() };
        assert_eq!(a.message_id, "m2");
        assert_eq!(a.parent_tool_use_id.as_deref(), Some("task1"));
        assert_eq!(
            a.blocks,
            vec![
                AssistantBlock::Text("hello".into()),
                AssistantBlock::ToolUse {
                    id: "tu1".into(),
                    name: "Bash".into(),
                    input: json!({"command":"ls"})
                }
            ]
        );
    }

    #[test]
    fn tool_results_string_and_array() {
        let e = p(r#"{"type":"user","message":{"role":"user","content":[
            {"type":"tool_result","tool_use_id":"a","content":"plain","is_error":false},
            {"type":"tool_result","tool_use_id":"b","content":[{"type":"text","text":"x"},{"type":"image"},{"type":"text","text":"y"}],"is_error":true}]}}"#);
        let Incoming::ToolResults { results, .. } = e else { panic!() };
        assert_eq!(results[0].content, "plain");
        assert!(!results[0].is_error);
        assert_eq!(results[1].content, "x\n[image]\ny");
        assert!(results[1].is_error);
        // A plain user message echo is not a tool result.
        assert!(matches!(
            p(r#"{"type":"user","message":{"role":"user","content":"hi"}}"#),
            Incoming::Other(_)
        ));
    }

    #[test]
    fn control_messages() {
        let e = p(r#"{"type":"control_request","request_id":"r","request":{"subtype":"can_use_tool","tool_name":"Bash","input":{"command":"ls"},"tool_use_id":"tu"}}"#);
        assert_eq!(
            e,
            Incoming::CanUseTool {
                request_id: "r".into(),
                tool_name: "Bash".into(),
                input: json!({"command":"ls"}),
                tool_use_id: Some("tu".into())
            }
        );
        assert_eq!(
            p(r#"{"type":"control_cancel_request","request_id":"r"}"#),
            Incoming::ControlCancel { request_id: "r".into() }
        );
        assert_eq!(
            p(r#"{"type":"control_response","response":{"subtype":"success","request_id":"trlui-1","response":{}}}"#),
            Incoming::ControlResponse { request_id: "trlui-1".into(), success: true }
        );
        assert!(matches!(
            p(r#"{"type":"control_request","request_id":"r","request":{"subtype":"hook_callback"}}"#),
            Incoming::Other(_)
        ));
    }

    #[test]
    fn result_event() {
        let e = p(r#"{"type":"result","subtype":"success","is_error":false,"duration_ms":1234,"total_cost_usd":0.5,"result":"ok","usage":{"input_tokens":3,"output_tokens":4,"cache_read_input_tokens":5,"cache_creation_input_tokens":6,"other":1}}"#);
        let Incoming::Result(r) = e else { panic!() };
        assert!(!r.is_error);
        assert_eq!(r.duration_ms, Some(1234));
        assert_eq!(r.total_cost_usd, Some(0.5));
        assert_eq!(
            r.usage,
            Some(Usage {
                input_tokens: 3,
                output_tokens: 4,
                cache_read_input_tokens: 5,
                cache_creation_input_tokens: 6
            })
        );
    }

    #[test]
    fn unknown_and_bad_lines() {
        assert!(matches!(p(r#"{"type":"rate_limit_event","x":1}"#), Incoming::Other(t) if t == "rate_limit_event"));
        assert!(matches!(p(r#"{"no_type":true}"#), Incoming::Other(_)));
        assert!(parse_line("not json").is_err());
    }

    fn result(input: u64, cost: f64) -> TurnResult {
        TurnResult {
            is_error: false,
            subtype: None,
            result: None,
            duration_ms: None,
            total_cost_usd: Some(cost),
            usage: Some(Usage { input_tokens: input, ..Usage::default() }),
        }
    }

    #[test]
    fn accumulator_per_turn_passes_through() {
        let mut a = TurnStatsAccumulator::new(StatsMode::PerTurn, StatsMode::PerTurn);
        assert_eq!(a.accept(&result(10, 1.0)).usage.input_tokens, 10);
        let t = a.accept(&result(7, 0.5));
        assert_eq!((t.usage.input_tokens, t.cost_usd), (7, 0.5));
    }

    #[test]
    fn accumulator_default_matches_observed_cli() {
        // usage per turn, cost cumulative per process.
        let mut a = TurnStatsAccumulator::default();
        let t1 = a.accept(&result(10, 1.0));
        assert_eq!((t1.usage.input_tokens, t1.cost_usd), (10, 1.0));
        let t2 = a.accept(&result(7, 1.25));
        assert_eq!((t2.usage.input_tokens, t2.cost_usd), (7, 0.25));
    }

    #[test]
    fn accumulator_cumulative_takes_differences() {
        let mut a = TurnStatsAccumulator::new(StatsMode::Cumulative, StatsMode::Cumulative);
        let t1 = a.accept(&result(10, 1.0));
        assert_eq!((t1.usage.input_tokens, t1.cost_usd), (10, 1.0));
        let t2 = a.accept(&result(25, 1.75));
        assert_eq!((t2.usage.input_tokens, t2.cost_usd), (15, 0.75));
        // A counter reset never goes negative.
        let t3 = a.accept(&result(5, 0.1));
        assert_eq!((t3.usage.input_tokens, t3.cost_usd), (0, 0.0));
    }
}
