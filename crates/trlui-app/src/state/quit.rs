//! Window-free pieces of the Quit flow (Spec §11.2).

use std::future::Future;
use std::pin::Pin;
use std::time::{Duration, Instant};

use gpui::Global;
use trlui_core::ipc::{InstanceLock, IpcServer};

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

pub fn quit_decision(working: usize, prompt_open: bool, stopping: bool) -> QuitDecision {
    if stopping {
        return QuitDecision::Ignore;
    }
    if prompt_open {
        return QuitDecision::Surface;
    }
    match working {
        0 => QuitDecision::Start,
        1 => QuitDecision::Prompt("1 Claude session is still working. Quit anyway?".into()),
        n => QuitDecision::Prompt(format!("{n} Claude sessions are still working. Quit anyway?")),
    }
}

pub fn refuse_while_quitting(quitting: bool) -> Result<(), String> {
    if quitting {
        Err("Trlui is quitting".into())
    } else {
        Ok(())
    }
}

/// Stops a [`cancellable`] future. Dropping it cancels without waiting.
pub struct Cancel {
    stop: smol::channel::Sender<()>,
    done: smol::channel::Receiver<()>,
}

impl Cancel {
    /// Cancel now; the returned future resolves once the work has been dropped.
    pub fn cancel(self) -> impl Future<Output = ()> + Send + 'static {
        let Self { stop, done } = self;
        drop(stop);
        async move {
            let _ = done.recv().await;
        }
    }
}

/// `work`, abandoned (and dropped) with `None` once the [`Cancel`] is used.
pub fn cancellable<T>(work: impl Future<Output = T>) -> (Cancel, impl Future<Output = Option<T>>) {
    let (stop, stopped) = smol::channel::bounded::<()>(1);
    let (finished, done) = smol::channel::bounded::<()>(1);
    let run = async move {
        let out = smol::future::or(
            async {
                let _ = stopped.recv().await;
                None
            },
            async { Some(work.await) },
        )
        .await;
        // Closed only after the statement above has dropped `work`.
        drop(finished);
        out
    };
    (Cancel { stop, done }, run)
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
        assert_eq!(quit_decision(0, false, false), Start);
        assert_eq!(
            quit_decision(1, false, false),
            Prompt("1 Claude session is still working. Quit anyway?".into())
        );
        assert_eq!(
            quit_decision(3, false, false),
            Prompt("3 Claude sessions are still working. Quit anyway?".into())
        );
        // A second Cmd+Q while the dialog is open shows it, in case the window is hidden.
        assert_eq!(quit_decision(3, true, false), Surface);
        assert_eq!(quit_decision(3, true, true), Ignore);
        assert_eq!(quit_decision(0, false, true), Ignore); // already stopping
    }

    #[test]
    fn cancel_resolves_only_after_the_work_is_dropped() {
        struct Slow(std::sync::Arc<std::sync::atomic::AtomicBool>);
        impl Drop for Slow {
            fn drop(&mut self) {
                // Stands in for the kill that dropping a spawn performs.
                std::thread::sleep(ms(100));
                self.0.store(true, std::sync::atomic::Ordering::SeqCst);
            }
        }
        let killed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let guard = Slow(killed.clone());
        let (cancel, work) = cancellable(async move {
            let _guard = guard;
            std::future::pending::<()>().await
        });
        let task = smol::spawn(work);
        smol::block_on(cancel.cancel());
        assert!(killed.load(std::sync::atomic::Ordering::SeqCst));
        assert_eq!(smol::block_on(task), None);
    }

    #[test]
    fn nothing_new_opens_while_quitting() {
        assert_eq!(refuse_while_quitting(false), Ok(()));
        assert_eq!(refuse_while_quitting(true), Err("Trlui is quitting".to_string()));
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
