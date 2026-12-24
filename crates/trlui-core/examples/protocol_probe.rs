//! Live check of the Spec §15 protocol assumptions against a real `claude`.
//!
//! Runs a handful of real (billed) turns in a temp directory:
//!   cargo run -p trlui-core --example protocol_probe
//! Env: `PROBE_MODEL` (default `haiku`), `PROBE_EXTRA_ARGS` (default
//! `--strict-mcp-config`), `PROBE_RAW_LOG` (path for the raw stdout lines).

use std::path::PathBuf;
use std::time::Duration;

use serde_json::{Value, json};
use smol::channel::Receiver;
use trlui_core::claude::protocol::{self, Incoming, TurnResult};
use trlui_core::claude::{
    ClaudeEvent, ClaudeProcess, SessionArg, SpawnOptions, StopBudgets,
};
use trlui_core::config::PermissionMode;
use trlui_core::env::{self, EnvMap, ToolCheck};
use trlui_core::ids::ClaudeSessionId;

const TURN_TIMEOUT: Duration = Duration::from_secs(180);

#[derive(Default)]
struct Report {
    checks: Vec<(String, bool, String)>,
}

impl Report {
    fn check(&mut self, name: &str, ok: bool, detail: impl Into<String>) {
        let detail = detail.into();
        println!("[{}] {name}: {detail}", if ok { "PASS" } else { "FAIL" });
        self.checks.push((name.to_string(), ok, detail));
    }
}

struct Ctx {
    claude: PathBuf,
    dir: PathBuf,
    env: EnvMap,
    extra: Vec<String>,
    tap: smol::channel::Sender<String>,
}

impl Ctx {
    async fn spawn(
        &self,
        mode: PermissionMode,
        session: SessionArg,
    ) -> Result<(ClaudeProcess, Receiver<ClaudeEvent>), String> {
        let mut opts = SpawnOptions::new(
            self.claude.clone(),
            self.dir.clone(),
            self.env.clone(),
            mode,
            session,
        );
        opts.extra_args = self.extra.clone();
        opts.raw_tap = Some(self.tap.clone());
        ClaudeProcess::spawn(opts).await.map_err(|e| e.to_string())
    }
}

#[derive(Default, Debug)]
struct Turn {
    init_session_id: Option<String>,
    permission: Option<(String, String, Value)>,
    cancelled: Vec<String>,
    assistant_text: String,
    result: Option<TurnResult>,
    exited: bool,
}

/// Read events until `stop` says so (after folding the event into the turn).
async fn collect(
    rx: &Receiver<ClaudeEvent>,
    mut on_event: impl FnMut(&Incoming, &mut Turn) -> bool,
) -> Turn {
    let mut turn = Turn::default();
    let deadline = async {
        smol::Timer::after(TURN_TIMEOUT).await;
    };
    let body = async {
        while let Ok(ev) = rx.recv().await {
            match ev {
                ClaudeEvent::Exited(_) => {
                    turn.exited = true;
                    break;
                }
                ClaudeEvent::Message(m) => {
                    match &m {
                        Incoming::SystemInit { session_id, .. } => {
                            turn.init_session_id = Some(session_id.clone())
                        }
                        Incoming::CanUseTool { request_id, tool_name, input, .. } => {
                            turn.permission =
                                Some((request_id.clone(), tool_name.clone(), input.clone()))
                        }
                        Incoming::ControlCancel { request_id } => turn.cancelled.push(request_id.clone()),
                        Incoming::Assistant(a) => {
                            for b in &a.blocks {
                                if let protocol::AssistantBlock::Text(t) = b {
                                    turn.assistant_text.push_str(t);
                                }
                            }
                        }
                        Incoming::Result(r) => turn.result = Some(r.clone()),
                        _ => {}
                    }
                    if on_event(&m, &mut turn) {
                        break;
                    }
                }
            }
        }
    };
    smol::future::or(body, deadline).await;
    turn
}

fn is_result(m: &Incoming) -> bool {
    matches!(m, Incoming::Result(_))
}

async fn run() -> Result<Report, String> {
    let mut rep = Report::default();
    let env = env::resolve_login_env().await;
    let defaults = trlui_core::config::DefaultsConfig::default();
    let status = env::check_toolchain(env.clone(), &defaults).await;
    let claude = match &status.claude {
        ToolCheck::Ok { path, version } => {
            println!("claude {version} at {}", path.display());
            path.clone()
        }
        other => return Err(format!("claude unavailable: {other:?}")),
    };

    let model = std::env::var("PROBE_MODEL").unwrap_or_else(|_| "haiku".into());
    let extra_raw =
        std::env::var("PROBE_EXTRA_ARGS").unwrap_or_else(|_| "--strict-mcp-config".into());
    let mut extra: Vec<String> = extra_raw.split_whitespace().map(String::from).collect();
    extra.extend(["--model".into(), model]);

    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let (tap, tap_rx) = smol::channel::unbounded::<String>();
    let raw_path = std::env::var("PROBE_RAW_LOG")
        .map(PathBuf::from)
        .unwrap_or_else(|_| std::env::temp_dir().join("trlui_protocol_probe_raw.jsonl"));
    let raw_task = smol::spawn({
        let raw_path = raw_path.clone();
        async move {
            use std::io::Write;
            let mut f = std::fs::File::create(&raw_path).ok();
            while let Ok(line) = tap_rx.recv().await {
                if let Some(f) = f.as_mut() {
                    let _ = writeln!(f, "{line}");
                }
            }
        }
    });
    let ctx = Ctx {
        claude,
        dir: dir.path().to_path_buf(),
        env,
        extra,
        tap,
    };
    let quit = StopBudgets::quit();

    // ---- Process A: manual mode, session-id, several turns -------------
    let sid = ClaudeSessionId::new();
    let (a, rx_a) = ctx.spawn(PermissionMode::Manual, SessionArg::New(sid)).await?;
    rep.check("1. initialize handshake", true, "control_response received for trlui-1");

    // Turn 1: gated tool arrives as can_use_tool; allow it.
    a.send_prompt("Use the Write tool to create the file probe-1.txt containing exactly: hello. Then reply with the single word done.")
        .map_err(|e| e.to_string())?;
    let mut allowed_bash = false;
    let t1 = {
        let a = &a;
        collect(&rx_a, |m, _| {
            if let Incoming::CanUseTool { request_id, tool_name, input, .. } = m {
                allowed_bash = tool_name == "Write";
                let _ = a.allow(request_id, input);
            }
            is_result(m)
        })
        .await
    };
    rep.check(
        "1. can_use_tool for gated tool (manual mode)",
        allowed_bash && t1.result.is_some(),
        format!("permission={:?}", t1.permission.as_ref().map(|p| &p.1)),
    );
    rep.check(
        "5. --session-id keeps session_id in system/init",
        t1.init_session_id.as_deref() == Some(&sid.to_string()),
        format!("init session_id={:?} expected={sid}", t1.init_session_id),
    );
    let r1 = t1.result.clone();

    // Turn 2: interrupt while a prompt is pending, without answering it first.
    a.send_prompt("Use the Write tool to create the file probe-2.txt containing exactly: hello. Then reply with the single word done.")
        .map_err(|e| e.to_string())?;
    let mut pending = None;
    let _ = collect(&rx_a, |m, _| {
        if let Incoming::CanUseTool { request_id, .. } = m {
            pending = Some(request_id.clone());
            return true;
        }
        is_result(m)
    })
    .await;
    if pending.is_some() {
        a.send_raw(protocol::interrupt_request("probe-int-1")).map_err(|e| e.to_string())?;
        let t2 = collect(&rx_a, |m, _| is_result(m)).await;
        rep.check(
            "3. interrupt ends the turn with a result (prompt pending)",
            t2.result.is_some(),
            format!("result={:?}", t2.result.as_ref().map(|r| (&r.subtype, r.is_error))),
        );
        rep.check(
            "3. control_cancel_request for the pending prompt",
            !t2.cancelled.is_empty(),
            format!("cancelled={:?} pending={:?}", t2.cancelled, pending),
        );
    } else {
        rep.check("3. interrupt (prompt pending)", false, "no can_use_tool arrived in turn 2");
    }

    // Turn 3: deny-then-interrupt, the path Trlui's Stop uses.
    a.send_prompt("Use the Write tool to create the file probe-3.txt containing exactly: hello. Then reply with the single word done.")
        .map_err(|e| e.to_string())?;
    let mut pending = None;
    let _ = collect(&rx_a, |m, _| {
        if let Incoming::CanUseTool { request_id, .. } = m {
            pending = Some(request_id.clone());
            return true;
        }
        is_result(m)
    })
    .await;
    if pending.is_some() {
        a.interrupt().map_err(|e| e.to_string())?;
        let t3 = collect(&rx_a, |m, _| is_result(m)).await;
        rep.check(
            "3. deny + interrupt ends the turn with a result",
            t3.result.is_some(),
            format!("result={:?}", t3.result.as_ref().map(|r| (&r.subtype, r.is_error))),
        );
    } else {
        rep.check("3. deny + interrupt", false, "no can_use_tool arrived in turn 3");
    }

    // Turn 4: plain turn on the same process, to compare usage/cost with turn 1.
    a.send_prompt("Reply with the single word ok.").map_err(|e| e.to_string())?;
    let t4 = collect(&rx_a, |m, _| is_result(m)).await;
    let _ = (r1, t4);
    let out = a.stop(quit).await;
    println!("process A stopped: {out:?}");

    // ---- Process C: --resume keeps the session id ----------------------
    let (c, rx_c) = ctx.spawn(PermissionMode::Manual, SessionArg::Resume(sid)).await?;
    c.send_prompt("Reply with the single word ok.").map_err(|e| e.to_string())?;
    let tc = collect(&rx_c, |m, _| is_result(m)).await;
    rep.check(
        "5. --resume keeps session_id in system/init",
        tc.init_session_id.as_deref() == Some(&sid.to_string()),
        format!("init session_id={:?} expected={sid}", tc.init_session_id),
    );
    let _ = c.stop(quit).await;

    // ---- Process B: bypass mode, AskUserQuestion -----------------------
    let (b, rx_b) = ctx
        .spawn(PermissionMode::BypassPermissions, SessionArg::New(ClaudeSessionId::new()))
        .await?;
    b.send_prompt(
        "Use the AskUserQuestion tool to ask me one question: \"Which color?\" with header \"Color\" \
         and two options, \"Red\" and \"Blue\". After I answer, reply with exactly PICKED=<my answer>.",
    )
    .map_err(|e| e.to_string())?;
    let mut ask_input = None;
    let tb = {
        let b = &b;
        collect(&rx_b, |m, _| {
            if let Incoming::CanUseTool { request_id, tool_name, input, .. } = m {
                if tool_name == "AskUserQuestion" {
                    let question = input["questions"][0]["question"].as_str().unwrap_or("Which color?");
                    let mut updated = input.clone();
                    updated["answers"] = json!({ question: "Blue" });
                    ask_input = Some(input.clone());
                    let _ = b.allow(request_id, &updated);
                } else {
                    let _ = b.allow(request_id, input);
                }
            }
            is_result(m)
        })
        .await
    };
    rep.check(
        "1. can_use_tool for AskUserQuestion (bypassPermissions)",
        ask_input.is_some(),
        format!("input={}", ask_input.as_ref().map(|v| v.to_string()).unwrap_or_default()),
    );
    rep.check(
        "2. AskUserQuestion answers keyed by question text are accepted",
        tb.assistant_text.contains("Blue"),
        format!("assistant said: {:?}", tb.assistant_text),
    );
    let _ = b.stop(quit).await;

    drop(ctx);
    let _ = raw_task.await;
    check_stats(&mut rep, &raw_path);
    println!("raw stdout lines: {}", raw_path.display());
    Ok(rep)
}

fn main() {
    match smol::block_on(run()) {
        Ok(rep) => {
            let failed = rep.checks.iter().filter(|(_, ok, _)| !ok).count();
            println!("\n{} checks, {failed} failed", rep.checks.len());
            std::process::exit(if failed == 0 { 0 } else { 1 });
        }
        Err(e) => {
            eprintln!("probe aborted: {e}");
            std::process::exit(2);
        }
    }
}

/// §15 check #4 from the raw `result` lines of the first process (4 turns).
/// `modelUsage` sums every turn of the process, so it tells per-turn values
/// (`usage`) apart from cumulative ones (`total_cost_usd`).
fn check_stats(rep: &mut Report, raw_path: &std::path::Path) {
    let text = std::fs::read_to_string(raw_path).unwrap_or_default();
    let results: Vec<Value> = text
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(|v| v.get("total_cost_usd").is_some() && v.get("usage").is_some())
        .take(4)
        .collect();
    if results.len() < 4 {
        rep.check("4. usage/cost accounting", false, format!("only {} result lines", results.len()));
        return;
    }
    let model_sum = |v: &Value, key: &str| -> f64 {
        v["modelUsage"]
            .as_object()
            .map(|m| m.values().filter_map(|u| u[key].as_f64()).sum())
            .unwrap_or(0.0)
    };
    let mut usage_per_turn = true;
    let mut cost_cumulative = true;
    for i in 0..results.len() {
        let prev = |key: &str| if i == 0 { 0.0 } else { model_sum(&results[i - 1], key) };
        let out_delta = model_sum(&results[i], "outputTokens") - prev("outputTokens");
        let cache_delta = model_sum(&results[i], "cacheReadInputTokens") - prev("cacheReadInputTokens");
        let u = &results[i]["usage"];
        // Turn 1 also counts small side calls in modelUsage; compare from turn 2.
        usage_per_turn &= i == 0
            || (out_delta - u["output_tokens"].as_f64().unwrap_or(-1.0)).abs() < 1.0
            && (cache_delta - u["cache_read_input_tokens"].as_f64().unwrap_or(-1.0)).abs() < 1.0;
        let total = results[i]["total_cost_usd"].as_f64().unwrap_or(-1.0);
        cost_cumulative &= (total - model_sum(&results[i], "costUSD")).abs() < 1e-9
            && (i == 0 || total > results[i - 1]["total_cost_usd"].as_f64().unwrap_or(f64::MAX));
    }
    let costs: Vec<f64> = results.iter().map(|r| r["total_cost_usd"].as_f64().unwrap_or(0.0)).collect();
    rep.check(
        "4. result.usage is per turn",
        usage_per_turn,
        "each usage equals the turn's share of the cumulative modelUsage totals",
    );
    rep.check(
        "4. result.total_cost_usd is cumulative per process",
        cost_cumulative,
        format!("total_cost_usd over 4 turns: {costs:?}"),
    );
}
