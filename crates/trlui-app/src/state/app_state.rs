//! Root application state: config ownership, debounced saves, toolchain gate.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use gpui::{App, AppContext as _, Context, Entity, PathPromptOptions, SharedString, Subscription, Task};
use trlui_core::transcript::search::{At, Query};
use trlui_core::TrluiPaths;
use trlui_core::claude::{
    ModelInfo, SlashCommand, StopBudgets, fetch_commands, fetch_models,
};
use trlui_core::claude::hints::claude_tool_message;
use trlui_core::config::{
    Config, ConfigSaveError, ConfigStore, DefaultsConfig, SavedSelection, SavedTerminal,
    SessionSettings, WindowBounds, WorkspaceState,
};
use trlui_core::env::{
    EnvMap, ToolCheck, ToolchainStatus, check_toolchain, fallback_env, resolve_login_env,
};
use trlui_core::git::{CmdKind, CreatedWorktree, DeleteRequest, GitEngine, LiveBranch};
use trlui_core::ids::{ProjectId, SessionId, WorktreeId};
use trlui_core::ipc::IpcResponse;

use super::head_watcher::{HEAD_DEBOUNCE, HeadWatcherManager, debounce_keys};
pub use crate::shell::save::SaveSequencer;
pub use crate::shell::toast::{Toast, ToastKind};
use super::registry::{self, ProjectHealth};
use super::terminal_cwd::process_cwds;
use super::terminal_entity::{TerminalEntity, TerminalEvent};
use super::terminal_model::{
    TermStatus, TermStopBudget, next_terminal_index, shell_command, shell_name, terminal_env, terminal_title,
};
use super::terminal_pty::{SpawnSpec, stops_in_flight};
use crate::agent::quit::refuse_while_quitting;
use crate::agent::session_model::apply_turn_stats;
use crate::agent::{
    self, LaunchSettings, SessionEntity, SessionEvent, SpawnContext,
};
use crate::layout::{SIDEBAR_MAX, SIDEBAR_MIN};
use crate::platform;
use crate::theme::Status;
use crate::ui::banner::is_available;

const SAVE_DEBOUNCE: Duration = Duration::from_millis(500);
/// How often shell directories are recorded, in case the app is killed.
const CWD_POLL: Duration = Duration::from_secs(5);

pub enum ToolchainState {
    Resolving,
    Ready(Arc<ToolchainStatus>),
}

/// Wakes every waiter exactly once with the resolved toolchain.
pub struct ToolchainGate {
    state: ToolchainState,
    waiters: Vec<smol::channel::Sender<Arc<ToolchainStatus>>>,
}

impl Default for ToolchainGate {
    fn default() -> Self {
        Self::new()
    }
}

impl ToolchainGate {
    pub fn new() -> Self {
        Self {
            state: ToolchainState::Resolving,
            waiters: Vec::new(),
        }
    }

    pub fn wait(&mut self) -> smol::channel::Receiver<Arc<ToolchainStatus>> {
        let (tx, rx) = smol::channel::bounded(1);
        match &self.state {
            ToolchainState::Ready(status) => {
                let _ = tx.try_send(status.clone());
            }
            ToolchainState::Resolving => self.waiters.push(tx),
        }
        rx
    }

    pub fn resolve(&mut self, status: ToolchainStatus) {
        let status = Arc::new(status);
        self.state = ToolchainState::Ready(status.clone());
        for tx in self.waiters.drain(..) {
            let _ = tx.try_send(status.clone());
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActiveView {
    Empty,
    Session(SessionId),
    Terminal(TerminalRowId),
}

/// What to stop before removing a project or worktree (filled in by Tasks 06/07).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProcessScope {
    Project(ProjectId),
    Worktree(ProjectId, WorktreeId),
}

#[derive(Debug, Clone)]
pub struct LiveProcess {
    pub title: SharedString,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct TerminalRowId(pub u64);

#[derive(Debug, Clone)]
pub struct TerminalSummary {
    pub id: TerminalRowId,
    pub title: SharedString,
    pub exited: bool,
}

/// What `/` offers in one worktree.
#[derive(Default)]
struct Commands {
    /// `None` until `claude` first answers.
    listed: Option<Rc<[SlashCommand]>>,
    asked: Option<Instant>,
}

/// A list older than this is asked for again.
const COMMANDS_FRESH: Duration = Duration::from_secs(60);

/// A live terminal row; saved as a `SavedTerminal`.
struct TerminalRecord {
    id: TerminalRowId,
    pid: ProjectId,
    wid: WorktreeId,
    /// Last directory the shell was seen in.
    cwd: PathBuf,
    entity: Entity<TerminalEntity>,
    _sub: Subscription,
}

impl TerminalRecord {
    fn in_scope(&self, scope: &ProcessScope) -> bool {
        match scope {
            ProcessScope::Project(p) => &self.pid == p,
            ProcessScope::Worktree(p, w) => &self.pid == p && &self.wid == w,
        }
    }
}

/// The flags a session's process gets, given what was picked for it.
fn launch_settings(
    picked: &SessionSettings,
    models: &[ModelInfo],
    defaults: &DefaultsConfig,
) -> LaunchSettings {
    let mode = defaults.cli_mode(picked.mode);
    agent::launch_settings(picked.model.as_deref(), picked.effort.as_deref(), models, mode)
}

/// A thread, as the search sees it.
#[derive(Debug, Clone)]
pub struct ThreadInfo {
    pub id: SessionId,
    pub title: String,
    pub project: String,
    pub worktree: WorktreeId,
    pub updated_at: DateTime<Utc>,
    pub transcript: PathBuf,
}

/// The match the search asks the chat to show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Highlight {
    pub session: SessionId,
    pub at: At,
    pub query: Query,
    /// Goes up with every request, so that asking again scrolls again.
    pub serial: u64,
}

pub struct AppState {
    paths: TrluiPaths,
    config: Config,
    toolchain: ToolchainGate,
    /// What `claude` offers; empty until [`AppState::load_models`] answers.
    models: Vec<ModelInfo>,
    models_requested: bool,
    /// By worktree folder, which decides the project's skills.
    commands: HashMap<PathBuf, Commands>,
    sequencer: Arc<Mutex<SaveSequencer>>,
    pending_save: Option<Task<()>>,
    save_error_shown: bool,
    toasts: Vec<Toast>,
    target_worktree: Option<(ProjectId, WorktreeId)>,
    active_view: ActiveView,
    git: Option<GitEngine>,
    branches: HashMap<WorktreeId, LiveBranch>,
    health: HashMap<ProjectId, ProjectHealth>,
    collapsed: HashSet<ProjectId>,
    watchers: HeadWatcherManager,
    pending_composer_focus: Option<SessionId>,
    highlight: Option<Highlight>,
    highlight_serial: u64,
    sessions: HashMap<SessionId, (Entity<SessionEntity>, Subscription)>,
    statuses: HashMap<SessionId, Status>,
    terminals: Vec<TerminalRecord>,
    next_terminal_id: u64,
    /// Saved terminals not yet reopened.
    pending_terminals: Vec<SavedTerminal>,
    quitting: bool,
    _head_task: Task<()>,
    _cwd_task: Task<()>,
    _workspace_sub: Subscription,
}

impl AppState {
    /// The state a run of the app starts from: sessions left blank last time
    /// are gone.
    pub fn restore(paths: TrluiPaths, mut config: Config, cx: &mut Context<Self>) -> Self {
        let dropped = registry::prune_blank_sessions(&mut config, |id| {
            registry::has_transcript(&paths, id)
        });
        // An empty transcript file may be left of one.
        for warning in registry::delete_transcripts(&paths, &dropped) {
            tracing::warn!("{warning}");
        }
        Self::new(paths, config, cx)
    }

    pub fn new(paths: TrluiPaths, config: Config, cx: &mut Context<Self>) -> Self {
        let defaults = config.defaults.clone();
        let probe = cx.background_spawn(async move {
            check_toolchain(resolve_login_env().await, &defaults).await
        });
        let (watchers, raw_rx) = HeadWatcherManager::new();
        let (out_tx, out_rx) = smol::channel::unbounded();
        cx.background_spawn(debounce_keys(raw_rx, out_tx, HEAD_DEBOUNCE))
            .detach();
        let head_task = cx.spawn(async move |this, cx| {
            while let Ok((pid, wid)) = out_rx.recv().await {
                if this
                    .update(cx, |s, cx| s.refresh_branch(&pid, &wid, cx))
                    .is_err()
                {
                    break;
                }
            }
        });
        cx.spawn(async move |this, cx| {
            let status = probe.await;
            for (name, check) in [("git", &status.git), ("claude", &status.claude)] {
                if !matches!(check, ToolCheck::Ok { .. }) {
                    tracing::warn!(tool = name, ?check, "toolchain check failed");
                }
            }
            let git = match &status.git {
                ToolCheck::Ok { path, .. } => Some(GitEngine::new(path.clone(), status.env.clone())),
                _ => None,
            };
            this.update(cx, |s, cx| {
                s.git = git;
                s.toolchain.resolve(status);
                s.validate_all(cx);
                s.restore_terminals(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();

        let cwd_task = cx.spawn(async move |this, cx| {
            loop {
                smol::Timer::after(CWD_POLL).await;
                if this.update(cx, |s, cx| s.record_cwds(cx)).is_err() {
                    break;
                }
            }
        });
        let workspace_sub = cx.observe_self(|s, cx| {
            s.archive_old_sessions(cx);
            s.sync_workspace(cx);
        });

        let saved = config.workspace.clone();
        let target_worktree = saved
            .target
            .filter(|(p, w)| registry::find_worktree(&config, p, w).is_some());
        let restored_session = match saved.selected {
            Some(SavedSelection::Session(id))
                if registry::session_location(&config, &id).is_some() =>
            {
                Some(id)
            }
            _ => None,
        };
        let active_view = restored_session
            .clone()
            .map_or(ActiveView::Empty, ActiveView::Session);

        Self {
            paths,
            config,
            toolchain: ToolchainGate::new(),
            models: Vec::new(),
            models_requested: false,
            commands: HashMap::new(),
            sequencer: Arc::new(Mutex::new(SaveSequencer::default())),
            pending_save: None,
            save_error_shown: false,
            toasts: Vec::new(),
            target_worktree,
            active_view,
            git: None,
            branches: HashMap::new(),
            health: HashMap::new(),
            collapsed: saved.collapsed.into_iter().collect(),
            watchers,
            pending_composer_focus: restored_session,
            highlight: None,
            highlight_serial: 0,
            sessions: HashMap::new(),
            statuses: HashMap::new(),
            terminals: Vec::new(),
            next_terminal_id: 1,
            pending_terminals: saved.terminals,
            quitting: false,
            _head_task: head_task,
            _cwd_task: cwd_task,
            _workspace_sub: workspace_sub,
        }
    }

    pub fn config(&self) -> &Config {
        &self.config
    }

    pub fn paths(&self) -> &TrluiPaths {
        &self.paths
    }

    pub fn update_config(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut Config)) {
        f(&mut self.config);
        self.mark_dirty(cx);
        cx.notify();
    }

    /// Schedule a save in 500 ms, replacing any pending one.
    pub fn mark_dirty(&mut self, cx: &mut Context<Self>) {
        self.pending_save = Some(cx.spawn(async move |this, cx| {
            smol::Timer::after(SAVE_DEBOUNCE).await;
            this.update(cx, |s, cx| s.write_snapshot(cx).detach()).ok();
        }));
    }

    /// Cancel any pending debounce and write the current config now.
    pub fn flush_now(&mut self, cx: &mut Context<Self>) -> Task<Result<(), ConfigSaveError>> {
        self.pending_save = None;
        self.write_snapshot(cx)
    }

    fn write_snapshot(&mut self, cx: &mut Context<Self>) -> Task<Result<(), ConfigSaveError>> {
        let seq = self.sequencer.clone();
        let generation = seq.lock().unwrap().next();
        let config = self.config.clone();
        let paths = self.paths.clone();
        let write = cx.background_spawn(async move {
            let mut seq = seq.lock().unwrap();
            if seq.should_write(generation) {
                ConfigStore::save_atomic(&paths, &config)
            } else {
                Ok(())
            }
        });
        cx.spawn(async move |this, cx| {
            let result = write.await;
            this.update(cx, |s, cx| s.on_save_result(&result, cx)).ok();
            result
        })
    }

    fn on_save_result(&mut self, result: &Result<(), ConfigSaveError>, cx: &mut Context<Self>) {
        match result {
            Ok(()) => self.save_error_shown = false,
            Err(err) => {
                tracing::error!(%err, "config save failed");
                if !self.save_error_shown {
                    self.save_error_shown = true;
                    self.push_toast(
                        ToastKind::Error,
                        format!("Could not save ~/.trlui/config.json: {err}"),
                        cx,
                    );
                }
            }
        }
    }

    pub fn toolchain(&self) -> &ToolchainState {
        &self.toolchain.state
    }

    pub fn git_available(&self) -> bool {
        match &self.toolchain.state {
            ToolchainState::Resolving => false,
            ToolchainState::Ready(s) => is_available(&s.git),
        }
    }

    pub fn wait_for_toolchain(
        &mut self,
    ) -> impl Future<Output = Option<Arc<ToolchainStatus>>> + 'static + use<> {
        let rx = self.toolchain.wait();
        async move { rx.recv().await.ok() }
    }

    pub fn models(&self) -> &[ModelInfo] {
        &self.models
    }

    pub fn commands(&self, cwd: &Path) -> Option<Rc<[SlashCommand]>> {
        self.commands.get(cwd)?.listed.clone()
    }

    /// Ask `claude` what `/` offers in `cwd`, unless it was asked lately. The
    /// old list stands until the new one is in.
    pub fn load_commands(&mut self, cwd: PathBuf, cx: &mut Context<Self>) {
        let entry = self.commands.entry(cwd.clone()).or_default();
        if entry.asked.is_some_and(|at| at.elapsed() < COMMANDS_FRESH) {
            return;
        }
        entry.asked = Some(Instant::now());
        let ready = self.wait_for_toolchain();
        cx.spawn(async move |this, cx| {
            let Some(status) = ready.await else { return };
            let ToolCheck::Ok { path, .. } = &status.claude else {
                this.update(cx, |s, _| s.commands.remove(&cwd)).ok();
                return;
            };
            let (path, env, dir) = (path.clone(), status.env.clone(), cwd.clone());
            let fetched = cx
                .background_spawn(async move { fetch_commands(path, env, dir).await })
                .await;
            this.update(cx, |s, cx| {
                let entry = s.commands.entry(cwd).or_default();
                match fetched {
                    Ok(listed) => entry.listed = Some(listed.into()),
                    Err(e) => {
                        tracing::warn!(%e, "could not list claude's commands");
                        entry.listed.get_or_insert_with(Default::default);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    #[cfg(test)]
    pub(crate) fn set_commands_for_test(&mut self, cwd: PathBuf, commands: Vec<SlashCommand>) {
        let entry = Commands {
            listed: Some(commands.into()),
            asked: Some(Instant::now()),
        };
        self.commands.insert(cwd, entry);
    }

    /// As if the probe had found `claude` at `path`.
    #[cfg(test)]
    pub(crate) fn set_claude_for_test(&mut self, path: PathBuf) {
        self.toolchain.resolve(ToolchainStatus {
            env: Default::default(),
            git: ToolCheck::Missing,
            claude: ToolCheck::Ok {
                path,
                version: trlui_core::env::MIN_CLAUDE,
            },
        });
    }

    /// Ask `claude` for its models, once; a failed attempt is retried next call.
    pub fn load_models(&mut self, cx: &mut Context<Self>) {
        if self.models_requested {
            return;
        }
        self.models_requested = true;
        let ready = self.wait_for_toolchain();
        let cwd = self.paths.base().to_path_buf();
        cx.spawn(async move |this, cx| {
            let Some(status) = ready.await else { return };
            let ToolCheck::Ok { path, .. } = &status.claude else {
                this.update(cx, |s, _| s.models_requested = false).ok();
                return;
            };
            let (path, env) = (path.clone(), status.env.clone());
            let fetched = cx
                .background_spawn(async move {
                    // Neutral directory: no project settings or hooks apply.
                    let _ = std::fs::create_dir_all(&cwd);
                    fetch_models(path, env, cwd).await
                })
                .await;
            this.update(cx, |s, cx| match fetched {
                Ok(models) => {
                    s.models = models;
                    cx.notify();
                }
                Err(e) => {
                    tracing::warn!(%e, "could not list claude's models");
                    s.models_requested = false;
                }
            })
            .ok();
        })
        .detach();
    }

    pub fn defaults(&self) -> &DefaultsConfig {
        &self.config.defaults
    }

    pub fn session_settings(&self, id: &SessionId) -> SessionSettings {
        self.config
            .projects
            .iter()
            .flat_map(|p| &p.worktrees)
            .flat_map(|w| &w.sessions)
            .find(|s| &s.id == id)
            .map(|s| s.settings.clone())
            .unwrap_or_default()
    }

    /// The user's pick for a session, also the project's default from now on.
    pub fn set_session_settings(
        &mut self,
        id: &SessionId,
        settings: SessionSettings,
        cx: &mut Context<Self>,
    ) {
        self.update_config(cx, |c| registry::set_session_settings(c, id, settings));
        cx.notify();
    }

    pub fn target_worktree(&self) -> Option<&(ProjectId, WorktreeId)> {
        self.target_worktree.as_ref()
    }

    pub fn set_target_worktree(
        &mut self,
        t: Option<(ProjectId, WorktreeId)>,
        cx: &mut Context<Self>,
    ) {
        self.target_worktree = t;
        cx.notify();
    }

    pub fn active_view(&self) -> &ActiveView {
        &self.active_view
    }

    pub fn push_toast(
        &mut self,
        kind: ToastKind,
        message: impl Into<SharedString>,
        cx: &mut Context<Self>,
    ) {
        self.toasts.push(Toast {
            kind,
            message: message.into(),
        });
        cx.notify();
    }

    pub fn take_toasts(&mut self) -> Vec<Toast> {
        std::mem::take(&mut self.toasts)
    }

    pub fn set_active_tab(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.config.ui.active_tab == id {
            return;
        }
        self.update_config(cx, |c| c.ui.active_tab = id.to_string());
    }

    pub fn set_window_bounds(&mut self, b: WindowBounds, cx: &mut Context<Self>) {
        if self.config.ui.window_bounds == Some(b) {
            return;
        }
        self.update_config(cx, |c| c.ui.window_bounds = Some(b));
    }

    pub fn set_sidebar_width(&mut self, w: f32, cx: &mut Context<Self>) {
        let w = if w.is_finite() {
            w.clamp(SIDEBAR_MIN, SIDEBAR_MAX)
        } else {
            return;
        };
        if self.config.ui.sidebar_width == w {
            return;
        }
        self.update_config(cx, |c| c.ui.sidebar_width = w);
    }

    pub fn set_sidebar_visible(&mut self, v: bool, cx: &mut Context<Self>) {
        if self.config.ui.sidebar_visible == v {
            return;
        }
        self.update_config(cx, |c| c.ui.sidebar_visible = v);
    }

    /// Composer text not yet sent in this session.
    pub fn draft(&self, id: &SessionId) -> String {
        self.config
            .projects
            .iter()
            .flat_map(|p| &p.worktrees)
            .flat_map(|w| &w.sessions)
            .find(|s| &s.id == id)
            .map(|s| s.draft.clone())
            .unwrap_or_default()
    }

    /// Saves without notifying: it runs on every keystroke and nothing redraws from it.
    pub fn set_draft(&mut self, id: &SessionId, text: String, cx: &mut Context<Self>) {
        let session = self
            .config
            .projects
            .iter_mut()
            .flat_map(|p| &mut p.worktrees)
            .flat_map(|w| &mut w.sessions)
            .find(|s| &s.id == id);
        if let Some(s) = session
            && s.draft != text
        {
            s.draft = text;
            self.mark_dirty(cx);
        }
    }

    // ---- Workspace restore -----------------------------------------------------

    fn workspace_state(&self, cx: &App) -> WorkspaceState {
        let mut terminals: Vec<SavedTerminal> = self
            .terminals
            .iter()
            .map(|t| {
                let e = t.entity.read(cx);
                SavedTerminal {
                    project: t.pid.clone(),
                    worktree: t.wid.clone(),
                    title: e.title().to_string(),
                    index: e.index(),
                    cwd: t.cwd.clone(),
                }
            })
            .collect();
        let selected = match &self.active_view {
            ActiveView::Session(id) => Some(SavedSelection::Session(id.clone())),
            ActiveView::Terminal(id) => self
                .terminals
                .iter()
                .position(|t| t.id == *id)
                .map(|i| SavedSelection::Terminal(self.pending_terminals.len() + i)),
            // Until the saved terminals are back, the saved choice still stands.
            ActiveView::Empty if !self.pending_terminals.is_empty() => {
                self.config.workspace.selected.clone()
            }
            ActiveView::Empty => None,
        };
        terminals.splice(0..0, self.pending_terminals.iter().cloned());
        let mut collapsed: Vec<ProjectId> = self.collapsed.iter().cloned().collect();
        collapsed.sort_by_key(|p| {
            self.config.projects.iter().position(|x| &x.id == p)
        });
        WorkspaceState {
            selected,
            target: self.target_worktree.clone(),
            collapsed,
            terminals,
        }
    }

    fn sync_workspace(&mut self, cx: &mut Context<Self>) {
        let now = self.workspace_state(cx);
        if now != self.config.workspace {
            self.config.workspace = now;
            if !self.quitting {
                self.mark_dirty(cx);
            }
        }
    }

    fn record_cwds(&mut self, cx: &mut Context<Self>) {
        let running: Vec<(TerminalRowId, u32)> = self
            .terminals
            .iter()
            .filter_map(|t| match t.entity.read(cx).status() {
                TermStatus::Running { pid: Some(pid) } => Some((t.id, *pid)),
                _ => None,
            })
            .collect();
        if running.is_empty() {
            return;
        }
        let pids: Vec<u32> = running.iter().map(|r| r.1).collect();
        for ((id, _), cwd) in running.into_iter().zip(process_cwds(&pids)) {
            if let Some(cwd) = cwd
                && let Some(t) = self.terminals.iter_mut().find(|t| t.id == id)
            {
                t.cwd = cwd;
            }
        }
        self.sync_workspace(cx);
    }

    /// Reopens saved terminals with fresh shells, once the login environment is known.
    fn restore_terminals(&mut self, cx: &mut Context<Self>) {
        if self.quitting {
            return;
        }
        let selected = match self.config.workspace.selected {
            Some(SavedSelection::Terminal(i)) => Some(i),
            _ => None,
        };
        let saved = std::mem::take(&mut self.pending_terminals);
        for (position, t) in saved.into_iter().enumerate() {
            let Some(root) = registry::find_worktree(&self.config, &t.project, &t.worktree)
                .map(|w| w.path.clone())
            else {
                continue;
            };
            let cwd = if t.cwd.is_dir() { t.cwd } else { root };
            let index = self.free_terminal_index(&t.worktree, Some(t.index), cx);
            let id = self.add_terminal(t.project, t.worktree, cwd, index, Some(t.title), cx);
            if selected == Some(position) && self.active_view == ActiveView::Empty {
                self.select_terminal(id, cx);
            }
        }
    }

    // ---- Quit ------------------------------------------------------------------

    pub fn is_quitting(&self) -> bool {
        self.quitting
    }

    /// Sessions with a Claude turn in progress.
    pub fn working_sessions(&self) -> usize {
        self.statuses
            .values()
            .filter(|s| matches!(s, Status::Running | Status::Waiting))
            .count()
    }

    /// Refuse new work and stop every process gracefully.
    pub fn shutdown(&mut self, cx: &mut Context<Self>) -> Task<()> {
        if self.quitting {
            return Task::ready(());
        }
        // While the shells are still alive to ask.
        self.record_cwds(cx);
        self.quitting = true;
        self.pending_save = None;
        self.watchers.clear();
        cx.notify();

        let entities: Vec<Entity<SessionEntity>> =
            self.sessions.values().map(|(e, _)| e.clone()).collect();
        let mut tasks: Vec<Task<()>> = entities
            .into_iter()
            .map(|e| e.update(cx, |e, cx| e.shutdown(StopBudgets::quit(), cx)))
            .collect();
        tasks.push(self.stop_all_terminals(TermStopBudget::quit(), cx));

        cx.background_spawn(async move {
            for t in tasks {
                t.await;
            }
            // Shells closed just before quitting are stopped in the background.
            while stops_in_flight() > 0 {
                smol::Timer::after(Duration::from_millis(20)).await;
            }
        })
    }

    /// Stop everything at once, without waiting.
    pub fn kill_all(&mut self, cx: &mut Context<Self>) {
        if !self.quitting {
            self.record_cwds(cx);
            self.quitting = true;
        }
        self.pending_save = None;
        self.kill_sessions(cx);
    }

    fn kill_sessions(&mut self, cx: &mut Context<Self>) {
        for (entity, _) in self.sessions.values() {
            entity.update(cx, |e, _| e.kill_now());
        }
    }

    /// Save the configuration now, on this thread.
    pub fn flush_sync(&mut self, cx: &mut Context<Self>) {
        self.sync_workspace(cx);
        {
            let mut seq = self.sequencer.lock().unwrap_or_else(|e| e.into_inner());
            let generation = seq.next();
            if seq.should_write(generation)
                && let Err(err) = ConfigStore::save_atomic(&self.paths, &self.config)
            {
                tracing::error!(%err, "config save on quit failed");
            }
        }
    }

    // ---- Actions ---------------------------------------------------------------

    /// Where New Session / New Terminal would open, if anywhere.
    pub fn actionable_target(&self) -> Option<(ProjectId, WorktreeId)> {
        registry::actionable_target(&self.config, self.target_worktree.as_ref(), |p, w| {
            self.is_project_missing(p) || self.is_worktree_missing(p, w)
        })
    }

    /// The shown session, if its Claude turn is in progress.
    pub fn active_turn(&self) -> Option<SessionId> {
        match &self.active_view {
            ActiveView::Session(id)
                if matches!(self.session_status(id), Status::Running | Status::Waiting) =>
            {
                Some(id.clone())
            }
            _ => None,
        }
    }

    pub fn request_composer_focus(&mut self, id: SessionId) {
        self.pending_composer_focus = Some(id);
    }

    pub fn reveal_worktree(
        &mut self,
        pid: &ProjectId,
        wid: &WorktreeId,
        path: &Path,
        cx: &mut Context<Self>,
    ) {
        if self.is_project_missing(pid) || self.is_worktree_missing(pid, wid) {
            self.push_toast(ToastKind::Error, "This worktree is missing on disk.", cx);
            return;
        }
        platform::reveal_in_finder(path, cx);
    }

    // ---- Git engine / projects -------------------------------------------------

    pub fn git(&self) -> Option<GitEngine> {
        self.git.clone()
    }

    #[cfg(test)]
    pub(crate) fn set_git_for_test(&mut self, git: GitEngine) {
        self.git = Some(git);
    }

    pub fn branch(&self, wid: &WorktreeId) -> Option<&LiveBranch> {
        self.branches.get(wid)
    }

    pub fn is_project_missing(&self, pid: &ProjectId) -> bool {
        self.health.get(pid).is_some_and(|h| h.missing)
    }

    pub fn is_worktree_missing(&self, pid: &ProjectId, wid: &WorktreeId) -> bool {
        self.health
            .get(pid)
            .is_some_and(|h| h.missing_worktrees.contains(wid))
    }

    pub fn is_expanded(&self, pid: &ProjectId) -> bool {
        !self.collapsed.contains(pid)
    }

    pub fn set_expanded(&mut self, pid: &ProjectId, expanded: bool, cx: &mut Context<Self>) {
        let changed = if expanded {
            self.collapsed.remove(pid)
        } else {
            self.collapsed.insert(pid.clone())
        };
        if changed {
            cx.notify();
        }
    }

    pub fn take_composer_focus_request(&mut self) -> Option<SessionId> {
        self.pending_composer_focus.take()
    }

    fn reconcile(&mut self, cx: &mut Context<Self>) {
        let (view, target) = registry::reconcile_selection(
            &self.config,
            &self.active_view,
            self.target_worktree.as_ref(),
        );
        self.active_view = view;
        self.target_worktree = target;
        let gone: Vec<SessionId> = self
            .sessions
            .keys()
            .filter(|id| registry::session_location(&self.config, id).is_none())
            .cloned()
            .collect();
        self.drop_session_entities(&gone);
        self.reconcile_terminals(cx);
        cx.notify();
    }

    /// Resolve Git, then open `target` as a project / worktree and select it.
    pub fn open_path(
        &mut self,
        target: PathBuf,
        create_session: bool,
        cx: &mut Context<Self>,
    ) -> Task<Result<(), String>> {
        let ready = self.wait_for_toolchain();
        cx.spawn(async move |this, cx| {
            let result = Self::open_path_inner(&this, ready, target, create_session, cx).await;
            if let Err(msg) = &result {
                this.update(cx, |s, cx| s.push_toast(ToastKind::Error, msg.clone(), cx))
                    .ok();
            }
            result
        })
    }

    async fn open_path_inner(
        this: &gpui::WeakEntity<Self>,
        ready: impl Future<Output = Option<Arc<ToolchainStatus>>>,
        target: PathBuf,
        create_session: bool,
        cx: &mut gpui::AsyncApp,
    ) -> Result<(), String> {
        let _ = ready.await;
        let git = this
            .update(cx, |s, _| s.git.clone())
            .map_err(|e| e.to_string())?;
        let Some(git) = git else {
            return Err(format!(
                "Git isn't available, so Trlui can't open {}",
                target.display()
            ));
        };
        let shown = target.clone();
        let canon = cx
            .background_spawn(async move { std::fs::canonicalize(&target) })
            .await
            .map(registry::strip_verbatim)
            .map_err(|e| format!("{}: {e}", shown.display()))?;
        let res = {
            let canon = canon.clone();
            cx.background_spawn(async move { git.resolve_open_path(&canon).await })
                .await
                .map_err(|e| e.to_string())?
        };
        this.update(cx, |s, cx| {
            // Quit may have started while Git was resolving the path.
            refuse_while_quitting(s.quitting)?;
            let mut outcome = None;
            s.update_config(cx, |c| {
                outcome = Some(registry::apply_open_path(c, &res, registry::same_dir));
            });
            let Some(o) = outcome else { return Ok(()) };
            let (pid, wid) = (o.project_id, o.worktree_id);
            if let Some(h) = s.health.get_mut(&pid) {
                h.missing = false;
                h.missing_worktrees.remove(&wid);
            }
            s.set_expanded(&pid, true, cx);
            s.set_worktree_expanded(&pid, &wid, true, cx);
            s.set_target_worktree(Some((pid.clone(), wid.clone())), cx);
            s.ensure_watcher(&pid, &wid, cx);
            s.refresh_branch(&pid, &wid, cx);
            s.validate_project(&pid, cx);
            if create_session {
                let reuse = s.reuse_blank_session(&pid, &wid, cx);
                if let Some(sid) = reuse.or_else(|| s.create_session_record(&pid, &wid, cx)) {
                    s.select_session(sid.clone(), cx);
                    s.pending_composer_focus = Some(sid);
                }
            }
            Ok(())
        })
        .map_err(|e| e.to_string())?
    }

    pub fn handle_open_path(&mut self, path: String, cx: &mut Context<Self>) -> Task<IpcResponse> {
        let task = self.open_path(PathBuf::from(path), true, cx);
        cx.spawn(async move |_, _| match task.await {
            Ok(()) => IpcResponse::ok(),
            Err(m) => IpcResponse::error(m),
        })
    }

    pub fn add_project_via_picker(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: None,
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await
                && let Some(path) = paths.into_iter().next()
            {
                this.update(cx, |s, cx| s.open_path(path, false, cx).detach())
                    .ok();
            }
        })
        .detach();
    }

    pub fn rename_project(&mut self, id: &ProjectId, raw: &str, cx: &mut Context<Self>) -> bool {
        let Some(name) = registry::normalize_project_name(raw) else {
            return false;
        };
        let mut done = false;
        self.update_config(cx, |c| {
            if let Some(p) = registry::find_project_mut(c, id) {
                p.name = name;
                done = true;
            }
        });
        done
    }

    /// Move a project to a gap between projects, see [`registry::project_move`].
    pub fn move_project(&mut self, id: &ProjectId, gap: usize, cx: &mut Context<Self>) {
        if registry::project_move(&self.config, id, gap).is_some() {
            self.update_config(cx, |c| {
                registry::move_project(c, id, gap);
            });
        }
    }

    pub fn remove_project(&mut self, id: &ProjectId, cx: &mut Context<Self>) -> Task<()> {
        let id = id.clone();
        let stop = self.stop_processes_in(&ProcessScope::Project(id.clone()), cx);
        cx.spawn(async move |this, cx| {
            stop.await;
            this.update(cx, |s, cx| {
                s.watchers.unwatch_project(&id);
                let Some(project) = registry::find_project(&s.config, &id) else {
                    return;
                };
                let session_ids = registry::project_session_ids(project);
                let wids: Vec<WorktreeId> = project.worktrees.iter().map(|w| w.id.clone()).collect();
                s.drop_session_entities(&session_ids);
                let warnings = registry::delete_transcripts(&s.paths, &session_ids);
                if !warnings.is_empty() {
                    s.push_toast(ToastKind::Info, warnings.join("\n"), cx);
                }
                s.update_config(cx, |c| {
                    registry::remove_project(c, &id);
                });
                s.health.remove(&id);
                s.collapsed.remove(&id);
                for w in wids {
                    s.branches.remove(&w);
                }
                s.reconcile(cx);
            })
            .ok();
        })
    }

    // ---- Process hooks (Tasks 06/07) -------------------------------------------

    fn session_ids_in(&self, scope: &ProcessScope) -> Vec<SessionId> {
        match scope {
            ProcessScope::Project(pid) => registry::find_project(&self.config, pid)
                .map(registry::project_session_ids)
                .unwrap_or_default(),
            ProcessScope::Worktree(pid, wid) => registry::find_worktree(&self.config, pid, wid)
                .map(registry::worktree_session_ids)
                .unwrap_or_default(),
        }
    }

    pub fn live_processes_in(&self, scope: &ProcessScope, cx: &App) -> Vec<LiveProcess> {
        let mut live: Vec<LiveProcess> = self
            .session_ids_in(scope)
            .into_iter()
            .filter(|id| {
                self.sessions
                    .get(id)
                    .is_some_and(|(e, _)| e.read(cx).has_live_process())
            })
            .map(|id| LiveProcess {
                title: self.session_title(&id).into(),
            })
            .collect();
        live.extend(
            self.terminals
                .iter()
                .filter(|t| t.in_scope(scope) && t.entity.read(cx).status().is_running())
                .map(|t| LiveProcess {
                    title: t.entity.read(cx).title(),
                }),
        );
        live
    }

    fn session_title(&self, id: &SessionId) -> String {
        self.config
            .projects
            .iter()
            .flat_map(|p| &p.worktrees)
            .flat_map(|w| &w.sessions)
            .find(|s| &s.id == id)
            .map(|s| s.title.clone())
            .unwrap_or_default()
    }

    pub fn stop_processes_in(&mut self, scope: &ProcessScope, cx: &mut Context<Self>) -> Task<()> {
        let entities: Vec<Entity<SessionEntity>> = self
            .session_ids_in(scope)
            .iter()
            .filter_map(|id| self.sessions.get(id).map(|(e, _)| e.clone()))
            .collect();
        let mut tasks: Vec<Task<()>> = entities
            .into_iter()
            .map(|e| e.update(cx, |e, cx| e.shutdown(StopBudgets::single(), cx)))
            .collect();
        tasks.extend(self.remove_terminals_where(|t| t.in_scope(scope), cx));
        cx.spawn(async move |_, _| {
            for t in tasks {
                t.await;
            }
        })
    }

    // ---- Terminals (Task 07) ----

    pub fn terminals_for(&self, wid: &WorktreeId, cx: &App) -> Vec<TerminalSummary> {
        self.terminals
            .iter()
            .filter(|t| &t.wid == wid)
            .map(|t| {
                let e = t.entity.read(cx);
                TerminalSummary {
                    id: t.id,
                    title: e.title(),
                    exited: !e.status().is_running(),
                }
            })
            .collect()
    }

    pub fn terminal_ids(&self) -> Vec<TerminalRowId> {
        self.terminals.iter().map(|t| t.id).collect()
    }

    pub fn terminal_entity(&self, id: TerminalRowId) -> Option<Entity<TerminalEntity>> {
        self.terminals
            .iter()
            .find(|t| t.id == id)
            .map(|t| t.entity.clone())
    }

    pub fn terminal_location(&self, id: TerminalRowId) -> Option<(ProjectId, WorktreeId)> {
        self.terminals
            .iter()
            .find(|t| t.id == id)
            .map(|t| (t.pid.clone(), t.wid.clone()))
    }

    pub fn terminal_is_running(&self, id: TerminalRowId, cx: &App) -> bool {
        self.terminal_entity(id)
            .is_some_and(|e| e.read(cx).status().is_running())
    }

    fn terminal_spawn_spec(&self, cwd: &Path) -> SpawnSpec {
        let env: EnvMap = match &self.toolchain.state {
            ToolchainState::Ready(status) => status.env.clone(),
            ToolchainState::Resolving => {
                fallback_env(std::env::vars().collect(), dirs::home_dir().as_deref())
            }
        };
        let (program, args) = shell_command(&env);
        SpawnSpec {
            program,
            args,
            cwd: cwd.to_path_buf(),
            env: terminal_env(&env),
            cols: 80,
            rows: 24,
            cell_width: 8,
            cell_height: 16,
        }
    }

    /// Open a shell in the worktree and show it. Works before the toolchain resolves.
    pub fn new_terminal(&mut self, pid: &ProjectId, wid: &WorktreeId, cx: &mut Context<Self>) {
        if self.quitting {
            return;
        }
        if self.is_project_missing(pid) || self.is_worktree_missing(pid, wid) {
            self.push_toast(ToastKind::Error, "This worktree is missing on disk.", cx);
            return;
        }
        let Some(cwd) = registry::find_worktree(&self.config, pid, wid).map(|w| w.path.clone())
        else {
            return;
        };
        let index = self.free_terminal_index(wid, None, cx);
        let id = self.add_terminal(pid.clone(), wid.clone(), cwd, index, None, cx);
        self.set_worktree_expanded(pid, wid, true, cx);
        self.select_terminal(id, cx);
    }

    /// `preferred` if no terminal in the worktree has it, else the smallest free number.
    fn free_terminal_index(&self, wid: &WorktreeId, preferred: Option<u32>, cx: &App) -> u32 {
        let used: Vec<u32> = self
            .terminals
            .iter()
            .filter(|t| &t.wid == wid)
            .map(|t| t.entity.read(cx).index())
            .collect();
        preferred
            .filter(|i| !used.contains(i))
            .unwrap_or_else(|| next_terminal_index(used))
    }

    fn add_terminal(
        &mut self,
        pid: ProjectId,
        wid: WorktreeId,
        cwd: PathBuf,
        index: u32,
        title: Option<String>,
        cx: &mut Context<Self>,
    ) -> TerminalRowId {
        let spec = self.terminal_spawn_spec(&cwd);
        let title = title.unwrap_or_else(|| terminal_title(&shell_name(&spec.program), index));
        let id = TerminalRowId(self.next_terminal_id);
        self.next_terminal_id += 1;
        let entity = cx.new(|cx| TerminalEntity::new(id, title, index, spec, cx));
        let sub = cx.subscribe(&entity, |_, _, _: &TerminalEvent, cx| cx.notify());
        self.terminals.push(TerminalRecord {
            id,
            pid,
            wid,
            cwd,
            entity,
            _sub: sub,
        });
        cx.notify();
        id
    }

    pub fn select_terminal(&mut self, id: TerminalRowId, cx: &mut Context<Self>) {
        let Some(loc) = self.terminal_location(id) else {
            return;
        };
        self.target_worktree = Some(loc);
        self.active_view = ActiveView::Terminal(id);
        cx.notify();
    }

    /// In-memory rename; blank input keeps the old title.
    pub fn rename_terminal(&mut self, id: TerminalRowId, raw: &str, cx: &mut Context<Self>) -> bool {
        let (Some(title), Some(entity)) =
            (registry::normalize_project_name(raw), self.terminal_entity(id))
        else {
            return false;
        };
        entity.update(cx, |e, cx| e.set_title(title, cx));
        cx.notify();
        true
    }

    /// Removes the row now; the shell is stopped in the background.
    pub fn close_terminal(&mut self, id: TerminalRowId, cx: &mut Context<Self>) -> Task<()> {
        let tasks = self.remove_terminals_where(|t| t.id == id, cx);
        cx.spawn(async move |_, _| {
            for t in tasks {
                t.await;
            }
        })
    }

    /// Stops every terminal (app quit); rows stay until the process ends.
    pub fn stop_all_terminals(&mut self, budget: TermStopBudget, cx: &mut Context<Self>) -> Task<()> {
        let entities: Vec<Entity<TerminalEntity>> =
            self.terminals.iter().map(|t| t.entity.clone()).collect();
        let tasks: Vec<Task<()>> = entities
            .into_iter()
            .map(|e| e.update(cx, |e, cx| e.shutdown(budget, cx)))
            .collect();
        cx.spawn(async move |_, _| {
            for t in tasks {
                t.await;
            }
        })
    }

    fn remove_terminals_where(
        &mut self,
        pred: impl Fn(&TerminalRecord) -> bool,
        cx: &mut Context<Self>,
    ) -> Vec<Task<()>> {
        let (gone, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut self.terminals)
            .into_iter()
            .partition(|t| pred(t));
        self.terminals = kept;
        if let ActiveView::Terminal(id) = &self.active_view
            && gone.iter().any(|t| &t.id == id)
        {
            self.active_view = ActiveView::Empty;
        }
        if !gone.is_empty() {
            cx.notify();
        }
        gone.into_iter()
            .map(|t| {
                t.entity
                    .update(cx, |e, cx| e.shutdown(TermStopBudget::single(), cx))
            })
            .collect()
    }

    /// Drops terminals whose worktree left the config, and a stale active view.
    fn reconcile_terminals(&mut self, cx: &mut Context<Self>) {
        let orphans: Vec<TerminalRowId> = self
            .terminals
            .iter()
            .filter(|t| registry::find_worktree(&self.config, &t.pid, &t.wid).is_none())
            .map(|t| t.id)
            .collect();
        for t in self.remove_terminals_where(|t| orphans.contains(&t.id), cx) {
            t.detach();
        }
        if let ActiveView::Terminal(id) = &self.active_view
            && self.terminal_entity(*id).is_none()
        {
            self.active_view = ActiveView::Empty;
        }
    }

    pub fn session_status(&self, id: &SessionId) -> Status {
        self.statuses.get(id).copied().unwrap_or(Status::Idle)
    }

    // ---- Validation, branches, watchers ----------------------------------------

    pub fn on_app_activated(&mut self, cx: &mut Context<Self>) {
        self.validate_all(cx);
    }

    pub fn validate_all(&mut self, cx: &mut Context<Self>) {
        let ids: Vec<ProjectId> = self.config.projects.iter().map(|p| p.id.clone()).collect();
        for id in ids {
            self.validate_project(&id, cx);
        }
    }

    fn validate_project(&mut self, pid: &ProjectId, cx: &mut Context<Self>) {
        let Some(project) = registry::find_project(&self.config, pid).cloned() else {
            return;
        };
        let git = self.git.clone();
        let pid = pid.clone();
        cx.spawn(async move |this, cx| {
            let health = cx
                .background_spawn(async move {
                    let root_exists = project.root_path.exists();
                    let listing = match (&git, root_exists) {
                        (Some(g), true) => match g.list_worktrees(&project.root_path).await {
                            Ok(l) => Some(l),
                            Err(e) => {
                                tracing::warn!(%e, "worktree list failed during validation");
                                None
                            }
                        },
                        _ => None,
                    };
                    registry::assess_project(
                        &project,
                        root_exists,
                        listing.as_deref(),
                        |p| p.exists(),
                        registry::same_dir,
                    )
                })
                .await;
            this.update(cx, |s, cx| s.apply_health(&pid, health, cx)).ok();
        })
        .detach();
    }

    fn apply_health(&mut self, pid: &ProjectId, health: ProjectHealth, cx: &mut Context<Self>) {
        let Some(project) = registry::find_project(&self.config, pid) else {
            return;
        };
        let wids: Vec<WorktreeId> = project.worktrees.iter().map(|w| w.id.clone()).collect();
        for wid in &wids {
            if health.missing || health.missing_worktrees.contains(wid) {
                self.watchers.unwatch(&(pid.clone(), wid.clone()));
            }
        }
        let changed = self.health.get(pid) != Some(&health);
        let healthy: Vec<WorktreeId> = wids
            .into_iter()
            .filter(|w| !health.missing && !health.missing_worktrees.contains(w))
            .collect();
        self.health.insert(pid.clone(), health);
        for wid in healthy {
            self.ensure_watcher(pid, &wid, cx);
            self.refresh_branch(pid, &wid, cx);
        }
        if changed {
            cx.notify();
        }
    }

    fn ensure_watcher(&mut self, pid: &ProjectId, wid: &WorktreeId, cx: &mut Context<Self>) {
        let key = (pid.clone(), wid.clone());
        if self.quitting || self.watchers.is_watching(&key) {
            return;
        }
        let (Some(git), Some(wt)) = (
            self.git.clone(),
            registry::find_worktree(&self.config, pid, wid),
        ) else {
            return;
        };
        let path = wt.path.clone();
        cx.spawn(async move |this, cx| {
            let head = cx
                .background_spawn(async move { git.resolve_head_file_path(&path).await })
                .await;
            match head {
                Ok(head) => {
                    this.update(cx, |s, _| {
                        if !s.quitting
                            && let Err(e) = s.watchers.watch(key, &head)
                        {
                            tracing::warn!(%e, "could not watch HEAD");
                        }
                    })
                    .ok();
                }
                Err(e) => tracing::warn!(%e, "could not resolve HEAD path"),
            }
        })
        .detach();
    }

    pub fn refresh_branch(&mut self, pid: &ProjectId, wid: &WorktreeId, cx: &mut Context<Self>) {
        if self.is_project_missing(pid) || self.is_worktree_missing(pid, wid) {
            return;
        }
        let (Some(git), Some(wt)) = (
            self.git.clone(),
            registry::find_worktree(&self.config, pid, wid),
        ) else {
            return;
        };
        let path = wt.path.clone();
        let wid = wid.clone();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_spawn(async move { git.read_live_branch(&path).await })
                .await;
            if let Ok(b) = res {
                this.update(cx, |s, cx| {
                    if s.branches.get(&wid) != Some(&b) {
                        s.branches.insert(wid, b);
                        cx.notify();
                    }
                })
                .ok();
            }
        })
        .detach();
    }

    // ---- Sessions ----------------------------------------------------------------

    fn create_session_record(
        &mut self,
        pid: &ProjectId,
        wid: &WorktreeId,
        cx: &mut Context<Self>,
    ) -> Option<SessionId> {
        refuse_while_quitting(self.quitting).ok()?;
        let session = registry::new_empty_session(Utc::now());
        let id = session.id.clone();
        let mut found = false;
        self.update_config(cx, |c| {
            if let Some(w) = registry::find_worktree_mut(c, pid, wid) {
                w.sessions.push(session);
                found = true;
            }
            registry::apply_last_settings(c, pid, &id);
        });
        self.set_worktree_expanded(pid, wid, true, cx);
        found.then_some(id)
    }

    pub fn new_session(
        &mut self,
        pid: &ProjectId,
        wid: &WorktreeId,
        cx: &mut Context<Self>,
    ) -> Option<SessionId> {
        if self.quitting || self.is_project_missing(pid) || self.is_worktree_missing(pid, wid) {
            return None;
        }
        self.reuse_blank_session(pid, wid, cx)
            .or_else(|| self.create_session_record(pid, wid, cx))
    }

    /// The worktree's blank session, made ready as a new one would be.
    fn reuse_blank_session(
        &mut self,
        pid: &ProjectId,
        wid: &WorktreeId,
        cx: &mut Context<Self>,
    ) -> Option<SessionId> {
        let worktree = registry::find_worktree(&self.config, pid, wid)?;
        let id = registry::reusable_empty_session(worktree, |id| {
            registry::has_transcript(&self.paths, id)
        })?;
        self.update_config(cx, |c| registry::apply_last_settings(c, pid, &id));
        // As the newest one it is listed first and isn't archived away.
        self.with_session(&id, cx, |s| s.updated_at = Utc::now());
        self.set_worktree_expanded(pid, wid, true, cx);
        Some(id)
    }

    pub fn select_session(&mut self, id: SessionId, cx: &mut Context<Self>) {
        let Some(loc) = registry::session_location(&self.config, &id) else {
            return;
        };
        self.target_worktree = Some(loc);
        self.active_view = ActiveView::Session(id);
        cx.notify();
    }

    fn with_session(
        &mut self,
        id: &SessionId,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut trlui_core::config::Session),
    ) {
        let Some((pid, wid)) = registry::session_location(&self.config, id) else {
            return;
        };
        self.update_config(cx, |c| {
            if let Some(s) = registry::find_worktree_mut(c, &pid, &wid)
                .and_then(|w| w.sessions.iter_mut().find(|s| &s.id == id))
            {
                f(s);
            }
        });
    }

    // ---- Search ------------------------------------------------------------------

    /// Every session of every project, archived ones too.
    pub fn threads(&self) -> Vec<ThreadInfo> {
        let mut threads = Vec::new();
        for project in &self.config.projects {
            for worktree in &project.worktrees {
                for session in &worktree.sessions {
                    threads.push(ThreadInfo {
                        id: session.id.clone(),
                        title: session.title.clone(),
                        project: project.name.clone(),
                        worktree: worktree.id.clone(),
                        updated_at: session.updated_at,
                        transcript: self.paths.session_transcript_path(&session.id),
                    });
                }
            }
        }
        threads
    }

    /// Open a thread and have its chat show the match, if it is in a message.
    pub fn open_match(&mut self, id: SessionId, at: At, query: Query, cx: &mut Context<Self>) {
        self.highlight_serial += 1;
        self.highlight = (at != At::Title).then(|| Highlight {
            session: id.clone(),
            at,
            query,
            serial: self.highlight_serial,
        });
        self.select_session(id, cx);
        cx.notify();
    }

    pub fn highlight(&self) -> Option<&Highlight> {
        self.highlight.as_ref()
    }

    pub fn clear_highlight(&mut self, cx: &mut Context<Self>) {
        if self.highlight.take().is_some() {
            cx.notify();
        }
    }

    // ---- Session entities --------------------------------------------------------

    pub fn session_entity(
        &mut self,
        id: &SessionId,
        cx: &mut Context<Self>,
    ) -> Option<Entity<SessionEntity>> {
        if let Some((e, _)) = self.sessions.get(id) {
            return Some(e.clone());
        }
        registry::session_location(&self.config, id)?;
        let path = self.paths.session_transcript_path(id);
        let sid = id.clone();
        let entity = cx.new(|cx| SessionEntity::new(sid, path, cx));
        let sub = cx.subscribe(&entity, Self::on_session_event);
        self.sessions.insert(id.clone(), (entity.clone(), sub));
        Some(entity)
    }

    /// The resolved toolchain and `claude`'s path, or why it can't be run.
    fn claude(&self) -> Result<(&ToolchainStatus, &Path), String> {
        if self.quitting {
            return Err("Trlui is quitting.".into());
        }
        let ToolchainState::Ready(status) = &self.toolchain.state else {
            return Err("Checking for claude…".into());
        };
        if let Some(msg) = claude_tool_message(&status.claude) {
            return Err(msg);
        }
        let ToolCheck::Ok { path, .. } = &status.claude else {
            return Err("Checking for claude…".into());
        };
        Ok((status, path))
    }

    /// What running `claude` outside a session needs.
    pub fn claude_access(&self) -> Result<(PathBuf, EnvMap, ToolCheck, u32), String> {
        let (status, path) = self.claude()?;
        let idle = self.config.defaults.claude_idle_timeout_minutes;
        Ok((path.to_path_buf(), status.env.clone(), status.claude.clone(), idle))
    }

    pub fn spawn_context(&self, id: &SessionId) -> Result<SpawnContext, String> {
        let (status, path) = self.claude()?;
        let (pid, wid) = registry::session_location(&self.config, id)
            .ok_or_else(|| "This session no longer exists.".to_string())?;
        if self.is_project_missing(&pid) || self.is_worktree_missing(&pid, &wid) {
            return Err("This worktree is missing on disk.".into());
        }
        let wt = registry::find_worktree(&self.config, &pid, &wid)
            .ok_or_else(|| "This worktree is missing on disk.".to_string())?;
        let session = wt
            .sessions
            .iter()
            .find(|s| &s.id == id)
            .ok_or_else(|| "This session no longer exists.".to_string())?;
        let defaults = &self.config.defaults;
        Ok(SpawnContext {
            claude_path: path.to_path_buf(),
            env: status.env.clone(),
            launch: launch_settings(&session.settings, &self.models, defaults),
            auto_mode: defaults.auto_mode(),
            idle_minutes: self.config.defaults.claude_idle_timeout_minutes,
            worktree: wt.path.clone(),
            claude_session_id: session.claude_session_id,
            started: session.claude_session_started,
            title_is_custom: session.title_is_custom,
            claude_check: status.claude.clone(),
            extra_args: Vec::new(),
        })
    }

    pub fn rename_session(&mut self, id: &SessionId, raw: &str, cx: &mut Context<Self>) -> bool {
        let Some(title) = registry::normalize_project_name(raw) else {
            return false;
        };
        self.with_session(id, cx, |s| {
            s.title = title;
            s.title_is_custom = true;
        });
        true
    }

    fn session_id_of(&self, entity: &Entity<SessionEntity>) -> Option<SessionId> {
        self.sessions
            .iter()
            .find(|(_, (e, _))| e.entity_id() == entity.entity_id())
            .map(|(id, _)| id.clone())
    }

    fn on_session_event(
        &mut self,
        entity: Entity<SessionEntity>,
        ev: &SessionEvent,
        cx: &mut Context<Self>,
    ) {
        let Some(id) = self.session_id_of(&entity) else {
            return;
        };
        match ev {
            SessionEvent::AutoTitle(t) => {
                let t = t.clone();
                self.with_session(&id, cx, |s| {
                    if !s.title_is_custom {
                        s.title = t;
                    }
                });
            }
            SessionEvent::Started => {
                self.with_session(&id, cx, |s| s.claude_session_started = true);
                self.flush_now(cx).detach();
            }
            SessionEvent::ClaudeIdChanged(new) => {
                let new = *new;
                self.with_session(&id, cx, |s| s.claude_session_id = new);
                self.flush_now(cx).detach();
            }
            SessionEvent::ModelSeen(m) => {
                let m = m.clone();
                let same = self
                    .config
                    .projects
                    .iter()
                    .flat_map(|p| &p.worktrees)
                    .flat_map(|w| &w.sessions)
                    .find(|s| s.id == id)
                    .is_some_and(|s| s.stats.last_model.as_deref() == Some(m.as_str()));
                if !same {
                    self.with_session(&id, cx, |s| s.stats.last_model = Some(m));
                }
            }
            SessionEvent::ModeChanged(mode) => {
                let mode = *mode;
                // The session only: the project's default stays what was picked.
                if self.config.defaults.session_mode(self.session_settings(&id).mode) != mode {
                    self.with_session(&id, cx, |s| s.settings.mode = Some(mode));
                    cx.notify();
                }
            }
            SessionEvent::TurnFinished { usage, duration_ms, count_usage } => {
                let (usage, duration_ms, count_usage) = (*usage, *duration_ms, *count_usage);
                self.with_session(&id, cx, |s| {
                    apply_turn_stats(&mut s.stats, &usage, duration_ms, count_usage);
                    s.updated_at = Utc::now();
                });
            }
            SessionEvent::RefreshBranch => {
                if let Some((pid, wid)) = registry::session_location(&self.config, &id) {
                    self.refresh_branch(&pid, &wid, cx);
                }
            }
            SessionEvent::Toast(t) => self.push_toast(ToastKind::Info, t.clone(), cx),
            SessionEvent::StatusChanged(st) => {
                if *st == Status::Running {
                    self.with_session(&id, cx, mark_used);
                }
                self.statuses.insert(id, *st);
                cx.notify();
            }
            SessionEvent::Transcript(_) => {}
        }
    }

    fn drop_session_entities(&mut self, ids: &[SessionId]) {
        for id in ids {
            self.sessions.remove(id);
            self.statuses.remove(id);
        }
    }

    pub fn archive_session(&mut self, id: &SessionId, cx: &mut Context<Self>) {
        let Some((entity, _)) = self.sessions.get(id) else {
            self.finish_archive(id, cx);
            return;
        };
        let entity = entity.clone();
        let stop = entity.update(cx, |e, cx| e.shutdown(StopBudgets::single(), cx));
        let id = id.clone();
        cx.spawn(async move |this, cx| {
            stop.await;
            this.update(cx, |s, cx| {
                s.finish_archive(&id, cx);
                s.drop_session_entities(std::slice::from_ref(&id));
            })
            .ok();
        })
        .detach();
    }

    fn finish_archive(&mut self, id: &SessionId, cx: &mut Context<Self>) {
        self.with_session(id, cx, |s| s.archived = true);
        if self.active_view == ActiveView::Session(id.clone()) {
            self.active_view = ActiveView::Empty;
            cx.notify();
        }
    }

    pub fn unarchive_session(&mut self, id: &SessionId, cx: &mut Context<Self>) {
        self.with_session(id, cx, mark_used);
    }

    /// Archives what is past the most recently used sessions of each worktree. Sessions
    /// that are working or on screen stay until they no longer are.
    fn archive_old_sessions(&mut self, cx: &mut Context<Self>) {
        if self.quitting {
            return;
        }
        let keep = |id: &SessionId| {
            matches!(self.session_status(id), Status::Running | Status::Waiting)
                || self.active_view == ActiveView::Session(id.clone())
        };
        let old: Vec<SessionId> = self
            .config
            .projects
            .iter()
            .flat_map(|p| &p.worktrees)
            .flat_map(|w| registry::sessions_to_archive(w, keep))
            .collect();
        for id in old {
            // Marked before its process ends, so the next pass doesn't pick it again.
            self.with_session(&id, cx, |s| s.archived = true);
            let Some((entity, _)) = self.sessions.get(&id) else {
                continue;
            };
            let entity = entity.clone();
            let stop = entity.update(cx, |e, cx| e.shutdown(StopBudgets::single(), cx));
            cx.spawn(async move |this, cx| {
                stop.await;
                this.update(cx, |s, _| {
                    // It may have been opened or unarchived meanwhile.
                    if s.is_archived(&id) && s.active_view != ActiveView::Session(id.clone()) {
                        s.drop_session_entities(std::slice::from_ref(&id));
                    }
                })
                .ok();
            })
            .detach();
        }
    }

    fn is_archived(&self, id: &SessionId) -> bool {
        self.config
            .projects
            .iter()
            .flat_map(|p| &p.worktrees)
            .flat_map(|w| &w.sessions)
            .any(|s| &s.id == id && s.archived)
    }

    /// Archived sessions only: removes the transcript and the entry.
    pub fn delete_session_permanently(&mut self, id: &SessionId, cx: &mut Context<Self>) {
        let Some((pid, wid)) = registry::session_location(&self.config, id) else {
            return;
        };
        let archived = registry::find_worktree(&self.config, &pid, &wid)
            .and_then(|w| w.sessions.iter().find(|s| &s.id == id))
            .is_some_and(|s| s.archived);
        if !archived {
            return;
        }
        self.drop_session_entities(std::slice::from_ref(id));
        let warnings = registry::delete_transcripts(&self.paths, std::slice::from_ref(id));
        if !warnings.is_empty() {
            self.push_toast(ToastKind::Info, warnings.join("\n"), cx);
        }
        self.update_config(cx, |c| {
            if let Some(w) = registry::find_worktree_mut(c, &pid, &wid) {
                w.sessions.retain(|s| &s.id != id);
            }
        });
        self.reconcile(cx);
    }

    pub fn toggle_show_archived(&mut self, pid: &ProjectId, wid: &WorktreeId, cx: &mut Context<Self>) {
        self.update_config(cx, |c| {
            if let Some(w) = registry::find_worktree_mut(c, pid, wid) {
                w.show_archived = !w.show_archived;
            }
        });
    }

    pub fn set_worktree_expanded(
        &mut self,
        pid: &ProjectId,
        wid: &WorktreeId,
        expanded: bool,
        cx: &mut Context<Self>,
    ) {
        if registry::find_worktree(&self.config, pid, wid).is_none_or(|w| w.collapsed != expanded) {
            return;
        }
        self.update_config(cx, |c| {
            if let Some(w) = registry::find_worktree_mut(c, pid, wid) {
                w.collapsed = !expanded;
            }
        });
    }

    // ---- Worktrees -----------------------------------------------------------------

    pub fn attach_worktree(
        &mut self,
        pid: &ProjectId,
        path: PathBuf,
        cx: &mut Context<Self>,
    ) -> Option<WorktreeId> {
        let project = registry::find_project(&self.config, pid)?;
        let existing = project
            .worktrees
            .iter()
            .find(|w| registry::same_dir(&w.path, &path))
            .map(|w| w.id.clone());
        let wid = match existing {
            Some(w) => w,
            None => {
                let mut id = None;
                self.update_config(cx, |c| {
                    if let Some(p) = registry::find_project_mut(c, pid) {
                        id = Some(registry::attach_worktree(p, path));
                    }
                });
                id?
            }
        };
        self.after_worktree_added(pid, &wid, cx);
        Some(wid)
    }

    fn after_worktree_added(&mut self, pid: &ProjectId, wid: &WorktreeId, cx: &mut Context<Self>) {
        self.set_expanded(pid, true, cx);
        self.set_worktree_expanded(pid, wid, true, cx);
        self.set_target_worktree(Some((pid.clone(), wid.clone())), cx);
        self.ensure_watcher(pid, wid, cx);
        self.refresh_branch(pid, wid, cx);
        self.validate_project(pid, cx);
    }

    pub fn register_created_worktree(
        &mut self,
        pid: &ProjectId,
        created: &CreatedWorktree,
        cx: &mut Context<Self>,
    ) -> Option<WorktreeId> {
        let mut id = None;
        self.update_config(cx, |c| {
            if let Some(p) = registry::find_project_mut(c, pid) {
                id = Some(registry::register_created_worktree(p, created));
            }
        });
        let wid = id?;
        self.after_worktree_added(pid, &wid, cx);
        if let Some(sid) = self.create_session_record(pid, &wid, cx) {
            self.select_session(sid.clone(), cx);
            self.pending_composer_focus = Some(sid);
        }
        Some(wid)
    }

    fn forget_worktree(&mut self, pid: &ProjectId, wid: &WorktreeId, cx: &mut Context<Self>) {
        self.watchers.unwatch(&(pid.clone(), wid.clone()));
        let Some(wt) = registry::find_worktree(&self.config, pid, wid) else {
            return;
        };
        let ids = registry::worktree_session_ids(wt);
        self.drop_session_entities(&ids);
        let warnings = registry::delete_transcripts(&self.paths, &ids);
        if !warnings.is_empty() {
            self.push_toast(ToastKind::Info, warnings.join("\n"), cx);
        }
        let mut removed = false;
        self.update_config(cx, |c| removed = registry::remove_worktree(c, pid, wid).is_ok());
        if removed {
            self.branches.remove(wid);
            if let Some(h) = self.health.get_mut(pid) {
                h.missing_worktrees.remove(wid);
            }
        }
        self.reconcile(cx);
    }

    /// Missing worktrees only: deletes transcripts and the config entry.
    pub fn remove_worktree_from_trlui(
        &mut self,
        pid: &ProjectId,
        wid: &WorktreeId,
        cx: &mut Context<Self>,
    ) {
        if !self.is_worktree_missing(pid, wid) {
            return;
        }
        self.forget_worktree(pid, wid, cx);
    }

    pub fn prune_and_remove(
        &mut self,
        pid: &ProjectId,
        wid: &WorktreeId,
        cx: &mut Context<Self>,
    ) -> Task<()> {
        let (Some(git), Some(project)) = (
            self.git.clone(),
            registry::find_project(&self.config, pid),
        ) else {
            return Task::ready(());
        };
        let root = project.root_path.clone();
        let (pid, wid) = (pid.clone(), wid.clone());
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_spawn(async move {
                    git.runner()
                        .exec(
                            vec!["-C".into(), root.into(), "worktree".into(), "prune".into()],
                            CmdKind::Local,
                            None,
                        )
                        .await
                })
                .await;
            this.update(cx, |s, cx| match res {
                Ok(_) => s.remove_worktree_from_trlui(&pid, &wid, cx),
                Err(e) => s.push_toast(ToastKind::Error, e.to_string(), cx),
            })
            .ok();
        })
    }

    pub fn resolve_delete_context(&self, pid: &ProjectId) -> Option<(GitEngine, trlui_core::config::Project)> {
        Some((
            self.git.clone()?,
            registry::find_project(&self.config, pid)?.clone(),
        ))
    }

    pub fn delete_worktree(
        &mut self,
        pid: &ProjectId,
        wid: &WorktreeId,
        delete_branch: Option<String>,
        force_unlock: bool,
        cx: &mut Context<Self>,
    ) -> Task<Result<(), String>> {
        let (Some((git, project)), Some(wt)) = (
            self.resolve_delete_context(pid),
            registry::find_worktree(&self.config, pid, wid).cloned(),
        ) else {
            return Task::ready(Err("This worktree no longer exists".into()));
        };
        if wt.is_main {
            return Task::ready(Err("The main worktree can't be deleted".into()));
        }
        let stop = self.stop_processes_in(&ProcessScope::Worktree(pid.clone(), wid.clone()), cx);
        let (pid, wid) = (pid.clone(), wid.clone());
        cx.spawn(async move |this, cx| {
            stop.await;
            let outcome = cx
                .background_spawn(async move {
                    let remote = git.resolve_base_remote(&project).await.ok().flatten();
                    let default_branch = git
                        .resolve_default_branch(&project, remote.as_deref(), None)
                        .await
                        .ok();
                    git.execute_worktree_delete(&DeleteRequest {
                        main_path: &project.root_path,
                        worktree_path: &wt.path,
                        created_by_trlui: wt.created_by_trlui,
                        delete_branch: delete_branch.as_deref(),
                        default_branch: default_branch.as_deref(),
                        force_unlock,
                    })
                    .await
                })
                .await;
            match outcome {
                Err(e) => {
                    let msg = e.to_string();
                    this.update(cx, |s, cx| s.push_toast(ToastKind::Error, msg.clone(), cx))
                        .ok();
                    Err(msg)
                }
                Ok(out) => {
                    this.update(cx, |s, cx| {
                        for w in out.warnings {
                            s.push_toast(ToastKind::Info, w, cx);
                        }
                        s.forget_worktree(&pid, &wid, cx);
                    })
                    .map_err(|e| e.to_string())
                }
            }
        })
    }
}

/// A used session is in the list and the most recent one.
fn mark_used(s: &mut trlui_core::config::Session) {
    s.archived = false;
    s.updated_at = Utc::now();
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;

    #[test]
    fn launch_settings_drop_what_the_model_cannot_take() {
        let models = [
            model("default", &["low", "high"]),
            model("opus", &["low", "high"]),
            model("claude-old", &[]),
        ];
        let defaults = DefaultsConfig::default();
        let pick = |model: Option<&str>, effort: Option<&str>| {
            let settings = SessionSettings {
                model: model.map(String::from),
                effort: effort.map(String::from),
                mode: None,
            };
            let l = launch_settings(&settings, &models, &defaults);
            (l.model, l.effort)
        };
        let s = |v: &str| Some(v.to_string());
        assert_eq!(pick(None, None), (None, None));
        assert_eq!(pick(Some("default"), Some("low")), (None, s("low")));
        assert_eq!(pick(Some("opus"), Some("high")), (s("opus"), s("high")));
        assert_eq!(pick(Some("claude-old"), Some("high")), (s("claude-old"), None));
        assert_eq!(pick(Some("opus"), Some("max")), (s("opus"), None));
        // Without the list the saved pick is passed on as it is.
        let settings = SessionSettings { effort: s("max"), ..Default::default() };
        assert_eq!(launch_settings(&settings, &[], &defaults).effort, s("max"));
    }

    fn model(value: &str, efforts: &[&str]) -> ModelInfo {
        ModelInfo {
            value: value.into(),
            display_name: value.into(),
            effort_levels: efforts.iter().map(|e| e.to_string()).collect(),
            older: false,
        }
    }
    use trlui_core::config::LoadOutcome;

    fn status_ok() -> ToolchainStatus {
        ToolchainStatus {
            env: Default::default(),
            git: ToolCheck::Missing,
            claude: ToolCheck::Missing,
        }
    }

    #[gpui::test]
    fn a_restart_brings_back_sessions_drafts_and_terminals(cx: &mut gpui::TestAppContext) {
        // The toolchain probe and the shells run on real threads.
        cx.executor().allow_parking();
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        let inner = repo.join("inner");
        std::fs::create_dir_all(&inner).unwrap();
        let paths = TrluiPaths::from_base(dir.path().join(".trlui"));

        let mut config = Config::default();
        let res = trlui_core::git::OpenPathResolution {
            main_path: repo.clone(),
            matched_path: repo.clone(),
            is_main: true,
        };
        let opened = registry::apply_open_path(&mut config, &res, registry::same_dir);
        let (pid, wid) = (opened.project_id, opened.worktree_id);

        let first = cx.new(|cx| AppState::new(paths.clone(), config, cx));
        let (sid, term) = first.update(cx, |s, cx| {
            let sid = s.new_session(&pid, &wid, cx).unwrap();
            s.set_draft(&sid, "half a thought".into(), cx);
            s.new_terminal(&pid, &wid, cx);
            let term = s.terminals[0].id;
            s.rename_terminal(term, "build", cx);
            s.new_session(&pid, &wid, cx).unwrap();
            s.select_session(sid.clone(), cx);
            s.select_terminal(term, cx);
            s.set_worktree_expanded(&pid, &wid, false, cx);
            (sid, term)
        });
        let cd = if cfg!(windows) {
            format!("cd /d \"{}\"\r", inner.display())
        } else {
            format!("cd '{}'\r", inner.display())
        };
        first.update(cx, |s, cx| {
            let entity = s.terminal_entity(term).unwrap();
            entity.update(cx, |e, _| e.write(cd.into_bytes()));
        });
        let want = std::fs::canonicalize(&inner).unwrap();
        let end = Instant::now() + Duration::from_secs(10);
        while !first.update(cx, |s, cx| {
            s.record_cwds(cx);
            std::fs::canonicalize(&s.terminals[0].cwd).is_ok_and(|c| c == want)
        }) {
            assert!(Instant::now() < end, "cwd never recorded");
            std::thread::sleep(Duration::from_millis(100));
        }

        // Close: save, then stop the shells.
        let saved = first.update(cx, |s, cx| {
            s.stop_all_terminals(TermStopBudget::single(), cx).detach();
            s.config.clone()
        });
        ConfigStore::save_atomic(&paths, &saved).unwrap();
        let LoadOutcome::Loaded(loaded) = ConfigStore::load(&paths).unwrap() else {
            panic!("expected Loaded");
        };

        let second = cx.new(|cx| AppState::new(paths.clone(), loaded, cx));
        second.update(cx, |s, _| {
            let sessions = &registry::find_worktree(&s.config, &pid, &wid).unwrap().sessions;
            assert_eq!(sessions.len(), 2, "the unsent sessions are both there");
            assert_eq!(s.draft(&sid), "half a thought");
            assert!(s.terminals.is_empty(), "shells wait for the login environment");
        });
        second.update(cx, |s, cx| {
            s.restore_terminals(cx);
            let t = &s.terminals[0];
            assert_eq!(std::fs::canonicalize(&t.cwd).unwrap(), want);
            assert_eq!(s.terminals_for(&wid, cx)[0].title, "build");
            assert_eq!(s.active_view, ActiveView::Terminal(t.id));
            let folded = registry::find_worktree(&s.config, &pid, &wid).unwrap().collapsed;
            assert!(folded, "restoring terminals leaves the worktree folded");
            s.stop_all_terminals(TermStopBudget::single(), cx).detach();
        });
    }

    #[gpui::test]
    fn new_session_reuses_a_blank_one(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (state, pid, wid) = one_project(&dir, cx);
        state.update(cx, |s, cx| {
            let count = |s: &AppState| {
                registry::find_worktree(&s.config, &pid, &wid).unwrap().sessions.len()
            };
            let first = s.new_session(&pid, &wid, cx).unwrap();
            assert_eq!(s.new_session(&pid, &wid, cx).unwrap(), first);
            assert_eq!(count(s), 1);

            s.set_draft(&first, "half a thought".into(), cx);
            let second = s.new_session(&pid, &wid, cx).unwrap();
            assert_ne!(second, first);

            // A prompt leaves a transcript.
            let transcript = s.paths.session_transcript_path(&second);
            std::fs::create_dir_all(transcript.parent().unwrap()).unwrap();
            std::fs::write(transcript, "{}\n").unwrap();
            assert_ne!(s.new_session(&pid, &wid, cx).unwrap(), second);
            assert_eq!(count(s), 3);
        });
    }

    #[gpui::test]
    fn starting_drops_blank_sessions(cx: &mut gpui::TestAppContext) {
        cx.executor().allow_parking();
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let mut config = Config::default();
        let res = trlui_core::git::OpenPathResolution {
            main_path: repo.clone(),
            matched_path: repo,
            is_main: true,
        };
        let opened = registry::apply_open_path(&mut config, &res, registry::same_dir);
        let (pid, wid) = (opened.project_id, opened.worktree_id);
        let drafted = {
            let mut s = registry::new_empty_session(Utc::now());
            s.draft = "half a thought".into();
            s
        };
        let blank = registry::new_empty_session(Utc::now());
        let (kept, shown) = (drafted.id.clone(), blank.id.clone());
        registry::find_worktree_mut(&mut config, &pid, &wid)
            .unwrap()
            .sessions
            .extend([drafted, blank]);
        config.workspace.selected = Some(SavedSelection::Session(shown));
        let paths = TrluiPaths::from_base(dir.path().join(".trlui"));

        let state = cx.new(|cx| AppState::restore(paths, config, cx));
        state.update(cx, |s, _| {
            let sessions = &registry::find_worktree(&s.config, &pid, &wid).unwrap().sessions;
            let ids: Vec<_> = sessions.iter().map(|s| s.id.clone()).collect();
            assert_eq!(ids, [kept]);
            assert_eq!(s.active_view, ActiveView::Empty);
        });
    }

    /// One project whose main worktree is `<dir>/repo`.
    fn one_project(
        dir: &tempfile::TempDir,
        cx: &mut gpui::TestAppContext,
    ) -> (Entity<AppState>, ProjectId, WorktreeId) {
        // The toolchain probe runs on real threads.
        cx.executor().allow_parking();
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let mut config = Config::default();
        let res = trlui_core::git::OpenPathResolution {
            main_path: repo.clone(),
            matched_path: repo,
            is_main: true,
        };
        let opened = registry::apply_open_path(&mut config, &res, registry::same_dir);
        let paths = TrluiPaths::from_base(dir.path().join(".trlui"));
        let state = cx.new(|cx| AppState::new(paths, config, cx));
        (state, opened.project_id, opened.worktree_id)
    }

    #[gpui::test]
    fn a_new_session_or_terminal_unfolds_its_worktree(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (state, pid, wid) = one_project(&dir, cx);
        state.update(cx, |s, cx| {
            let folded = |s: &AppState| registry::find_worktree(&s.config, &pid, &wid).unwrap().collapsed;
            s.set_worktree_expanded(&pid, &wid, false, cx);
            assert!(folded(s));
            s.new_session(&pid, &wid, cx).unwrap();
            assert!(!folded(s));
            s.set_worktree_expanded(&pid, &wid, false, cx);
            s.new_terminal(&pid, &wid, cx);
            assert!(!folded(s));
            s.stop_all_terminals(TermStopBudget::single(), cx).detach();
        });
    }

    #[gpui::test]
    fn old_sessions_are_archived_by_themselves(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (state, pid, wid) = one_project(&dir, cx);
        let add = |cx: &mut gpui::TestAppContext| {
            let id = state.update(cx, |s, cx| {
                let id = s.new_session(&pid, &wid, cx).unwrap();
                // Or the next New Session would reuse it.
                s.set_draft(&id, "hi".into(), cx);
                id
            });
            cx.run_until_parked();
            // Later sessions get a later time.
            std::thread::sleep(Duration::from_millis(2));
            id
        };
        let archived = |cx: &mut gpui::TestAppContext, ids: &[SessionId]| {
            state.read_with(cx, |s, _| ids.iter().map(|id| s.is_archived(id)).collect::<Vec<_>>())
        };
        let show = |cx: &mut gpui::TestAppContext, id: &SessionId| {
            state.update(cx, |s, cx| s.select_session(id.clone(), cx));
            cx.run_until_parked();
        };

        let mut ids: Vec<SessionId> = (0..8).map(|_| add(cx)).collect();
        assert!(!archived(cx, &ids).contains(&true));

        // The one on screen stays, though it is the oldest; the entity is live.
        show(cx, &ids[0]);
        state.update(cx, |s, cx| s.session_entity(&ids[0], cx).unwrap());
        ids.push(add(cx));
        assert!(!archived(cx, &ids).contains(&true));
        show(cx, &ids[8]);
        assert_eq!(archived(cx, &ids[..2]), [true, false]);
        state.read_with(cx, |s, _| {
            assert!(!s.sessions.contains_key(&ids[0]));
            assert_eq!(s.active_view, ActiveView::Session(ids[8].clone()));
        });

        // Unarchived, it is the most recent; the least recent one leaves instead.
        state.update(cx, |s, cx| s.unarchive_session(&ids[0], cx));
        cx.run_until_parked();
        assert_eq!(archived(cx, &ids[..3]), [false, true, false]);

        // A prompt does the same. A working session is never archived.
        let entity = state.update(cx, |s, cx| s.session_entity(&ids[1], cx).unwrap());
        entity.update(cx, |_, cx| cx.emit(SessionEvent::StatusChanged(Status::Running)));
        cx.run_until_parked();
        assert_eq!(archived(cx, &ids[..4]), [false, false, true, false]);
        for _ in 0..8 {
            ids.push(add(cx));
        }
        assert_eq!(archived(cx, &ids[..2]), [true, false]);
        entity.update(cx, |_, cx| cx.emit(SessionEvent::StatusChanged(Status::Idle)));
        cx.run_until_parked();
        assert_eq!(archived(cx, &ids[1..2]), [true]);
    }

    #[test]
    fn gate_wakes_early_and_late_waiters() {
        let mut g = ToolchainGate::new();
        let early1 = g.wait();
        let early2 = g.wait();
        assert!(matches!(g.state, ToolchainState::Resolving));
        g.resolve(status_ok());
        let late = g.wait();
        smol::block_on(async {
            for rx in [early1, early2, late] {
                assert!(rx.recv().await.is_ok());
                assert!(rx.recv().await.is_err());
            }
        });
        assert!(matches!(g.state, ToolchainState::Ready(_)));
    }

    #[test]
    fn sequencer_skips_stale_generation() {
        let mut s = SaveSequencer::default();
        let a = s.next();
        let b = s.next();
        assert!(s.should_write(b));
        assert!(!s.should_write(a));
        assert!(!s.should_write(b));
        let c = s.next();
        assert!(s.should_write(c));
    }
}
