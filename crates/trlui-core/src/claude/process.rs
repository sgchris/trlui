//! Spawning and supervising one `claude` process (Spec §8.1).

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use smol::channel::{Receiver, Sender};
use smol::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use smol::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command, Stdio};

use super::protocol::{self, Incoming, INIT_REQUEST_ID};
use super::ring_buffer::{STDERR_TAIL_BYTES, StderrRingBuffer};
use super::shutdown::{self, StopOutcome};
use super::{ClaudeError, ClaudeEvent, ExitInfo, ExitIntent, StopBudgets};
use crate::config::PermissionMode;
use crate::env::EnvMap;
use crate::ids::ClaudeSessionId;

/// Grace period for the pipe readers after the process exits.
const DRAIN_TIMEOUT: Duration = Duration::from_millis(500);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionArg {
    /// First spawn: `--session-id <uuid>`.
    New(ClaudeSessionId),
    /// Later spawns: `--resume <uuid>`.
    Resume(ClaudeSessionId),
}

impl SessionArg {
    pub fn id(&self) -> ClaudeSessionId {
        match self {
            Self::New(id) | Self::Resume(id) => *id,
        }
    }
}

#[derive(Debug, Clone)]
pub struct SpawnOptions {
    pub claude_path: PathBuf,
    pub worktree: PathBuf,
    /// The resolved login environment; the child gets exactly this.
    pub env: EnvMap,
    pub permission_mode: PermissionMode,
    /// `--model`; `None` leaves Claude's default.
    pub model: Option<String>,
    /// `--effort`; `None` leaves Claude's default.
    pub effort: Option<String>,
    /// Lets the running session switch to `bypassPermissions` later.
    pub allow_bypass: bool,
    pub session: SessionArg,
    pub idle_timeout: Duration,
    pub handshake_timeout: Duration,
    /// Appended after the standard arguments (diagnostics and tests).
    pub extra_args: Vec<String>,
    /// Receives every raw stdout line (diagnostics and protocol probing).
    pub raw_tap: Option<Sender<String>>,
}

impl SpawnOptions {
    pub fn new(
        claude_path: PathBuf,
        worktree: PathBuf,
        env: EnvMap,
        permission_mode: PermissionMode,
        session: SessionArg,
    ) -> Self {
        Self {
            claude_path,
            worktree,
            env,
            permission_mode,
            model: None,
            effort: None,
            allow_bypass: false,
            session,
            idle_timeout: Duration::from_secs(30 * 60),
            handshake_timeout: Duration::from_secs(10),
            extra_args: Vec::new(),
            raw_tap: None,
        }
    }

    pub fn with_idle_timeout_minutes(mut self, minutes: u32) -> Self {
        self.idle_timeout = Duration::from_secs(u64::from(minutes) * 60);
        self
    }

    /// Arguments exactly as in Spec §8.1. Never `--bare`.
    pub fn build_args(&self) -> Vec<String> {
        let mut args: Vec<String> = [
            "-p",
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--verbose",
            "--include-partial-messages",
            "--permission-mode",
            self.permission_mode.as_cli_arg(),
            "--permission-prompts",
            "host",
            // Without this the CLI omits AskUserQuestion and the plan-mode tools in -p mode.
            "--permission-prompt-tool",
            "stdio",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        if let Some(m) = &self.model {
            args.extend(["--model".into(), m.clone()]);
        }
        if let Some(e) = &self.effort {
            args.extend(["--effort".into(), e.clone()]);
        }
        if self.allow_bypass {
            args.push("--allow-dangerously-skip-permissions".into());
        }
        match self.session {
            SessionArg::New(id) => args.extend(["--session-id".into(), id.to_string()]),
            SessionArg::Resume(id) => args.extend(["--resume".into(), id.to_string()]),
        }
        args.extend(self.extra_args.iter().cloned());
        args
    }
}

#[derive(Debug, Default)]
pub(crate) struct State {
    pub turn_running: bool,
    pub pending: Vec<String>,
    pub intent: Option<ExitIntent>,
    /// Set once the process has exited and its output is drained.
    pub exited: bool,
}

enum IdleCmd {
    Start,
    Cancel,
}

pub(crate) struct Inner {
    pub pid: Option<u32>,
    pub claude_session_id: String,
    stdin_tx: Mutex<Option<Sender<String>>>,
    pub state: Mutex<State>,
    stderr: Mutex<StderrRingBuffer>,
    next_request: AtomicU64,
    kill_tx: Sender<()>,
    idle_tx: Sender<IdleCmd>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Inner {
    pub fn state(&self) -> MutexGuard<'_, State> {
        lock(&self.state)
    }

    pub fn turn_running(&self) -> bool {
        self.state().turn_running
    }

    pub fn has_exited(&self) -> bool {
        self.state().exited
    }

    pub fn set_intent(&self, intent: ExitIntent) {
        let mut s = self.state();
        if s.intent.is_none() {
            s.intent = Some(intent);
        }
    }

    pub fn next_request_id(&self) -> String {
        format!("trlui-{}", self.next_request.fetch_add(1, Ordering::SeqCst))
    }

    pub fn stderr_tail(&self) -> String {
        lock(&self.stderr).tail_utf8(STDERR_TAIL_BYTES)
    }

    pub fn send_line(&self, line: String) -> Result<(), ClaudeError> {
        let guard = lock(&self.stdin_tx);
        let tx = guard.as_ref().ok_or(ClaudeError::NotRunning)?;
        tx.try_send(line).map_err(|_| ClaudeError::NotRunning)
    }

    /// Close stdin so the process exits cleanly once the queue is flushed.
    pub fn close_stdin(&self) {
        if let Some(tx) = lock(&self.stdin_tx).take() {
            tx.close();
        }
    }

    /// Deny every pending `can_use_tool` request and forget them.
    pub fn deny_pending(&self) {
        let pending = std::mem::take(&mut self.state().pending);
        for id in pending {
            let _ = self.send_line(protocol::deny_response(&id, "Denied by user"));
        }
    }

    pub fn send_interrupt(&self) -> Result<(), ClaudeError> {
        let id = self.next_request_id();
        self.send_line(protocol::interrupt_request(&id))
    }

    /// Ask the supervisor to kill the child (the only kill on Windows).
    pub fn request_kill(&self) {
        let _ = self.kill_tx.try_send(());
    }

    fn idle(&self, cmd: IdleCmd) {
        let _ = self.idle_tx.try_send(cmd);
    }
}

/// Poll `cond` until it holds or `timeout` passes.
pub(crate) async fn wait_until(timeout: Duration, cond: impl Fn() -> bool) -> bool {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        if cond() {
            return true;
        }
        if std::time::Instant::now() >= deadline {
            return false;
        }
        smol::Timer::after(Duration::from_millis(10)).await;
    }
}

/// Kills the child if `spawn` is dropped before the handshake succeeds.
struct SpawnGuard(Option<Arc<Inner>>);

impl Drop for SpawnGuard {
    fn drop(&mut self) {
        if let Some(inner) = &self.0 {
            inner.set_intent(ExitIntent::Stop);
            shutdown::hard_kill(inner);
        }
    }
}

/// Handle to one running `claude` process. Dropping it closes stdin, so the
/// process exits on its own; use [`ClaudeProcess::stop`] for a bounded stop.
pub struct ClaudeProcess {
    inner: Arc<Inner>,
}

impl Drop for ClaudeProcess {
    fn drop(&mut self) {
        self.inner.close_stdin();
    }
}

impl ClaudeProcess {
    /// Spawn, run the `initialize` handshake, and start the idle timer.
    /// Dropping the future before it resolves kills the child and its group.
    pub async fn spawn(
        opts: SpawnOptions,
    ) -> Result<(ClaudeProcess, Receiver<ClaudeEvent>), ClaudeError> {
        let mut std_cmd = std::process::Command::new(&opts.claude_path);
        std_cmd
            .args(opts.build_args())
            .current_dir(&opts.worktree)
            .env_clear()
            .envs(&opts.env);
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            // New process group so signals reach tool subprocesses too.
            std_cmd.process_group(0);
        }
        let mut cmd = Command::from(std_cmd);
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let mut child = cmd.spawn().map_err(ClaudeError::Spawn)?;
        let stdin = child.stdin.take().expect("piped stdin");
        let stdout = child.stdout.take().expect("piped stdout");
        let stderr = child.stderr.take().expect("piped stderr");

        let (stdin_tx, stdin_rx) = smol::channel::unbounded::<String>();
        let (kill_tx, kill_rx) = smol::channel::bounded::<()>(1);
        let (idle_tx, idle_rx) = smol::channel::unbounded::<IdleCmd>();
        let (events_tx, events_rx) = smol::channel::unbounded::<ClaudeEvent>();
        let (hs_tx, hs_rx) = smol::channel::bounded::<()>(1);

        let inner = Arc::new(Inner {
            pid: child.id().into(),
            claude_session_id: opts.session.id().to_string(),
            stdin_tx: Mutex::new(Some(stdin_tx)),
            state: Mutex::new(State::default()),
            stderr: Mutex::new(StderrRingBuffer::default()),
            next_request: AtomicU64::new(2),
            kill_tx,
            idle_tx,
        });

        smol::spawn(write_stdin(stdin, stdin_rx)).detach();
        let stderr_task = smol::spawn(read_stderr(stderr, inner.clone()));
        let stdout_task = smol::spawn(read_stdout(
            stdout,
            inner.clone(),
            events_tx.clone(),
            hs_tx,
            opts.raw_tap.clone(),
        ));
        smol::spawn(supervise(
            child,
            inner.clone(),
            kill_rx,
            stdout_task,
            stderr_task,
            events_tx,
        ))
        .detach();
        smol::spawn(idle_task(inner.clone(), idle_rx, opts.idle_timeout)).detach();

        let mut guard = SpawnGuard(Some(inner.clone()));
        let process = ClaudeProcess { inner };
        let _ = process
            .inner
            .send_line(protocol::initialize_request(INIT_REQUEST_ID));

        let outcome = smol::future::or(
            async { hs_rx.recv().await.map_err(|_| ()) },
            async {
                smol::Timer::after(opts.handshake_timeout).await;
                Err(())
            },
        )
        .await;

        if outcome.is_err() {
            let exited_early = process.inner.has_exited()
                || wait_until(Duration::from_millis(200), || process.inner.has_exited()).await;
            process.inner.set_intent(ExitIntent::Stop);
            if !exited_early {
                shutdown::hard_kill(&process.inner);
                wait_until(Duration::from_secs(2), || process.inner.has_exited()).await;
            }
            guard.0 = None;
            return Err(if exited_early {
                ClaudeError::ExitedEarly {
                    stderr_tail: process.inner.stderr_tail(),
                }
            } else {
                ClaudeError::HandshakeTimeout(opts.handshake_timeout)
            });
        }
        process.inner.idle(IdleCmd::Start);
        guard.0 = None;
        Ok((process, events_rx))
    }

    pub fn pid(&self) -> Option<u32> {
        self.inner.pid
    }

    pub fn claude_session_id(&self) -> &str {
        &self.inner.claude_session_id
    }

    pub fn is_turn_running(&self) -> bool {
        self.inner.turn_running()
    }

    pub fn has_exited(&self) -> bool {
        self.inner.has_exited()
    }

    pub fn stderr_tail(&self) -> String {
        self.inner.stderr_tail()
    }

    /// Send a prompt and mark a turn as running (cancels the idle timer).
    pub fn send_prompt(&self, text: &str) -> Result<(), ClaudeError> {
        {
            let mut s = self.inner.state();
            if s.exited {
                return Err(ClaudeError::NotRunning);
            }
            s.turn_running = true;
        }
        self.inner.idle(IdleCmd::Cancel);
        let line = protocol::user_prompt(text, &self.inner.claude_session_id);
        self.inner.send_line(line).inspect_err(|_| {
            self.inner.state().turn_running = false;
        })
    }

    /// Answer a `can_use_tool` request with `allow`.
    pub fn allow(
        &self,
        request_id: &str,
        updated_input: &serde_json::Value,
    ) -> Result<(), ClaudeError> {
        self.forget_pending(request_id);
        self.inner
            .send_line(protocol::allow_response(request_id, updated_input))
    }

    /// `allow`, and switch the session to `mode` (approving a plan).
    pub fn allow_with_mode(
        &self,
        request_id: &str,
        updated_input: &serde_json::Value,
        mode: PermissionMode,
    ) -> Result<(), ClaudeError> {
        self.forget_pending(request_id);
        self.inner.send_line(protocol::allow_response_with_mode(
            request_id,
            updated_input,
            mode.as_cli_arg(),
        ))
    }

    /// Answer a `can_use_tool` request with `deny`.
    pub fn deny(&self, request_id: &str, message: &str) -> Result<(), ClaudeError> {
        self.forget_pending(request_id);
        self.inner
            .send_line(protocol::deny_response(request_id, message))
    }

    fn forget_pending(&self, request_id: &str) {
        self.inner.state().pending.retain(|p| p != request_id);
    }

    /// Deny pending requests, then send an `interrupt` control request.
    /// The turn ends when the `result` event arrives (§8.5).
    pub fn interrupt(&self) -> Result<(), ClaudeError> {
        self.inner.deny_pending();
        self.inner.send_interrupt()
    }

    /// Write an arbitrary line to stdin (diagnostics and protocol probing).
    pub fn send_raw(&self, line: String) -> Result<(), ClaudeError> {
        self.inner.send_line(line)
    }

    /// Kill the process (and its group on Unix) at once, without blocking.
    pub fn kill_now(&self) {
        self.inner.set_intent(ExitIntent::Stop);
        shutdown::hard_kill(&self.inner);
    }

    /// Bounded stop with escalation (§11.1).
    pub async fn stop(&self, budgets: StopBudgets) -> StopOutcome {
        shutdown::stop(&self.inner, budgets).await
    }
}

async fn write_stdin(mut stdin: ChildStdin, rx: Receiver<String>) {
    while let Ok(mut line) = rx.recv().await {
        line.push('\n');
        if stdin.write_all(line.as_bytes()).await.is_err() || stdin.flush().await.is_err() {
            break;
        }
    }
    // Dropping `stdin` closes the pipe.
}

async fn read_stderr(mut stderr: ChildStderr, inner: Arc<Inner>) {
    use smol::io::AsyncReadExt;
    let mut buf = [0u8; 4096];
    while let Ok(n) = stderr.read(&mut buf).await {
        if n == 0 {
            break;
        }
        lock(&inner.stderr).push(&buf[..n]);
    }
}

async fn read_stdout(
    stdout: ChildStdout,
    inner: Arc<Inner>,
    events: Sender<ClaudeEvent>,
    handshake: Sender<()>,
    tap: Option<Sender<String>>,
) {
    let mut reader = BufReader::new(stdout);
    let mut raw = Vec::new();
    loop {
        raw.clear();
        match reader.read_until(b'\n', &mut raw).await {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        let line = String::from_utf8_lossy(&raw);
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(t) = &tap {
            let _ = t.try_send(line.to_string());
        }
        let msg = match protocol::parse_line(line) {
            Ok(m) => m,
            Err(e) => {
                tracing::warn!("skipping unparseable claude stdout line: {e}");
                continue;
            }
        };
        match &msg {
            Incoming::ControlResponse { request_id, .. } => {
                if request_id == INIT_REQUEST_ID {
                    let _ = handshake.try_send(());
                }
                continue;
            }
            Incoming::Other(_) => continue,
            Incoming::CanUseTool { request_id, .. } => {
                inner.state().pending.push(request_id.clone());
            }
            Incoming::ControlCancel { request_id } => {
                inner.state().pending.retain(|p| p != request_id);
            }
            Incoming::Result(_) => {
                {
                    let mut s = inner.state();
                    s.turn_running = false;
                    s.pending.clear();
                }
                inner.idle(IdleCmd::Start);
            }
            _ => {}
        }
        let _ = events.send(ClaudeEvent::Message(msg)).await;
    }
}

async fn supervise(
    mut child: Child,
    inner: Arc<Inner>,
    kill_rx: Receiver<()>,
    stdout_task: smol::Task<()>,
    stderr_task: smol::Task<()>,
    events: Sender<ClaudeEvent>,
) {
    enum Next {
        Exit(std::io::Result<std::process::ExitStatus>),
        Kill,
    }
    let status = loop {
        let next = smol::future::or(async { Next::Exit(child.status().await) }, async {
            if kill_rx.recv().await.is_ok() {
                Next::Kill
            } else {
                std::future::pending().await
            }
        })
        .await;
        match next {
            Next::Exit(s) => break s,
            Next::Kill => {
                let _ = child.kill();
            }
        }
    };

    // Let the readers drain what the process wrote; a straggling tool process
    // holding a pipe open must not delay the exit event for long.
    let drain = async {
        stdout_task.await;
        stderr_task.await;
    };
    smol::future::or(drain, async {
        smol::Timer::after(DRAIN_TIMEOUT).await;
    })
    .await;
    inner.idle_tx.close();

    let (code, success) = match &status {
        Ok(s) => (s.code(), s.success()),
        Err(_) => (None, false),
    };
    let info = {
        let mut s = inner.state();
        let info = ExitInfo {
            code,
            success,
            intent: s.intent.unwrap_or(ExitIntent::None),
            turn_was_running: s.turn_running,
            stderr_tail: lock(&inner.stderr).tail_utf8(STDERR_TAIL_BYTES),
        };
        s.turn_running = false;
        s.pending.clear();
        s.exited = true;
        info
    };
    let _ = events.send(ClaudeEvent::Exited(info)).await;
}

async fn idle_task(inner: Arc<Inner>, rx: Receiver<IdleCmd>, timeout: Duration) {
    'outer: loop {
        match rx.recv().await {
            Ok(IdleCmd::Start) => {}
            Ok(IdleCmd::Cancel) => continue,
            Err(_) => return,
        }
        loop {
            enum Wake {
                Timer,
                Cmd(Result<IdleCmd, smol::channel::RecvError>),
            }
            let wake = smol::future::or(
                async {
                    smol::Timer::after(timeout).await;
                    Wake::Timer
                },
                async { Wake::Cmd(rx.recv().await) },
            )
            .await;
            match wake {
                Wake::Timer => {
                    let mut s = inner.state();
                    if s.turn_running || s.exited {
                        continue 'outer;
                    }
                    if s.intent.is_none() {
                        s.intent = Some(ExitIntent::IdleTimeout);
                    }
                    drop(s);
                    inner.close_stdin();
                    return;
                }
                Wake::Cmd(Ok(IdleCmd::Start)) => continue,
                Wake::Cmd(Ok(IdleCmd::Cancel)) => continue 'outer,
                Wake::Cmd(Err(_)) => return,
            }
        }
    }
}
