//! Quitting over every screen (Spec §11.2, database spec §12).

use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{App, Context, Entity, Global, Window};
use trlui_core::ipc::{InstanceLock, IpcServer};

use super::confirm::{ConfirmSpec, open_confirm};
use super::{Shell, UnfinishedWork};

/// Stragglers are killed this long after quitting starts.
pub const QUIT_KILL_AT: Duration = Duration::from_millis(5500);
/// Quitting stops waiting here, leaving room to save inside 6 s.
pub const QUIT_DRAIN_CAP: Duration = Duration::from_millis(5800);

#[derive(Debug, PartialEq, Eq)]
pub enum QuitDecision {
    Ignore,
    /// The dialog is already open; bring it into view.
    Surface,
    Prompt(String),
    Start,
}

/// One question naming all the unfinished work, or `None` when there is none.
pub fn quit_question(work: &[UnfinishedWork]) -> Option<String> {
    let (last, rest) = work.split_last()?;
    let mut question = if rest.is_empty() {
        last.text.clone()
    } else {
        let rest: Vec<&str> = rest.iter().map(|w| w.text.as_str()).collect();
        format!("{} and {}", rest.join(", "), last.text)
    };
    question.push_str(". ");
    let mut warned: Vec<&str> = Vec::new();
    for warning in work.iter().filter_map(|w| w.warning.as_deref()) {
        if !warned.contains(&warning) {
            warned.push(warning);
            question.push_str(warning);
            question.push(' ');
        }
    }
    question.push_str("Quit anyway?");
    Some(question)
}

pub fn quit_decision(question: Option<String>, prompt_open: bool, stopping: bool) -> QuitDecision {
    if stopping {
        return QuitDecision::Ignore;
    }
    if prompt_open {
        return QuitDecision::Surface;
    }
    question.map_or(QuitDecision::Start, QuitDecision::Prompt)
}

#[derive(Debug, PartialEq, Eq)]
pub enum DrainOutcome {
    Clean,
    Killed,
    TimedOut,
}

/// Await `work`; call `kill` at `kill_at` and give up at `cap`.
pub async fn drain_with_deadline(
    work: impl Future<Output = ()>,
    kill_at: Duration,
    cap: Duration,
    kill: impl FnOnce(),
) -> DrainOutcome {
    let start = Instant::now();
    let mut work = std::pin::pin!(work);
    if done_by(work.as_mut(), start + kill_at).await {
        return DrainOutcome::Clean;
    }
    kill();
    if done_by(work, start + cap).await {
        DrainOutcome::Killed
    } else {
        DrainOutcome::TimedOut
    }
}

async fn done_by(work: Pin<&mut impl Future<Output = ()>>, deadline: Instant) -> bool {
    smol::future::or(
        async {
            work.await;
            true
        },
        async {
            smol::Timer::at(deadline).await;
            false
        },
    )
    .await
}

/// The single-instance lock and IPC server, held until quit.
pub struct ProcessGuards {
    lock: Option<InstanceLock>,
    server: Option<IpcServer>,
}

impl Global for ProcessGuards {}

impl ProcessGuards {
    pub fn new(lock: InstanceLock, server: Option<IpcServer>) -> Self {
        Self { lock: Some(lock), server }
    }

    /// Remove the socket, then release the lock. Safe to call twice.
    pub fn release(&mut self) {
        self.server.take();
        self.lock.take();
    }
}


/// Entry point of every user-initiated Quit (`Cmd+Q`, `Cmd+W`, menu, close
/// button): quit at once when nothing would be lost, otherwise ask first.
pub fn request_quit(shell: &Entity<Shell>, window: &mut Window, cx: &mut App) {
    let decision = {
        let shell = shell.read(cx);
        let question = quit_question(&shell.unfinished_work(cx));
        quit_decision(question, shell.quit_prompt_open(), shell.is_quitting())
    };
    match decision {
        QuitDecision::Ignore => {}
        QuitDecision::Surface => window.activate_window(),
        QuitDecision::Start => shell.update(cx, |s, cx| s.begin_quit(cx)),
        QuitDecision::Prompt(body) => {
            // The dialog owns the token, so any way of dismissing it drops it.
            let token = Rc::new(());
            shell.update(cx, |s, _| s.set_quit_prompt(Rc::downgrade(&token)));
            let shell = shell.clone();
            // A dialog in a minimized window would make Cmd+Q look dead.
            window.activate_window();
            open_confirm(
                ConfirmSpec {
                    title: "Quit Trlui?".into(),
                    body: body.into(),
                    items: vec![],
                    confirm_label: "Quit".into(),
                    destructive: true,
                    focus_cancel: false,
                },
                move |_, cx| {
                    let _open = &token;
                    shell.update(cx, |s, cx| s.begin_quit(cx));
                },
                window,
                cx,
            );
        }
    }
}

impl Shell {
    /// Stop every screen within the quit budget, save, release the lock and exit.
    pub fn begin_quit(&mut self, cx: &mut Context<Self>) {
        if self.quitting {
            return;
        }
        self.quitting = true;
        cx.notify();
        let tasks: Vec<_> = self.screens.iter().map(|s| s.shutdown(cx)).collect();
        let (kill_at, cap) = self.deadlines;
        cx.spawn(async move |this, cx| {
            let started = Instant::now();
            // The tasks already run side by side; this only waits for all of them.
            let work = async {
                for task in tasks {
                    task.await;
                }
            };
            let outcome = drain_with_deadline(work, kill_at, cap, || {
                this.update(cx, |s, cx| s.kill_all(cx)).ok();
            })
            .await;
            this.update(cx, |s, cx| {
                s.flush_and_release(cx);
                s.quit_finished = true;
                tracing::info!(?outcome, elapsed_ms = started.elapsed().as_millis() as u64, "quit");
                cx.quit();
            })
            .ok();
        })
        .detach();
    }

    /// Synchronous fallback for quit paths that cannot wait (Dock menu, logout).
    pub fn emergency_stop(&mut self, cx: &mut Context<Self>) {
        self.quitting = true;
        self.kill_all(cx);
        // Cancelled spawns are killed on a background thread; let it run before exit.
        std::thread::sleep(Duration::from_millis(100));
        self.flush_and_release(cx);
        tracing::info!("quit without a graceful stop");
    }

    fn kill_all(&mut self, cx: &mut Context<Self>) {
        for screen in &self.screens {
            screen.kill(cx);
        }
    }

    fn flush_and_release(&mut self, cx: &mut Context<Self>) {
        for screen in &self.screens {
            screen.flush(cx);
        }
        if cx.has_global::<ProcessGuards>() {
            cx.global_mut::<ProcessGuards>().release();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use trlui_core::TrluiPaths;
    use trlui_core::ipc::LockOutcome;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn quit_decision_table() {
        use QuitDecision::*;
        let work = |text: &str| Some(text.to_string());
        assert_eq!(quit_decision(None, false, false), Start);
        assert_eq!(quit_decision(work("q"), false, false), Prompt("q".into()));
        // A second Cmd+Q while the dialog is open shows it, in case the window is hidden.
        assert_eq!(quit_decision(work("q"), true, false), Surface);
        assert_eq!(quit_decision(work("q"), true, true), Ignore);
        assert_eq!(quit_decision(None, false, true), Ignore); // already stopping
    }

    #[test]
    fn drain_clean_never_kills() {
        let mut killed = false;
        let out = smol::block_on(drain_with_deadline(async {}, ms(50), ms(100), || killed = true));
        assert_eq!((out, killed), (DrainOutcome::Clean, false));
    }

    #[test]
    fn drain_kills_then_reaps() {
        let (tx, rx) = smol::channel::bounded::<()>(1);
        let work = async move {
            let _ = rx.recv().await;
        };
        let out = smol::block_on(drain_with_deadline(work, ms(50), ms(2000), move || {
            let _ = tx.try_send(());
        }));
        assert_eq!(out, DrainOutcome::Killed);
    }

    #[test]
    fn drain_is_bounded() {
        let t = Instant::now();
        let out = smol::block_on(drain_with_deadline(std::future::pending(), ms(50), ms(150), || {}));
        assert_eq!(out, DrainOutcome::TimedOut);
        assert!(t.elapsed() < ms(1000));
    }

    fn lock(paths: &TrluiPaths) -> InstanceLock {
        match InstanceLock::try_acquire(paths).unwrap() {
            LockOutcome::Acquired(l) => l,
            LockOutcome::AlreadyRunning => panic!("already locked"),
        }
    }

    #[test]
    fn release_unlocks() {
        let t = tempfile::tempdir().unwrap();
        let paths = TrluiPaths::from_base(t.path().join(".trlui"));
        let mut guards = ProcessGuards::new(lock(&paths), None);
        guards.release();
        guards.release();
        drop(lock(&paths));
    }

    #[cfg(unix)]
    #[test]
    fn release_removes_socket_and_unlocks() {
        let t = tempfile::tempdir().unwrap();
        let paths = TrluiPaths::from_base(t.path().join(".trlui"));
        let held = lock(&paths);
        let (tx, _rx) = smol::channel::unbounded();
        let mut guards = ProcessGuards::new(held, Some(IpcServer::start(&paths, tx).unwrap()));
        guards.release();
        guards.release();
        assert!(!paths.default_socket_path().exists());
        assert!(!paths.socket_pointer_path().exists());
        drop(lock(&paths));
    }
}
