//! One live Claude session: process, transcript persistence and display model.
//!
//! The entity never touches `AppState`; config changes leave as [`SessionEvent`]s.

use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use gpui::{AppContext as _, Context, EventEmitter, Task};
use serde_json::Value;
use trlui_core::claude::protocol::{AssistantBlock, Usage};
use trlui_core::claude::{
    ClaudeEvent, ClaudeProcess, FailureHint, Incoming, SessionArg, SpawnOptions, StopBudgets,
    TurnResult, TurnStatsAccumulator, TurnUsage, classify_failure_hints, extract_auto_title,
};
use trlui_core::config::PermissionMode;
use trlui_core::env::{EnvMap, ToolCheck};
use trlui_core::ids::{ClaudeSessionId, SessionId};
use trlui_core::transcript::{
    Decision, DividerKind, TimedRecord, TranscriptRecord, TranscriptWriter, TurnStatus,
    read_transcript,
};

use super::quit::{Cancel, cancellable};
use super::session_model::{
    ErrorCard, ExitOutcome, ListChange, PromptCard, SpawnPhase, SpawnedAction, TranscriptModel,
    exit_outcome, result_error_text, turn_end_status,
};
use crate::theme::Status;

const DENY_MESSAGE: &str = "Denied by user";

/// Everything needed to spawn, read from `AppState` by the caller.
pub struct SpawnContext {
    pub claude_path: PathBuf,
    pub env: EnvMap,
    pub permission_mode: PermissionMode,
    pub idle_minutes: u32,
    pub worktree: PathBuf,
    pub claude_session_id: ClaudeSessionId,
    pub started: bool,
    pub title_is_custom: bool,
    pub claude_check: ToolCheck,
}

#[derive(Debug, Clone)]
pub enum SessionEvent {
    StatusChanged(Status),
    Transcript(ListChange),
    AutoTitle(String),
    /// First `system/init` of this Claude session.
    Started,
    ClaudeIdChanged(ClaudeSessionId),
    ModelSeen(String),
    TurnFinished { usage: TurnUsage, duration_ms: u64, count_usage: bool },
    RefreshBranch,
    Toast(String),
}

pub struct SessionEntity {
    #[allow(dead_code)]
    id: SessionId,
    status: Status,
    loaded: bool,
    model: TranscriptModel,
    writer: Option<TranscriptWriter>,
    write_warned: bool,
    process: Option<Rc<ClaudeProcess>>,
    phase: SpawnPhase,
    stopping: bool,
    stop_gen: u64,
    accumulator: TurnStatsAccumulator,
    claude_id: Option<ClaudeSessionId>,
    started: bool,
    claude_check: Option<ToolCheck>,
    event_task: Option<Task<()>>,
    /// Cancels the spawn in progress, which kills the child.
    spawn_cancel: Option<Cancel>,
    /// Bumped to make the result of an earlier spawn stale.
    spawn_gen: u64,
    /// A process whose stop is still being awaited.
    stopping_process: Option<Rc<ClaudeProcess>>,
    _load_task: Option<Task<()>>,
}

impl EventEmitter<SessionEvent> for SessionEntity {}

type LoadResult = (
    Result<trlui_core::transcript::TranscriptLoad, trlui_core::error::CoreError>,
    Result<TranscriptWriter, trlui_core::error::CoreError>,
);

impl SessionEntity {
    pub fn new(id: SessionId, transcript_path: PathBuf, cx: &mut Context<Self>) -> Self {
        let load = cx.background_spawn(async move {
            let records = read_transcript(&transcript_path);
            let writer = TranscriptWriter::open(&transcript_path);
            (records, writer)
        });
        let task = cx.spawn(async move |this, cx| {
            let result: LoadResult = load.await;
            this.update(cx, |s, cx| s.finish_load(result, cx)).ok();
        });
        Self {
            id,
            status: Status::Idle,
            loaded: false,
            model: TranscriptModel::default(),
            writer: None,
            write_warned: false,
            process: None,
            phase: SpawnPhase::NotRunning,
            stopping: false,
            stop_gen: 0,
            accumulator: TurnStatsAccumulator::default(),
            claude_id: None,
            started: false,
            claude_check: None,
            event_task: None,
            spawn_cancel: None,
            spawn_gen: 0,
            stopping_process: None,
            _load_task: Some(task),
        }
    }

    fn finish_load(&mut self, (records, writer): LoadResult, cx: &mut Context<Self>) {
        let mut needs_divider = false;
        match records {
            Ok(load) => {
                let recs: Vec<TranscriptRecord> =
                    load.records.iter().map(|r: &TimedRecord| r.record.clone()).collect();
                self.model = TranscriptModel::from_records(&recs);
                needs_divider = load.needs_interrupted_divider;
            }
            Err(e) => {
                tracing::warn!(%e, "could not read transcript");
                cx.emit(SessionEvent::Toast(format!("Could not read the transcript: {e}")));
            }
        }
        match writer {
            Ok(w) => self.writer = Some(w),
            Err(e) => {
                tracing::warn!(%e, "could not open transcript for writing");
                self.warn_write(cx);
            }
        }
        self.loaded = true;
        if needs_divider {
            self.store(TranscriptRecord::Divider { kind: DividerKind::Interrupted }, cx);
        }
        cx.emit(SessionEvent::Transcript(ListChange::Reset));
        cx.notify();
    }

    pub fn status(&self) -> Status {
        self.status
    }

    pub fn is_loaded(&self) -> bool {
        self.loaded
    }

    pub fn model(&self) -> &TranscriptModel {
        &self.model
    }

    pub fn has_live_process(&self) -> bool {
        self.process.is_some() || matches!(self.phase, SpawnPhase::Spawning { .. })
    }

    pub fn error_hints(&self, card: &ErrorCard) -> Vec<FailureHint> {
        match &self.claude_check {
            Some(check) => classify_failure_hints(&card.text, &card.stderr_tail, check),
            None => Vec::new(),
        }
    }

    fn set_status(&mut self, s: Status, cx: &mut Context<Self>) {
        if self.status != s {
            self.status = s;
            cx.emit(SessionEvent::StatusChanged(s));
            cx.notify();
        }
    }

    fn warn_write(&mut self, cx: &mut Context<Self>) {
        if !self.write_warned {
            self.write_warned = true;
            cx.emit(SessionEvent::Toast("Could not write the session transcript.".into()));
        }
    }

    /// Write the record, then apply it to the model without emitting.
    fn store(&mut self, rec: TranscriptRecord, cx: &mut Context<Self>) -> ListChange {
        if let Some(w) = self.writer.as_mut()
            && let Err(e) = w.append(rec.clone())
        {
            tracing::warn!(%e, "transcript append failed");
            self.warn_write(cx);
        }
        self.model.apply(&rec)
    }

    fn persist(&mut self, rec: TranscriptRecord, cx: &mut Context<Self>) {
        let change = self.store(rec, cx);
        self.emit_change(change, cx);
    }

    fn emit_change(&mut self, change: ListChange, cx: &mut Context<Self>) {
        if change != ListChange::None {
            cx.emit(SessionEvent::Transcript(change));
            cx.notify();
        }
    }

    // ------------------------------------------------------------ sending

    pub fn send_prompt(&mut self, text: String, ctx: SpawnContext, cx: &mut Context<Self>) {
        if !self.loaded || !matches!(self.status, Status::Idle | Status::Error) {
            return;
        }
        if self.model.user_count() == 0 && !ctx.title_is_custom {
            cx.emit(SessionEvent::AutoTitle(extract_auto_title(&text)));
        }
        self.persist(TranscriptRecord::User { text: text.clone() }, cx);
        self.set_status(Status::Running, cx);
        self.claude_id = Some(ctx.claude_session_id);
        self.started = ctx.started;
        self.claude_check = Some(ctx.claude_check.clone());
        self.stopping = false;

        if let Some(p) = self.process.clone() {
            if p.send_prompt(&text).is_ok() {
                return;
            }
            // The process went away between turns; start a new one.
            self.process = None;
            self.event_task = None;
            self.started = true;
        }
        self.spawn_and_send(text, ctx, cx);
    }

    fn spawn_and_send(&mut self, text: String, ctx: SpawnContext, cx: &mut Context<Self>) {
        self.phase = SpawnPhase::Spawning { prompt: Some(text), cancelled: false };
        let session = if self.started {
            SessionArg::Resume(ctx.claude_session_id)
        } else {
            SessionArg::New(ctx.claude_session_id)
        };
        let opts = SpawnOptions::new(
            ctx.claude_path,
            ctx.worktree,
            ctx.env,
            ctx.permission_mode,
            session,
        )
        .with_idle_timeout_minutes(ctx.idle_minutes);
        let (cancel, spawning) = cancellable(ClaudeProcess::spawn(opts));
        self.spawn_cancel = Some(cancel);
        self.spawn_gen += 1;
        let gen_ = self.spawn_gen;
        // Off the UI thread, so a cancel takes effect even while it is busy quitting.
        let spawn = cx.background_spawn(spawning);
        cx.spawn(async move |this, cx| {
            let Some(result) = spawn.await else { return };
            this.update(cx, |s, cx| {
                if s.spawn_gen != gen_ {
                    if let Ok((process, _)) = result {
                        process.kill_now();
                    }
                    return;
                }
                s.spawn_cancel = None;
                match result {
                    Ok((process, rx)) => {
                        let process = Rc::new(process);
                        if s.on_spawned(process.clone(), rx, cx) == SpawnedAction::StopProcess {
                            s.stop_process(process, StopBudgets::single(), cx).detach();
                        }
                    }
                    Err(e) => {
                        let stderr = e.stderr_tail().unwrap_or("").to_string();
                        s.on_spawn_failed(e.to_string(), stderr, cx);
                    }
                }
            })
            .ok();
        })
        .detach();
    }

    fn on_spawned(
        &mut self,
        process: Rc<ClaudeProcess>,
        rx: smol::channel::Receiver<ClaudeEvent>,
        cx: &mut Context<Self>,
    ) -> SpawnedAction {
        self.accumulator = TurnStatsAccumulator::default();
        let action = self.phase.on_spawned();
        match &action {
            SpawnedAction::SendPrompt(text) => {
                self.process = Some(process.clone());
                self.event_task = Some(cx.spawn(async move |this, cx| {
                    while let Ok(ev) = rx.recv().await {
                        if this.update(cx, |s, cx| s.on_event(ev, cx)).is_err() {
                            break;
                        }
                    }
                }));
                if process.send_prompt(text).is_err() {
                    self.process = None;
                    self.fail_turn("Claude is not accepting input.".into(), "", cx);
                }
            }
            SpawnedAction::StopProcess => {
                self.finish_interrupted(cx);
            }
            SpawnedAction::Nothing => {}
        }
        action
    }

    fn on_spawn_failed(&mut self, text: String, stderr: String, cx: &mut Context<Self>) {
        self.phase = SpawnPhase::NotRunning;
        self.fail_turn(text, &stderr, cx);
    }

    fn fail_turn(&mut self, text: String, stderr: &str, cx: &mut Context<Self>) {
        self.persist(
            TranscriptRecord::TurnEnd {
                status: TurnStatus::Error,
                duration_ms: 0,
                usage: None,
                cost_usd: None,
                error: Some(text),
            },
            cx,
        );
        let change = self.model.attach_stderr_to_last_error(stderr);
        self.emit_change(change, cx);
        self.set_status(Status::Error, cx);
        self.stopping = false;
    }

    /// Turn end + divider for a stop that no `result` closed.
    fn finish_interrupted(&mut self, cx: &mut Context<Self>) {
        self.persist(
            TranscriptRecord::TurnEnd {
                status: TurnStatus::Interrupted,
                duration_ms: 0,
                usage: None,
                cost_usd: None,
                error: None,
            },
            cx,
        );
        self.persist(TranscriptRecord::Divider { kind: DividerKind::Interrupted }, cx);
        self.set_status(Status::Idle, cx);
        self.stopping = false;
    }

    // ------------------------------------------------------------- events

    fn on_event(&mut self, ev: ClaudeEvent, cx: &mut Context<Self>) {
        match ev {
            ClaudeEvent::Message(msg) => self.on_message(msg, cx),
            ClaudeEvent::Exited(info) => {
                self.process = None;
                self.stopping_process = None;
                self.phase = SpawnPhase::NotRunning;
                match exit_outcome(&info, self.stopping) {
                    ExitOutcome::StayIdle => {
                        self.stopping = false;
                    }
                    ExitOutcome::Interrupted => self.finish_interrupted(cx),
                    ExitOutcome::Error(t) => self.fail_turn(t, &info.stderr_tail, cx),
                }
            }
        }
    }

    fn on_message(&mut self, msg: Incoming, cx: &mut Context<Self>) {
        match msg {
            Incoming::SystemInit { model, session_id } => {
                if !self.started {
                    self.started = true;
                    cx.emit(SessionEvent::Started);
                }
                if let Ok(id) = serde_json::from_value::<ClaudeSessionId>(Value::String(session_id))
                    && self.claude_id != Some(id)
                {
                    let had_id = self.claude_id.is_some();
                    self.claude_id = Some(id);
                    cx.emit(SessionEvent::ClaudeIdChanged(id));
                    if had_id {
                        self.persist(TranscriptRecord::Divider { kind: DividerKind::Resumed }, cx);
                    }
                }
                if let Some(m) = model {
                    cx.emit(SessionEvent::ModelSeen(m));
                }
            }
            Incoming::MessageStart { message_id, parent_tool_use_id } => {
                let c = self.model.stream_start(&message_id, parent_tool_use_id.as_deref());
                self.emit_change(c, cx);
            }
            Incoming::TextDelta { text, parent_tool_use_id } => {
                let c = self.model.stream_delta(&text, parent_tool_use_id.as_deref());
                self.emit_change(c, cx);
            }
            Incoming::Assistant(m) => {
                let mut texts = Vec::new();
                let mut tools = Vec::new();
                for b in m.blocks {
                    match b {
                        AssistantBlock::Text(t) => texts.push(t),
                        AssistantBlock::ToolUse { id, name, input } => tools.push((id, name, input)),
                    }
                }
                self.persist(
                    TranscriptRecord::Assistant {
                        message_id: m.message_id,
                        text: texts.join("\n\n"),
                        parent_tool_use_id: m.parent_tool_use_id.clone(),
                    },
                    cx,
                );
                for (id, name, input) in tools {
                    self.persist(
                        TranscriptRecord::ToolUse {
                            id,
                            name,
                            input,
                            parent_tool_use_id: m.parent_tool_use_id.clone(),
                        },
                        cx,
                    );
                }
            }
            Incoming::ToolResults { results, .. } => {
                for r in results {
                    self.persist(
                        TranscriptRecord::tool_result(r.tool_use_id, r.content, r.is_error),
                        cx,
                    );
                }
            }
            Incoming::CanUseTool { request_id, tool_name, input, .. } => {
                let c = self.model.push_prompt(PromptCard {
                    request_id,
                    tool_name,
                    input,
                    resolved: None,
                });
                self.emit_change(c, cx);
                self.set_status(Status::Waiting, cx);
            }
            Incoming::ControlCancel { request_id } => {
                let c = self.model.cancel_prompt(&request_id);
                self.emit_change(c, cx);
                if self.model.pending_prompts() == 0 && self.status == Status::Waiting {
                    self.set_status(Status::Running, cx);
                }
            }
            Incoming::Result(r) => self.on_result(r, cx),
            Incoming::ControlResponse { .. } | Incoming::Other(_) => {}
        }
    }

    fn on_result(&mut self, r: TurnResult, cx: &mut Context<Self>) {
        let usage: TurnUsage = self.accumulator.accept(&r);
        let status = turn_end_status(&r, self.stopping);
        let duration_ms = r.duration_ms.unwrap_or(0);
        cx.emit(SessionEvent::TurnFinished {
            usage,
            duration_ms,
            count_usage: r.usage.is_some(),
        });
        let error = (status == TurnStatus::Error).then(|| result_error_text(&r));
        let usage_rec: Option<Usage> = r.usage;
        self.persist(
            TranscriptRecord::TurnEnd {
                status,
                duration_ms,
                usage: usage_rec,
                cost_usd: Some(usage.cost_usd),
                error,
            },
            cx,
        );
        match status {
            TurnStatus::Error => {
                if let Some(p) = &self.process {
                    let tail = p.stderr_tail();
                    let c = self.model.attach_stderr_to_last_error(&tail);
                    self.emit_change(c, cx);
                }
                self.set_status(Status::Error, cx);
            }
            TurnStatus::Interrupted => {
                self.persist(TranscriptRecord::Divider { kind: DividerKind::Interrupted }, cx);
                self.set_status(Status::Idle, cx);
            }
            TurnStatus::Ok => self.set_status(Status::Idle, cx),
        }
        self.stopping = false;
        cx.emit(SessionEvent::RefreshBranch);
    }

    // ------------------------------------------------------------ prompts

    fn pending_card(&self, request_id: &str) -> Option<PromptCard> {
        self.model.items.iter().find_map(|i| match i {
            super::session_model::Item::Prompt(c)
                if c.request_id == request_id && c.resolved.is_none() =>
            {
                Some(c.clone())
            }
            _ => None,
        })
    }

    fn after_answer(&mut self, cx: &mut Context<Self>) {
        if self.model.pending_prompts() == 0 && self.status == Status::Waiting {
            self.set_status(Status::Running, cx);
        }
    }

    pub fn answer_permission(&mut self, request_id: &str, allow: bool, cx: &mut Context<Self>) {
        let (Some(card), Some(p)) = (self.pending_card(request_id), self.process.clone()) else {
            return;
        };
        let decision = if allow {
            let _ = p.allow(request_id, &card.input);
            Decision::Allow
        } else {
            let _ = p.deny(request_id, DENY_MESSAGE);
            Decision::Deny
        };
        self.persist(
            TranscriptRecord::Permission {
                request_id: request_id.to_string(),
                tool_name: card.tool_name,
                decision,
                answers: None,
            },
            cx,
        );
        self.after_answer(cx);
    }

    pub fn answer_question(&mut self, request_id: &str, updated_input: Value, cx: &mut Context<Self>) {
        let (Some(card), Some(p)) = (self.pending_card(request_id), self.process.clone()) else {
            return;
        };
        let _ = p.allow(request_id, &updated_input);
        self.persist(
            TranscriptRecord::Permission {
                request_id: request_id.to_string(),
                tool_name: card.tool_name,
                decision: Decision::Allow,
                answers: updated_input.get("answers").cloned(),
            },
            cx,
        );
        self.after_answer(cx);
    }

    /// Record a deny for every unresolved card (the process side is denied by
    /// `interrupt()` / `stop()`).
    fn deny_pending_cards(&mut self, cx: &mut Context<Self>) {
        for (request_id, tool_name) in self.model.pending_prompt_ids() {
            self.persist(
                TranscriptRecord::Permission {
                    request_id,
                    tool_name,
                    decision: Decision::Deny,
                    answers: None,
                },
                cx,
            );
        }
    }

    // --------------------------------------------------------------- stop

    pub fn stop_turn(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.status, Status::Running | Status::Waiting) {
            return;
        }
        self.deny_pending_cards(cx);
        self.stopping = true;
        self.stop_gen += 1;
        if self.phase.on_stop() {
            return; // the spawn callback finishes the stop
        }
        let Some(p) = self.process.clone() else {
            self.finish_interrupted(cx);
            return;
        };
        if p.interrupt().is_err() {
            self.process = None;
            self.finish_interrupted(cx);
            return;
        }
        let gen_ = self.stop_gen;
        cx.spawn(async move |this, cx| {
            smol::Timer::after(StopBudgets::single().interrupt).await;
            let proc = this
                .update(cx, |s, _| (s.stopping && s.stop_gen == gen_).then(|| s.process.clone()))
                .ok()
                .flatten()
                .flatten();
            if let Some(p) = proc {
                p.stop(StopBudgets { interrupt: Duration::ZERO, ..StopBudgets::single() }).await;
            }
        })
        .detach();
    }

    /// Stop `process`, keeping it reachable until the stop finishes.
    fn stop_process(
        &mut self,
        process: Rc<ClaudeProcess>,
        budgets: StopBudgets,
        cx: &mut Context<Self>,
    ) -> Task<()> {
        self.stopping_process = Some(process.clone());
        cx.spawn(async move |this, cx| {
            let outcome = process.stop(budgets).await;
            this.update(cx, |s, cx| {
                if s.stopping_process.as_ref().is_some_and(|p| Rc::ptr_eq(p, &process)) {
                    s.stopping_process = None;
                }
                if outcome.had_turn
                    && !outcome.turn_ended_with_result
                    && matches!(s.status, Status::Running | Status::Waiting)
                {
                    s.finish_interrupted(cx);
                } else if matches!(s.status, Status::Running | Status::Waiting) {
                    s.set_status(Status::Idle, cx);
                }
                s.stopping = false;
            })
            .ok();
        })
    }

    /// Kill everything this session owns, without waiting.
    pub fn kill_now(&mut self) {
        self.spawn_cancel = None;
        self.spawn_gen += 1;
        for p in self.process.iter().chain(self.stopping_process.iter()) {
            p.kill_now();
        }
    }

    /// Bounded stop for archive / delete / quit (§11.1).
    pub fn shutdown(&mut self, budgets: StopBudgets, cx: &mut Context<Self>) -> Task<()> {
        self.deny_pending_cards(cx);
        self.stopping = true;
        if matches!(self.phase, SpawnPhase::Spawning { .. }) {
            let cancelled = self.spawn_cancel.take().map(Cancel::cancel);
            self.kill_now();
            self.phase = SpawnPhase::NotRunning;
            self.finish_interrupted(cx);
            // Callers quit or remove the worktree next, so wait for the child's kill.
            return match cancelled {
                Some(killed) => cx.background_spawn(killed),
                None => Task::ready(()),
            };
        }
        // Taking over an earlier, slower stop applies the new budgets to it.
        let Some(process) = self.process.take().or_else(|| self.stopping_process.clone()) else {
            self.stopping = false;
            return Task::ready(());
        };
        self.stop_process(process, budgets, cx)
    }
}
