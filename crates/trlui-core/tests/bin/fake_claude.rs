//! Deterministic stand-in for the `claude` CLI's stream-json mode.
//!
//! Startup behaviour comes from `FAKE_CLAUDE_MODE`:
//!   (unset)         normal
//!   no_handshake    never answers `initialize`
//!   exit_early      prints a login error to stderr and exits 1 at once
//!   other_session   reports a different session_id in `system/init`
//! Each prompt's first word picks the turn scenario (see `run_turn`).
//! `FAKE_CLAUDE_ARGS_FILE` gets one line of arguments per spawn;
//! `FAKE_CLAUDE_LOG` gets one line per received message;
//! `FAKE_CLAUDE_TEXTS` gets each prompt, as a JSON string per line;
//! `FAKE_CLAUDE_SELF_PID_FILE` receives this process's own pid at startup;
//! `FAKE_CLAUDE_PID_FILE` receives the pid of the `hang` scenario's grandchild.

use std::io::{BufRead, Write};

use serde_json::{Value, json};

struct Fake {
    lines: std::io::Lines<std::io::StdinLock<'static>>,
    session: String,
    mode: String,
    turn: u64,
}

fn emit(v: Value) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{v}");
    let _ = out.flush();
}

fn append(var: &str, line: &str) {
    if let Ok(path) = std::env::var(var)
        && let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path)
    {
        let _ = writeln!(f, "{line}");
    }
}

enum Wait {
    Response { behavior: String, message: String, input: Value, mode: Value },
    Interrupt(String),
    Eof,
}

impl Fake {
    fn next_msg(&mut self) -> Option<Value> {
        loop {
            let line = self.lines.next()?.ok()?;
            if line.trim().is_empty() {
                continue;
            }
            let v: Value = serde_json::from_str(&line).ok()?;
            let ty = v["type"].as_str().unwrap_or("?");
            let detail = match ty {
                "control_request" => v["request"]["subtype"].as_str().unwrap_or("?").to_string(),
                "control_response" => v["response"]["response"]["behavior"]
                    .as_str()
                    .unwrap_or("?")
                    .to_string(),
                _ => String::new(),
            };
            append("FAKE_CLAUDE_LOG", &format!("{ty}:{detail}"));
            return Some(v);
        }
    }

    fn ack(&self, request_id: &str) {
        self.respond(request_id, json!({}));
    }

    fn respond(&self, request_id: &str, payload: Value) {
        emit(json!({"type":"control_response","response":{
            "subtype":"success","request_id":request_id,"response":payload}}));
    }

    fn init(&self) {
        let session = if self.mode == "other_session" {
            "other-session-id".to_string()
        } else {
            self.session.clone()
        };
        emit(json!({"type":"system","subtype":"init","model":"fake-model","session_id":session,"tools":[]}));
    }

    fn result(&self, is_error: bool, subtype: &str, text: &str) {
        emit(json!({
            "type":"result","subtype":subtype,"is_error":is_error,"duration_ms":100,
            "result":text,"session_id":self.session,
            "total_cost_usd": 0.01 * self.turn as f64,
            "usage":{"input_tokens":10,"output_tokens":5,
                     "cache_read_input_tokens":100,"cache_creation_input_tokens":20}
        }));
    }

    fn assistant(&self, id: &str, parent: Option<&str>, content: Value) {
        emit(json!({"type":"assistant","parent_tool_use_id":parent,
            "message":{"id":id,"role":"assistant","content":content},"session_id":self.session}));
    }

    fn tool_result(&self, tool_use_id: &str, parent: Option<&str>, content: Value, is_error: bool) {
        emit(json!({"type":"user","parent_tool_use_id":parent,"session_id":self.session,
            "message":{"role":"user","content":[
                {"type":"tool_result","tool_use_id":tool_use_id,"content":content,"is_error":is_error}]}}));
    }

    fn delta(&self, text: &str) {
        emit(json!({"type":"stream_event","session_id":self.session,"parent_tool_use_id":null,
            "event":{"type":"content_block_delta","index":0,
                     "delta":{"type":"text_delta","text":text}}}));
    }

    fn message_start(&self, id: &str) {
        emit(json!({"type":"stream_event","session_id":self.session,"parent_tool_use_id":null,
            "event":{"type":"message_start","message":{"id":id,"role":"assistant","content":[]}}}));
    }

    /// Block until the host answers `request_id`, interrupts, or closes stdin.
    fn wait(&mut self) -> Wait {
        loop {
            let Some(msg) = self.next_msg() else { return Wait::Eof };
            match msg["type"].as_str() {
                Some("control_response") => {
                    let r = &msg["response"]["response"];
                    return Wait::Response {
                        behavior: r["behavior"].as_str().unwrap_or("").to_string(),
                        message: r["message"].as_str().unwrap_or("").to_string(),
                        input: r["updatedInput"].clone(),
                        mode: r["updatedPermissions"][0]["mode"].clone(),
                    };
                }
                Some("control_request") if msg["request"]["subtype"] == "interrupt" => {
                    return Wait::Interrupt(msg["request_id"].as_str().unwrap_or("").to_string());
                }
                _ => {}
            }
        }
    }

    fn interrupted(&self, interrupt_id: &str, pending: Option<&str>) {
        if let Some(p) = pending {
            emit(json!({"type":"control_cancel_request","request_id":p}));
        }
        self.ack(interrupt_id);
        self.result(true, "error_during_execution", "interrupted");
    }

    fn run_turn(&mut self, text: &str) {
        self.turn += 1;
        self.init();
        match text.split_whitespace().next().unwrap_or("") {
            "stream" => {
                println!("this line is not json");
                self.message_start("m1");
                self.delta("Hel");
                self.delta("lo");
                self.assistant("m1", None, json!([
                    {"type":"text","text":"Hello"},
                    {"type":"tool_use","id":"tu1","name":"Bash","input":{"command":"ls"}}]));
                self.tool_result("tu1", None, json!([{"type":"text","text":"a.txt"}]), false);
                self.assistant("m2", None, json!([{"type":"text","text":"done"}]));
                self.result(false, "success", "done");
            }
            "subagent" => {
                self.assistant("m1", None, json!([
                    {"type":"tool_use","id":"task1","name":"Task","input":{"prompt":"x"}}]));
                self.assistant("s1", Some("task1"), json!([
                    {"type":"tool_use","id":"sub1","name":"Bash","input":{"command":"pwd"}}]));
                self.tool_result("sub1", Some("task1"), json!("/tmp"), false);
                self.tool_result("task1", None, json!("finished"), false);
                self.assistant("m2", None, json!([{"type":"text","text":"ok"}]));
                self.result(false, "success", "ok");
            }
            "ask" => {
                emit(json!({"type":"control_request","request_id":"ask-1","request":{
                    "subtype":"can_use_tool","tool_name":"AskUserQuestion","tool_use_id":"tuq",
                    "input":{"questions":[{"question":"Which color?","header":"Color",
                        "multiSelect":false,"options":[{"label":"Red","description":""},
                                                       {"label":"Blue","description":""}]}]}}}));
                match self.wait() {
                    Wait::Response { behavior, input, .. } if behavior == "allow" => {
                        let answer = input["answers"]["Which color?"].as_str().unwrap_or("?");
                        self.assistant("m1", None, json!([{"type":"text","text":format!("PICKED={answer}")}]));
                        self.result(false, "success", "ok");
                    }
                    Wait::Response { .. } => self.result(false, "success", "denied"),
                    Wait::Interrupt(id) => self.interrupted(&id, Some("ask-1")),
                    Wait::Eof => std::process::exit(0),
                }
            }
            "perm" => {
                emit(json!({"type":"control_request","request_id":"perm-1","request":{
                    "subtype":"can_use_tool","tool_name":"Edit","tool_use_id":"tue",
                    "input":{"file_path":"/x"}}}));
                match self.wait() {
                    Wait::Response { behavior, .. } if behavior == "allow" => {
                        self.tool_result("tue", None, json!("edited"), false);
                        self.assistant("m1", None, json!([{"type":"text","text":"edited it"}]));
                    }
                    Wait::Response { message, .. } => {
                        self.assistant("m1", None, json!([{"type":"text","text":format!("denied: {message}")}]));
                    }
                    Wait::Interrupt(id) => return self.interrupted(&id, Some("perm-1")),
                    Wait::Eof => std::process::exit(0),
                }
                self.result(false, "success", "ok");
            }
            "plan" => {
                self.assistant("m1", None, json!([
                    {"type":"tool_use","id":"tup","name":"ExitPlanMode","input":{"plan":"do it"}}]));
                emit(json!({"type":"control_request","request_id":"plan-1","request":{
                    "subtype":"can_use_tool","tool_name":"ExitPlanMode","tool_use_id":"tup",
                    "input":{"plan":"do it"}}}));
                match self.wait() {
                    Wait::Response { behavior, mode, .. } if behavior == "allow" => {
                        emit(json!({"type":"system","subtype":"status","status":null,
                            "permissionMode":mode,"session_id":self.session}));
                    }
                    Wait::Response { .. } => {}
                    Wait::Interrupt(id) => return self.interrupted(&id, Some("plan-1")),
                    Wait::Eof => std::process::exit(0),
                }
                self.result(false, "success", "ok");
            }
            "slow" => {
                self.message_start("m1");
                self.delta("thinking");
                match self.wait() {
                    Wait::Interrupt(id) => self.interrupted(&id, None),
                    Wait::Eof => std::process::exit(0),
                    Wait::Response { .. } => self.result(false, "success", "?"),
                }
            }
            "crash" => {
                self.delta("partial");
                let filler = "x".repeat(99) + "\n";
                for _ in 0..200 {
                    eprint!("{filler}");
                }
                eprintln!("Not logged in · Please run /login");
                std::process::exit(1);
            }
            "hang" => {
                #[cfg(unix)]
                {
                    // A tool subprocess that ignores SIGTERM, in our process group.
                    let pidfile = std::env::var("FAKE_CLAUDE_PID_FILE").unwrap_or_default();
                    let script = format!("trap '' TERM; echo $$ > '{pidfile}'; while true; do sleep 1; done");
                    let _ = std::process::Command::new("sh").args(["-c", &script]).spawn();
                }
                self.delta("stuck");
                // Never reads stdin again and never exits.
                loop {
                    std::thread::sleep(std::time::Duration::from_secs(1));
                }
            }
            _ => {
                self.assistant("m1", None, json!([{"type":"text","text":"hi"}]));
                self.result(false, "success", "hi");
            }
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    append("FAKE_CLAUDE_ARGS_FILE", &args.join(" "));
    append("FAKE_CLAUDE_SELF_PID_FILE", &std::process::id().to_string());
    let mode = std::env::var("FAKE_CLAUDE_MODE").unwrap_or_default();
    if mode == "exit_early" {
        eprintln!("Error: Not logged in");
        std::process::exit(1);
    }
    let session = args
        .iter()
        .position(|a| a == "--session-id" || a == "--resume")
        .and_then(|i| args.get(i + 1))
        .cloned()
        .unwrap_or_default();
    let stdin: &'static std::io::Stdin = Box::leak(Box::new(std::io::stdin()));
    let mut f = Fake { lines: stdin.lock().lines(), session, mode: mode.clone(), turn: 0 };
    while let Some(msg) = f.next_msg() {
        match msg["type"].as_str() {
            Some("control_request") => match msg["request"]["subtype"].as_str() {
                Some("initialize") if mode != "no_handshake" => {
                    f.respond(msg["request_id"].as_str().unwrap_or(""), json!({"models":[
                        {"value":"default","displayName":"Default (recommended)",
                         "supportsEffort":true,"supportedEffortLevels":["low","high"]},
                        {"value":"opus","displayName":"Opus",
                         "supportsEffort":true,"supportedEffortLevels":["low","high"]},
                        {"value":"claude-old","displayName":"Old","overflow":true}]}));
                }
                Some("interrupt") => f.ack(msg["request_id"].as_str().unwrap_or("")),
                _ => {}
            },
            Some("user") => {
                let text = msg["message"]["content"][0]["text"].as_str().unwrap_or("").to_string();
                append("FAKE_CLAUDE_TEXTS", &json!(text).to_string());
                f.run_turn(&text);
            }
            _ => {}
        }
    }
}
