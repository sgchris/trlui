//! Root application state: config ownership, debounced saves, toolchain gate.

use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gpui::{AppContext as _, Context, SharedString, Task};
use trlui_core::TrluiPaths;
use trlui_core::config::{Config, ConfigSaveError, ConfigStore, WindowBounds};
use trlui_core::env::{ToolCheck, ToolchainStatus, check_toolchain, resolve_login_env};
use trlui_core::ids::{ProjectId, WorktreeId};
use trlui_core::ipc::IpcResponse;

use crate::layout::{SIDEBAR_MAX, SIDEBAR_MIN};
use crate::ui::banner::is_available;

const SAVE_DEBOUNCE: Duration = Duration::from_millis(500);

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

    pub fn state(&self) -> &ToolchainState {
        &self.state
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

/// Orders config writes so a stale snapshot never overwrites a newer one.
#[derive(Default)]
pub struct SaveSequencer {
    issued: u64,
    last_written: u64,
}

impl SaveSequencer {
    pub fn next(&mut self) -> u64 {
        self.issued += 1;
        self.issued
    }

    pub fn should_write(&mut self, generation: u64) -> bool {
        if generation > self.last_written {
            self.last_written = generation;
            true
        } else {
            false
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActiveView {
    Empty,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastKind {
    Info,
    Error,
}

#[derive(Debug, Clone)]
pub struct Toast {
    pub kind: ToastKind,
    pub message: SharedString,
}

pub struct AppState {
    paths: TrluiPaths,
    config: Config,
    toolchain: ToolchainGate,
    sequencer: Arc<Mutex<SaveSequencer>>,
    pending_save: Option<Task<()>>,
    save_error_shown: bool,
    toasts: Vec<Toast>,
    target_worktree: Option<(ProjectId, WorktreeId)>,
    active_view: ActiveView,
}

impl AppState {
    pub fn new(paths: TrluiPaths, config: Config, cx: &mut Context<Self>) -> Self {
        let defaults = config.defaults.clone();
        let probe = cx.background_spawn(async move {
            check_toolchain(resolve_login_env().await, &defaults).await
        });
        cx.spawn(async move |this, cx| {
            let status = probe.await;
            for (name, check) in [("git", &status.git), ("claude", &status.claude)] {
                if !matches!(check, ToolCheck::Ok { .. }) {
                    tracing::warn!(tool = name, ?check, "toolchain check failed");
                }
            }
            this.update(cx, |s, cx| {
                s.toolchain.resolve(status);
                cx.notify();
            })
            .ok();
        })
        .detach();

        Self {
            paths,
            config,
            toolchain: ToolchainGate::new(),
            sequencer: Arc::new(Mutex::new(SaveSequencer::default())),
            pending_save: None,
            save_error_shown: false,
            toasts: Vec::new(),
            target_worktree: None,
            active_view: ActiveView::Empty,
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

    pub fn claude_available(&self) -> bool {
        match &self.toolchain.state {
            ToolchainState::Resolving => false,
            ToolchainState::Ready(s) => is_available(&s.claude),
        }
    }

    pub fn wait_for_toolchain(
        &mut self,
    ) -> impl Future<Output = Option<Arc<ToolchainStatus>>> + 'static {
        let rx = self.toolchain.wait();
        async move { rx.recv().await.ok() }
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

    pub fn set_active_view(&mut self, v: ActiveView, cx: &mut Context<Self>) {
        self.active_view = v;
        cx.notify();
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

    /// Task 05 hook: opening paths is not supported yet.
    pub fn handle_open_path(&mut self, _path: String, _cx: &mut Context<Self>) -> Task<IpcResponse> {
        Task::ready(IpcResponse::error("Opening paths is not supported yet"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status_ok() -> ToolchainStatus {
        ToolchainStatus {
            env: Default::default(),
            git: ToolCheck::Missing,
            claude: ToolCheck::Missing,
        }
    }

    #[test]
    fn gate_wakes_early_and_late_waiters() {
        let mut g = ToolchainGate::new();
        let early1 = g.wait();
        let early2 = g.wait();
        assert!(matches!(g.state(), ToolchainState::Resolving));
        g.resolve(status_ok());
        let late = g.wait();
        smol::block_on(async {
            for rx in [early1, early2, late] {
                assert!(rx.recv().await.is_ok());
                assert!(rx.recv().await.is_err());
            }
        });
        assert!(matches!(g.state(), ToolchainState::Ready(_)));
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
