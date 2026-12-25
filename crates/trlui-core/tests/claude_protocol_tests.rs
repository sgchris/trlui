//! Headless protocol, shutdown, resume and crash tests against `fake_claude`.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::json;
use smol::channel::Receiver;
use tempfile::TempDir;
use trlui_core::claude::models::fetch_models;
use trlui_core::claude::protocol::{AssistantBlock, Incoming};
use trlui_core::claude::{
    ClaudeError, ClaudeEvent, ClaudeProcess, ExitInfo, ExitIntent, SessionArg, SpawnOptions,
    StopBudgets, StopStage, TurnStatsAccumulator, classify_failure_hints,
};
use trlui_core::config::PermissionMode;
use trlui_core::env::{EnvMap, ToolCheck};
use trlui_core::ids::ClaudeSessionId;

const FAKE: &str = env!("CARGO_BIN_EXE_fake_claude");

struct Harness {
    dir: TempDir,
}

impl Harness {
    fn new() -> Self {
        Self { dir: tempfile::tempdir().unwrap() }
    }

    fn file(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn env(&self, mode: Option<&str>) -> EnvMap {
        let mut env: EnvMap = std::env::vars().collect();
        env.insert("FAKE_CLAUDE_ARGS_FILE".into(), self.file("args.txt").display().to_string());
        env.insert("FAKE_CLAUDE_LOG".into(), self.file("log.txt").display().to_string());
        env.insert("FAKE_CLAUDE_PID_FILE".into(), self.file("pid.txt").display().to_string());
        if let Some(m) = mode {
            env.insert("FAKE_CLAUDE_MODE".into(), m.into());
        }
        env
    }

    fn opts(&self, mode: Option<&str>, session: SessionArg) -> SpawnOptions {
        let mut o = SpawnOptions::new(
            PathBuf::from(FAKE),
            self.dir.path().to_path_buf(),
            self.env(mode),
            PermissionMode::Manual,
            session,
        );
        o.handshake_timeout = Duration::from_secs(10);
        o
    }

    async fn spawn(&self) -> (ClaudeProcess, Receiver<ClaudeEvent>) {
        self.spawn_with(self.opts(None, SessionArg::New(ClaudeSessionId::new()))).await
    }

    async fn spawn_with(&self, opts: SpawnOptions) -> (ClaudeProcess, Receiver<ClaudeEvent>) {
        ClaudeProcess::spawn(opts).await.expect("spawn")
    }

    fn log(&self) -> Vec<String> {
        std::fs::read_to_string(self.file("log.txt"))
            .unwrap_or_default()
            .lines()
            .map(String::from)
            .collect()
    }
}

fn run<T>(fut: impl Future<Output = T>) -> T {
    smol::block_on(async {
        smol::future::or(fut, async {
            smol::Timer::after(Duration::from_secs(60)).await;
            panic!("test timed out");
        })
        .await
    })
}

/// Events up to and including the first one matching `stop`.
async fn until(rx: &Receiver<ClaudeEvent>, stop: impl Fn(&ClaudeEvent) -> bool) -> Vec<ClaudeEvent> {
    let mut out = Vec::new();
    while let Ok(ev) = rx.recv().await {
        let done = stop(&ev);
        out.push(ev);
        if done {
            return out;
        }
    }
    panic!("event stream ended early: {out:?}");
}

fn is_result(ev: &ClaudeEvent) -> bool {
    matches!(ev, ClaudeEvent::Message(Incoming::Result(_)))
}

fn is_exit(ev: &ClaudeEvent) -> bool {
    matches!(ev, ClaudeEvent::Exited(_))
}

fn msgs(events: &[ClaudeEvent]) -> Vec<&Incoming> {
    events
        .iter()
        .filter_map(|e| match e {
            ClaudeEvent::Message(m) => Some(m),
            _ => None,
        })
        .collect()
}

fn exit_info(events: &[ClaudeEvent]) -> &ExitInfo {
    match events.last() {
        Some(ClaudeEvent::Exited(i)) => i,
        other => panic!("expected Exited, got {other:?}"),
    }
}

fn tiny_budgets() -> StopBudgets {
    StopBudgets {
        interrupt: Duration::from_millis(500),
        eof: Duration::from_millis(500),
        sigterm: Duration::from_millis(1500),
    }
}

fn read_lines(path: &Path) -> Vec<String> {
    std::fs::read_to_string(path).unwrap_or_default().lines().map(String::from).collect()
}

#[test]
fn spawn_args_match_spec_and_never_bare() {
    run(async {
        let h = Harness::new();
        let id = ClaudeSessionId::new();
        let (p, _rx) = h.spawn_with(h.opts(None, SessionArg::New(id))).await;
        p.stop(tiny_budgets()).await;
        let (p, _rx) = h.spawn_with(h.opts(None, SessionArg::Resume(id))).await;
        p.stop(tiny_budgets()).await;
        let args = read_lines(&h.file("args.txt"));
        assert_eq!(args.len(), 2);
        assert_eq!(
            args[0],
            format!(
                "-p --input-format stream-json --output-format stream-json --verbose \
                 --include-partial-messages --permission-mode manual --permission-prompts host \
                 --permission-prompt-tool stdio --session-id {id}"
            )
        );
        assert!(args[1].ends_with(&format!("--resume {id}")));
        assert!(!args[1].contains("--session-id"));
        assert!(args.iter().all(|a| !a.contains("--bare")));
    });
}

#[test]
fn multi_turn_streaming_and_stats() {
    run(async {
        let h = Harness::new();
        let (p, rx) = h.spawn().await;
        let mut acc = TurnStatsAccumulator::default();

        p.send_prompt("stream one").unwrap();
        assert!(p.is_turn_running());
        let t1 = until(&rx, is_result).await;
        let m = msgs(&t1);
        // Unparseable line skipped; deltas then the finalized message, then tool result.
        assert!(matches!(m[0], Incoming::SystemInit { session_id, .. } if !session_id.is_empty()));
        assert!(matches!(m[1], Incoming::MessageStart { message_id, .. } if message_id == "m1"));
        assert!(matches!(m[2], Incoming::TextDelta { text, .. } if text == "Hel"));
        assert!(matches!(m[3], Incoming::TextDelta { text, .. } if text == "lo"));
        let Incoming::Assistant(a) = m[4] else { panic!("{:?}", m[4]) };
        assert_eq!(a.message_id, "m1");
        assert_eq!(a.blocks[0], AssistantBlock::Text("Hello".into()));
        assert!(matches!(&a.blocks[1], AssistantBlock::ToolUse { id, name, .. } if id == "tu1" && name == "Bash"));
        let Incoming::ToolResults { results, .. } = m[5] else { panic!() };
        assert_eq!((results[0].tool_use_id.as_str(), results[0].content.as_str()), ("tu1", "a.txt"));
        let Incoming::Result(r1) = m.last().unwrap() else { panic!() };
        assert!(!p.is_turn_running());
        let s1 = acc.accept(r1);
        assert_eq!(s1.usage.input_tokens, 10);
        assert!((s1.cost_usd - 0.01).abs() < 1e-9);

        // Second turn on the same process: cost is cumulative, usage per turn.
        p.send_prompt("stream two").unwrap();
        let t2 = until(&rx, is_result).await;
        let Some(Incoming::Result(r2)) = msgs(&t2).last().copied().cloned() else { panic!() };
        assert!((r2.total_cost_usd.unwrap() - 0.02).abs() < 1e-9);
        let s2 = acc.accept(&r2);
        assert_eq!(s2.usage.output_tokens, 5);
        assert!((s2.cost_usd - 0.01).abs() < 1e-9);

        p.stop(tiny_budgets()).await;
    });
}

#[test]
fn subagent_parent_tool_use_id() {
    run(async {
        let h = Harness::new();
        let (p, rx) = h.spawn().await;
        p.send_prompt("subagent go").unwrap();
        let evs = until(&rx, is_result).await;
        let m = msgs(&evs);
        let nested: Vec<_> = m
            .iter()
            .filter_map(|i| match i {
                Incoming::Assistant(a) if a.parent_tool_use_id.is_some() => Some(a),
                _ => None,
            })
            .collect();
        assert_eq!(nested.len(), 1);
        assert_eq!(nested[0].parent_tool_use_id.as_deref(), Some("task1"));
        assert!(m.iter().any(|i| matches!(i,
            Incoming::ToolResults { parent_tool_use_id: Some(p), .. } if p == "task1")));
        p.stop(tiny_budgets()).await;
    });
}

#[test]
fn ask_user_question_answers_roundtrip() {
    run(async {
        let h = Harness::new();
        let (p, rx) = h.spawn().await;
        p.send_prompt("ask me").unwrap();
        let evs = until(&rx, |e| matches!(e, ClaudeEvent::Message(Incoming::CanUseTool { .. }))).await;
        let Some(ClaudeEvent::Message(Incoming::CanUseTool { request_id, tool_name, input, .. })) =
            evs.last().cloned()
        else {
            panic!()
        };
        assert_eq!(tool_name, "AskUserQuestion");
        assert_eq!(request_id, "ask-1");
        let mut updated = input.clone();
        updated["answers"] = json!({"Which color?": "Blue"});
        p.allow(&request_id, &updated).unwrap();
        let rest = until(&rx, is_result).await;
        assert!(msgs(&rest).iter().any(|m| matches!(m,
            Incoming::Assistant(a) if a.blocks == vec![AssistantBlock::Text("PICKED=Blue".into())])));
        p.stop(tiny_budgets()).await;
    });
}

#[test]
fn generic_tool_allow_and_deny() {
    run(async {
        let h = Harness::new();
        let (p, rx) = h.spawn().await;

        p.send_prompt("perm please").unwrap();
        let evs = until(&rx, |e| matches!(e, ClaudeEvent::Message(Incoming::CanUseTool { .. }))).await;
        let Some(ClaudeEvent::Message(Incoming::CanUseTool { request_id, input, .. })) = evs.last().cloned() else {
            panic!()
        };
        p.allow(&request_id, &input).unwrap();
        let rest = until(&rx, is_result).await;
        assert!(msgs(&rest).iter().any(|m| matches!(m,
            Incoming::ToolResults { results, .. } if results[0].content == "edited")));

        p.send_prompt("perm again").unwrap();
        let evs = until(&rx, |e| matches!(e, ClaudeEvent::Message(Incoming::CanUseTool { .. }))).await;
        let Some(ClaudeEvent::Message(Incoming::CanUseTool { request_id, .. })) = evs.last().cloned() else {
            panic!()
        };
        p.deny(&request_id, "Denied by user").unwrap();
        let rest = until(&rx, is_result).await;
        assert!(msgs(&rest).iter().any(|m| matches!(m,
            Incoming::Assistant(a) if a.blocks == vec![AssistantBlock::Text("denied: Denied by user".into())])));
        p.stop(tiny_budgets()).await;
    });
}

#[test]
fn interrupt_while_waiting_denies_first() {
    run(async {
        let h = Harness::new();
        let (p, rx) = h.spawn().await;
        p.send_prompt("ask me").unwrap();
        until(&rx, |e| matches!(e, ClaudeEvent::Message(Incoming::CanUseTool { .. }))).await;
        p.interrupt().unwrap();
        until(&rx, is_result).await;
        // Give the fake a moment to log the interrupt that followed the deny.
        smol::Timer::after(Duration::from_millis(200)).await;
        let log = h.log();
        let deny = log.iter().position(|l| l == "control_response:deny").expect("deny sent");
        let interrupt = log.iter().position(|l| l == "control_request:interrupt").expect("interrupt sent");
        assert!(deny < interrupt, "{log:?}");
        p.stop(tiny_budgets()).await;
    });
}

#[test]
fn control_cancel_request_clears_pending() {
    run(async {
        let h = Harness::new();
        let (p, rx) = h.spawn().await;
        p.send_prompt("ask me").unwrap();
        until(&rx, |e| matches!(e, ClaudeEvent::Message(Incoming::CanUseTool { .. }))).await;
        // A bare interrupt (no deny first) makes the CLI cancel the prompt.
        p.send_raw(trlui_core::claude::protocol::interrupt_request("trlui-x")).unwrap();
        let evs = until(&rx, is_result).await;
        assert!(msgs(&evs).iter().any(|m| matches!(m,
            Incoming::ControlCancel { request_id } if request_id == "ask-1")));
        let Incoming::Result(r) = msgs(&evs).last().copied().unwrap() else { panic!() };
        assert!(r.is_error);
        assert!(!p.is_turn_running());
        p.stop(tiny_budgets()).await;
    });
}

#[test]
fn interrupt_while_running_ends_turn() {
    run(async {
        let h = Harness::new();
        let (p, rx) = h.spawn().await;
        p.send_prompt("slow go").unwrap();
        until(&rx, |e| matches!(e, ClaudeEvent::Message(Incoming::TextDelta { .. }))).await;
        p.interrupt().unwrap();
        let evs = until(&rx, is_result).await;
        let Incoming::Result(r) = msgs(&evs).last().copied().unwrap() else { panic!() };
        assert_eq!(r.subtype.as_deref(), Some("error_during_execution"));
        // The process is still usable afterwards.
        p.send_prompt("plain").unwrap();
        until(&rx, is_result).await;
        p.stop(tiny_budgets()).await;
    });
}

#[test]
fn stop_running_turn_interrupts_then_exits_cleanly() {
    run(async {
        let h = Harness::new();
        let (p, rx) = h.spawn().await;
        p.send_prompt("slow go").unwrap();
        until(&rx, |e| matches!(e, ClaudeEvent::Message(Incoming::TextDelta { .. }))).await;
        let out = p.stop(StopBudgets::single()).await;
        assert!(out.had_turn && out.turn_ended_with_result);
        assert_eq!(out.stage, StopStage::Graceful);
        let evs = until(&rx, is_exit).await;
        let info = exit_info(&evs);
        assert_eq!(info.intent, ExitIntent::Stop);
        assert!(info.success);
        assert!(p.has_exited());
        // Stopping again is a no-op.
        assert_eq!(p.stop(tiny_budgets()).await.stage, StopStage::AlreadyExited);
    });
}

#[test]
fn stop_while_waiting_denies_then_interrupts() {
    run(async {
        let h = Harness::new();
        let (p, rx) = h.spawn().await;
        p.send_prompt("perm please").unwrap();
        until(&rx, |e| matches!(e, ClaudeEvent::Message(Incoming::CanUseTool { .. }))).await;
        let out = p.stop(StopBudgets::single()).await;
        assert!(out.had_turn && out.turn_ended_with_result);
        let log = h.log();
        let deny = log.iter().position(|l| l == "control_response:deny").unwrap();
        let interrupt = log.iter().position(|l| l == "control_request:interrupt").unwrap();
        assert!(deny < interrupt, "{log:?}");
    });
}

#[test]
fn stop_idle_closes_stdin() {
    run(async {
        let h = Harness::new();
        let (p, rx) = h.spawn().await;
        let out = p.stop(StopBudgets::single()).await;
        assert!(!out.had_turn);
        assert_eq!(out.stage, StopStage::Graceful);
        let evs = until(&rx, is_exit).await;
        assert_eq!(exit_info(&evs).intent, ExitIntent::Stop);
        assert!(matches!(p.send_prompt("x"), Err(ClaudeError::NotRunning)));
    });
}

#[cfg(unix)]
fn pid_alive(pid: i32) -> bool {
    use nix::sys::signal::kill;
    use nix::unistd::Pid;
    kill(Pid::from_raw(pid), None).is_ok()
}

#[cfg(unix)]
async fn wait_for_pid(path: &Path) -> i32 {
    for _ in 0..100 {
        if let Some(pid) = std::fs::read_to_string(path).ok().and_then(|s| s.trim().parse().ok()) {
            return pid;
        }
        smol::Timer::after(Duration::from_millis(50)).await;
    }
    panic!("no pid in {}", path.display());
}

#[cfg(unix)]
async fn wait_dead(pid: i32) -> bool {
    for _ in 0..100 {
        if !pid_alive(pid) {
            return true;
        }
        smol::Timer::after(Duration::from_millis(50)).await;
    }
    false
}

#[cfg(unix)]
#[test]
fn unresponsive_process_group_is_killed() {
    run(async {
        let h = Harness::new();
        let (p, rx) = h.spawn().await;
        p.send_prompt("hang now").unwrap();
        until(&rx, |e| matches!(e, ClaudeEvent::Message(Incoming::TextDelta { .. }))).await;
        // Wait for the SIGTERM-ignoring grandchild to record its pid.
        let grandchild = wait_for_pid(&h.file("pid.txt")).await;
        assert!(pid_alive(grandchild));

        let out = p.stop(tiny_budgets()).await;
        assert!(out.had_turn && !out.turn_ended_with_result);
        assert!(matches!(out.stage, StopStage::Terminated | StopStage::Killed), "{out:?}");

        assert!(wait_dead(grandchild).await, "grandchild {grandchild} survived the group kill");
        let evs = until(&rx, is_exit).await;
        assert_eq!(exit_info(&evs).intent, ExitIntent::Stop);
        assert!(!exit_info(&evs).success);
    });
}

#[test]
fn init_with_different_session_id() {
    run(async {
        let h = Harness::new();
        let id = ClaudeSessionId::new();
        let (p, rx) = h.spawn_with(h.opts(Some("other_session"), SessionArg::Resume(id))).await;
        p.send_prompt("plain").unwrap();
        let evs = until(&rx, is_result).await;
        let Incoming::SystemInit { session_id, .. } = msgs(&evs)[0] else { panic!() };
        assert_eq!(session_id, "other-session-id");
        assert_ne!(session_id, &id.to_string());
        p.stop(tiny_budgets()).await;
    });
}

#[test]
fn mid_turn_crash_reports_stderr_tail_and_hints() {
    run(async {
        let h = Harness::new();
        let (p, rx) = h.spawn().await;
        p.send_prompt("crash now").unwrap();
        let evs = until(&rx, is_exit).await;
        let info = exit_info(&evs);
        assert!(info.turn_was_running);
        assert_eq!(info.intent, ExitIntent::None);
        assert_eq!(info.code, Some(1));
        assert!(!info.success);
        assert!(info.stderr_tail.len() <= 4096);
        assert!(info.stderr_tail.len() > 3000, "tail is the last 4 KB, not a short excerpt");
        assert!(info.stderr_tail.trim_end().ends_with("Not logged in · Please run /login"));
        let ok = ToolCheck::Ok {
            path: PathBuf::from("claude"),
            version: trlui_core::env::MIN_CLAUDE,
        };
        let hints = classify_failure_hints("", &info.stderr_tail, &ok);
        assert_eq!(hints.len(), 1);
        assert_eq!(hints[0].message, "Run `claude` in a terminal and sign in.");
        assert!(matches!(p.send_prompt("x"), Err(ClaudeError::NotRunning)));
    });
}

#[test]
fn idle_timeout_exits_cleanly_and_resume_works() {
    run(async {
        let h = Harness::new();
        let id = ClaudeSessionId::new();
        let mut opts = h.opts(None, SessionArg::New(id));
        opts.idle_timeout = Duration::from_millis(300);
        let (p, rx) = h.spawn_with(opts).await;
        p.send_prompt("plain").unwrap();
        until(&rx, is_result).await;
        let evs = until(&rx, is_exit).await;
        let info = exit_info(&evs);
        assert_eq!(info.intent, ExitIntent::IdleTimeout);
        assert!(info.success);
        assert!(!info.turn_was_running);

        let (p2, rx2) = h.spawn_with(h.opts(None, SessionArg::Resume(id))).await;
        p2.send_prompt("plain").unwrap();
        until(&rx2, is_result).await;
        let args = read_lines(&h.file("args.txt"));
        assert!(args[1].ends_with(&format!("--resume {id}")), "{args:?}");
        p2.stop(tiny_budgets()).await;
    });
}

#[test]
fn idle_timer_does_not_fire_during_a_turn() {
    run(async {
        let h = Harness::new();
        let mut opts = h.opts(None, SessionArg::New(ClaudeSessionId::new()));
        opts.idle_timeout = Duration::from_millis(300);
        let (p, rx) = h.spawn_with(opts).await;
        p.send_prompt("slow go").unwrap();
        until(&rx, |e| matches!(e, ClaudeEvent::Message(Incoming::TextDelta { .. }))).await;
        smol::Timer::after(Duration::from_millis(900)).await;
        assert!(!p.has_exited());
        p.interrupt().unwrap();
        until(&rx, is_result).await;
        // Idle again: now the timer may expire.
        let evs = until(&rx, is_exit).await;
        assert_eq!(exit_info(&evs).intent, ExitIntent::IdleTimeout);
    });
}

#[test]
fn handshake_timeout_kills_process() {
    run(async {
        let h = Harness::new();
        let mut opts = h.opts(Some("no_handshake"), SessionArg::New(ClaudeSessionId::new()));
        opts.handshake_timeout = Duration::from_millis(400);
        let started = std::time::Instant::now();
        let err = ClaudeProcess::spawn(opts).await.err().expect("must fail");
        assert!(matches!(err, ClaudeError::HandshakeTimeout(_)), "{err:?}");
        assert!(started.elapsed() < Duration::from_secs(8));
    });
}

#[test]
fn early_exit_during_handshake_reports_stderr() {
    run(async {
        let h = Harness::new();
        let opts = h.opts(Some("exit_early"), SessionArg::New(ClaudeSessionId::new()));
        let err = ClaudeProcess::spawn(opts).await.err().expect("must fail");
        let ClaudeError::ExitedEarly { stderr_tail } = &err else { panic!("{err:?}") };
        assert!(stderr_tail.contains("Not logged in"));
    });
}

#[test]
fn missing_binary_is_a_spawn_error() {
    run(async {
        let h = Harness::new();
        let mut opts = h.opts(None, SessionArg::New(ClaudeSessionId::new()));
        opts.claude_path = h.file("no-such-claude");
        let err = ClaudeProcess::spawn(opts).await.err().expect("must fail");
        assert!(matches!(err, ClaudeError::Spawn(_)), "{err:?}");
    });
}

#[test]
fn kill_now_ends_a_hung_turn_quickly() {
    run(async {
        let h = Harness::new();
        let (p, rx) = h.spawn().await;
        p.send_prompt("hang now").unwrap();
        until(&rx, |e| matches!(e, ClaudeEvent::Message(Incoming::TextDelta { .. }))).await;
        let t = std::time::Instant::now();
        p.kill_now();
        let evs = until(&rx, is_exit).await;
        assert_eq!(exit_info(&evs).intent, ExitIntent::Stop);
        assert!(t.elapsed() < Duration::from_secs(2));
    });
}

#[cfg(unix)]
#[test]
fn dropping_spawn_future_kills_child() {
    run(async {
        let h = Harness::new();
        let mut opts = h.opts(Some("no_handshake"), SessionArg::New(ClaudeSessionId::new()));
        opts.env.insert("FAKE_CLAUDE_SELF_PID_FILE".into(), h.file("self.txt").display().to_string());
        let task = smol::spawn(ClaudeProcess::spawn(opts));
        let pid = wait_for_pid(&h.file("self.txt")).await;
        drop(task);
        assert!(wait_dead(pid).await, "child {pid} survived a cancelled spawn");
    });
}

#[test]
fn model_effort_and_bypass_flags_are_passed_only_when_set() {
    let h = Harness::new();
    let mut o = h.opts(None, SessionArg::New(ClaudeSessionId::new()));
    let plain = o.build_args().join(" ");
    for flag in ["--model", "--effort", "--allow-dangerously-skip-permissions"] {
        assert!(!plain.contains(flag), "{plain}");
    }
    o.model = Some("opus".into());
    o.effort = Some("low".into());
    o.allow_bypass = true;
    let args = o.build_args().join(" ");
    assert!(args.contains("--model opus --effort low"), "{args}");
    assert!(args.contains("--allow-dangerously-skip-permissions"), "{args}");
}

#[test]
fn fetch_models_reads_the_handshake() {
    run(async {
        let h = Harness::new();
        let models = fetch_models(PathBuf::from(FAKE), h.env(None), h.dir.path().to_path_buf())
            .await
            .unwrap();
        assert_eq!(models[0].value, "default");
        assert_eq!(models[1].value, "opus");
        assert_eq!(models[1].display_name, "Opus");
        assert_eq!(models[1].effort_levels, ["low", "high"]);
        assert!(!models[1].older);
        assert!(models[2].older && models[2].effort_levels.is_empty());
        let args = read_lines(&h.file("args.txt"));
        assert!(args[0].contains("--no-session-persistence"), "{args:?}");
        assert!(args[0].contains("--strict-mcp-config"), "{args:?}");
        assert_eq!(h.log(), ["control_request:initialize"]);
    });
}

#[test]
fn approving_a_plan_switches_the_mode() {
    run(async {
        let h = Harness::new();
        let (p, rx) = h.spawn().await;
        p.send_prompt("plan it").unwrap();
        until(&rx, |e| matches!(e, ClaudeEvent::Message(Incoming::CanUseTool { .. }))).await;
        p.allow_with_mode("plan-1", &json!({"plan":"do it"}), PermissionMode::BypassPermissions)
            .unwrap();
        let events = until(&rx, is_result).await;
        assert!(msgs(&events).iter().any(|m| matches!(m,
            Incoming::ModeChanged { mode } if mode == "bypassPermissions")));
        p.stop(tiny_budgets()).await;
    });
}
