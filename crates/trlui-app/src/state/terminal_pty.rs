//! GPUI-free PTY bridge: spawns a shell on a PTY, runs the alacritty event
//! loop on its own thread and reports `TermSignal`s over a channel.

use std::collections::HashMap;
use std::fmt;
use std::future::Future;
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use alacritty_terminal::event::{Event, EventListener, Notify, OnResize, WindowSize};
use alacritty_terminal::event_loop::{EventLoop, Msg, Notifier, State};
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::test::TermSize;
use alacritty_terminal::term::{Config, Term};
use alacritty_terminal::tty::{self, Options, Shell};
use alacritty_terminal::vte::ansi::Rgb;

use super::terminal_model::{TERM_SCROLLBACK, TermStopBudget, exit_code};
use crate::ui::terminal::palette;

/// Extra time after SIGKILL for the loop thread to finish.
const KILL_GRACE: Duration = Duration::from_millis(500);

static STOPS: AtomicUsize = AtomicUsize::new(0);

/// Shell stops still running, including ones nobody is awaiting.
pub fn stops_in_flight() -> usize {
    STOPS.load(Ordering::SeqCst)
}

/// Counts one stop for as long as it lives.
struct StopGuard;

impl StopGuard {
    fn new() -> Self {
        STOPS.fetch_add(1, Ordering::SeqCst);
        Self
    }
}

impl Drop for StopGuard {
    fn drop(&mut self) {
        STOPS.fetch_sub(1, Ordering::SeqCst);
    }
}

pub enum TermSignal {
    Wakeup,
    PtyWrite(String),
    Exited(i32),
    ClipboardStore(String),
    ClipboardLoad(Arc<dyn Fn(&str) -> String + Send + Sync>),
}

impl fmt::Debug for TermSignal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TermSignal::Wakeup => write!(f, "Wakeup"),
            TermSignal::PtyWrite(s) => write!(f, "PtyWrite({} bytes)", s.len()),
            TermSignal::Exited(c) => write!(f, "Exited({c})"),
            TermSignal::ClipboardStore(s) => write!(f, "ClipboardStore({} bytes)", s.len()),
            TermSignal::ClipboardLoad(_) => write!(f, "ClipboardLoad"),
        }
    }
}

#[derive(Debug, Clone)]
pub struct SpawnSpec {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub env: HashMap<String, String>,
    pub cols: u16,
    pub rows: u16,
    pub cell_width: u16,
    pub cell_height: u16,
}

/// Forwards alacritty events to the GPUI side, tagged with a spawn generation.
#[derive(Clone)]
pub struct EventProxy {
    gen_: u64,
    tx: smol::channel::Sender<(u64, TermSignal)>,
    wake: Arc<AtomicBool>,
    size: Arc<Mutex<WindowSize>>,
}

impl EventProxy {
    #[cfg(test)]
    fn new(gen_: u64, tx: smol::channel::Sender<(u64, TermSignal)>) -> Self {
        Self {
            gen_,
            tx,
            wake: Arc::new(AtomicBool::new(false)),
            size: Arc::new(Mutex::new(WindowSize {
                num_lines: 24,
                num_cols: 80,
                cell_width: 8,
                cell_height: 16,
            })),
        }
    }

    #[cfg(test)]
    fn clear_wake_for_test(&self) {
        self.wake.store(false, Ordering::SeqCst);
    }

    fn send(&self, s: TermSignal) {
        let _ = self.tx.try_send((self.gen_, s));
    }
}

impl EventListener for EventProxy {
    fn send_event(&self, event: Event) {
        match event {
            Event::Wakeup => {
                if !self.wake.swap(true, Ordering::SeqCst) {
                    self.send(TermSignal::Wakeup);
                }
            }
            Event::PtyWrite(s) => self.send(TermSignal::PtyWrite(s)),
            Event::ChildExit(st) => self.send(TermSignal::Exited(exit_code(&st))),
            // Sent when the loop ends; covers exits that carry no status.
            Event::Exit => self.send(TermSignal::Exited(-1)),
            Event::ClipboardStore(_, s) => self.send(TermSignal::ClipboardStore(s)),
            Event::ClipboardLoad(_, f) => self.send(TermSignal::ClipboardLoad(f)),
            // Unanswered, programs assume a dark background and paint for it.
            Event::ColorRequest(index, f) => {
                if let Some(rgb) = palette::query_rgb(index) {
                    let [_, r, g, b] = rgb.to_be_bytes();
                    self.send(TermSignal::PtyWrite(f(Rgb { r, g, b })));
                }
            }
            Event::TextAreaSizeRequest(f) => {
                let size = *self.size.lock().unwrap_or_else(|e| e.into_inner());
                self.send(TermSignal::PtyWrite(f(size)));
            }
            Event::Title(_)
            | Event::ResetTitle
            | Event::MouseCursorDirty
            | Event::Bell
            | Event::CursorBlinkingChange => {}
        }
    }
}

pub type TermHandle = Arc<FairMutex<Term<EventProxy>>>;
type LoopJoin = JoinHandle<(EventLoop<tty::Pty, EventProxy>, State)>;

pub struct PtyHandle {
    term: TermHandle,
    notifier: Notifier,
    pid: Option<u32>,
    join: Arc<Mutex<Option<LoopJoin>>>,
    wake: Arc<AtomicBool>,
    size: Arc<Mutex<WindowSize>>,
}

impl PtyHandle {
    pub fn spawn(
        spec: &SpawnSpec,
        gen_: u64,
        tx: smol::channel::Sender<(u64, TermSignal)>,
    ) -> io::Result<Self> {
        if !spec.cwd.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("working directory not found: {}", spec.cwd.display()),
            ));
        }
        let window = WindowSize {
            num_lines: spec.rows,
            num_cols: spec.cols,
            cell_width: spec.cell_width,
            cell_height: spec.cell_height,
        };
        let wake = Arc::new(AtomicBool::new(false));
        let size = Arc::new(Mutex::new(window));
        let exit_tx = tx.clone();
        let proxy = EventProxy {
            gen_,
            tx,
            wake: wake.clone(),
            size: size.clone(),
        };
        // Windows has extra fields, so the struct update syntax stays.
        #[allow(clippy::needless_update)]
        let options = Options {
            shell: Some(Shell::new(
                spec.program.to_string_lossy().into_owned(),
                spec.args.clone(),
            )),
            working_directory: Some(spec.cwd.clone()),
            env: spec.env.clone(),
            drain_on_exit: false,
            ..Options::default()
        };

        let pty = tty::new(&options, window, 0)?;
        #[cfg(unix)]
        let pid = Some(pty.child().id());
        #[cfg(windows)]
        let pid = pty.child_watcher().pid().map(|p| p.get());

        let config = Config {
            scrolling_history: TERM_SCROLLBACK,
            ..Config::default()
        };
        let term = Arc::new(FairMutex::new(Term::new(
            config,
            &TermSize::new(spec.cols as usize, spec.rows as usize),
            proxy.clone(),
        )));
        let event_loop = EventLoop::new(term.clone(), proxy, pty, false, false)?;
        let notifier = Notifier(event_loop.channel());
        let join = Arc::new(Mutex::new(Some(event_loop.spawn())));
        // The loop can end without a child-exit event (I/O error); report it as an exit.
        watch_finished(join.clone(), WATCH_INTERVAL, move || {
            let _ = exit_tx.try_send((gen_, TermSignal::Exited(-1)));
        });
        Ok(Self {
            term,
            notifier,
            pid,
            join,
            wake,
            size,
        })
    }

    pub fn term(&self) -> &TermHandle {
        &self.term
    }

    pub fn pid(&self) -> Option<u32> {
        self.pid
    }

    pub fn write(&self, bytes: Vec<u8>) {
        self.notifier.notify(bytes);
    }

    pub fn resize(&mut self, cols: u16, rows: u16, cell_w: u16, cell_h: u16) {
        let window = WindowSize {
            num_lines: rows,
            num_cols: cols,
            cell_width: cell_w,
            cell_height: cell_h,
        };
        *self.size.lock().unwrap_or_else(|e| e.into_inner()) = window;
        self.term
            .lock()
            .resize(TermSize::new(cols as usize, rows as usize));
        self.notifier.on_resize(window);
    }

    /// The consumer calls this after handling a `Wakeup` so the next one is delivered.
    pub fn clear_wake(&self) {
        self.wake.store(false, Ordering::SeqCst);
    }

    /// Ask the loop to stop, then SIGKILL the shell if it outlives `budget`.
    pub fn shutdown(self, budget: TermStopBudget) -> impl Future<Output = ()> + Send + 'static {
        let _ = self.notifier.0.send(Msg::Shutdown);
        let stop = take_join(&self.join).map(|join| (join, StopGuard::new()));
        let pid = self.pid;
        async move {
            if let Some((join, guard)) = stop {
                smol::unblock(move || {
                    let _guard = guard;
                    stop_blocking(join, pid, budget.0);
                })
                .await;
            }
        }
    }
}

impl Drop for PtyHandle {
    /// A handle dropped without `shutdown` still ends its shell, off the caller's thread.
    fn drop(&mut self) {
        if let Some(join) = take_join(&self.join) {
            let _ = self.notifier.0.send(Msg::Shutdown);
            let pid = self.pid;
            let guard = StopGuard::new();
            std::thread::spawn(move || {
                let _guard = guard;
                stop_blocking(join, pid, TermStopBudget::single().0);
            });
        }
    }
}

fn take_join(slot: &Mutex<Option<LoopJoin>>) -> Option<LoopJoin> {
    slot.lock().unwrap_or_else(|e| e.into_inner()).take()
}

const WATCH_INTERVAL: Duration = Duration::from_millis(250);

/// Calls `on_finish` once the thread in `slot` has ended. Stops quietly when
/// the handle is taken (shutdown or drop).
fn watch_finished<T: Send + 'static>(
    slot: Arc<Mutex<Option<JoinHandle<T>>>>,
    interval: Duration,
    on_finish: impl FnOnce() + Send + 'static,
) {
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(interval);
            let finished = match slot.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
                None => return,
                Some(j) => j.is_finished(),
            };
            if finished {
                on_finish();
                return;
            }
        }
    });
}

/// Joins the loop thread and drops its PTY (SIGHUP + wait on Unix), which can
/// block on a shell that ignores SIGHUP; SIGKILL after `budget`.
fn stop_blocking(join: LoopJoin, pid: Option<u32>, budget: Duration) {
    let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
    std::thread::spawn(move || {
        // Dropping the joined loop drops the PTY on this thread.
        let _ = join.join();
        let _ = done_tx.send(());
    });
    if done_rx.recv_timeout(budget).is_ok() {
        return;
    }
    kill(pid);
    if done_rx.recv_timeout(KILL_GRACE).is_err() {
        tracing::warn!(?pid, "terminal shell still alive after SIGKILL");
    }
}

#[cfg(unix)]
fn kill(pid: Option<u32>) {
    use nix::sys::signal::{Signal, kill};
    use nix::unistd::Pid;
    if let Some(pid) = pid {
        // ESRCH just means it already exited.
        let _ = kill(Pid::from_raw(pid as i32), Signal::SIGKILL);
    }
}

#[cfg(not(unix))]
fn kill(pid: Option<u32>) {
    tracing::warn!(?pid, "terminal shell outlived its stop budget; ConPTY teardown pending");
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn base_env() -> HashMap<String, String> {
        std::env::vars().collect()
    }

    fn exit_spec(code: i32) -> SpawnSpec {
        #[cfg(unix)]
        let (program, args) = ("/bin/sh", vec!["-c".to_string(), format!("exit {code}")]);
        #[cfg(windows)]
        let (program, args) = ("cmd.exe", vec!["/C".to_string(), format!("exit {code}")]);
        SpawnSpec {
            program: program.into(),
            args,
            cwd: std::env::temp_dir(),
            env: base_env(),
            cols: 80,
            rows: 24,
            cell_width: 8,
            cell_height: 16,
        }
    }

    #[cfg(unix)]
    fn sh_spec(script: &str) -> SpawnSpec {
        SpawnSpec {
            args: vec!["-c".to_string(), script.to_string()],
            ..exit_spec(0)
        }
    }

    fn recv_exit(
        rx: &smol::channel::Receiver<(u64, TermSignal)>,
        timeout: Duration,
    ) -> Option<(u64, i32)> {
        let end = Instant::now() + timeout;
        while Instant::now() < end {
            match rx.try_recv() {
                Ok((g, TermSignal::Exited(c))) => return Some((g, c)),
                Ok(_) => {}
                Err(_) => std::thread::sleep(Duration::from_millis(20)),
            }
        }
        None
    }

    #[test]
    fn watcher_reports_a_finished_thread_once() {
        let slot = Arc::new(Mutex::new(Some(std::thread::spawn(|| {
            std::thread::sleep(Duration::from_millis(50));
        }))));
        let (tx, rx) = std::sync::mpsc::channel();
        watch_finished(slot, Duration::from_millis(10), move || {
            tx.send(()).unwrap();
        });
        assert!(rx.recv_timeout(Duration::from_secs(2)).is_ok());
    }

    #[test]
    fn watcher_stays_quiet_when_handle_is_taken() {
        let slot = Arc::new(Mutex::new(Some(std::thread::spawn(|| {
            std::thread::sleep(Duration::from_millis(50));
        }))));
        let (tx, rx) = std::sync::mpsc::channel();
        let taken = take_join_generic(&slot);
        watch_finished(slot, Duration::from_millis(10), move || {
            tx.send(()).unwrap();
        });
        assert!(rx.recv_timeout(Duration::from_millis(300)).is_err());
        drop(taken);
    }

    fn take_join_generic<T>(slot: &Mutex<Option<JoinHandle<T>>>) -> Option<JoinHandle<T>> {
        slot.lock().unwrap().take()
    }

    #[test]
    fn wake_flag_coalesces() {
        let (tx, rx) = smol::channel::unbounded();
        let p = EventProxy::new(1, tx);
        p.send_event(Event::Wakeup);
        p.send_event(Event::Wakeup);
        p.send_event(Event::Wakeup);
        assert_eq!(rx.len(), 1);
        p.clear_wake_for_test();
        p.send_event(Event::Wakeup);
        assert_eq!(rx.len(), 2);
    }

    /// A program that asks for a colour is told what Trlui paints.
    #[test]
    fn colour_queries_are_answered() {
        let (tx, rx) = smol::channel::unbounded();
        let p = EventProxy::new(1, tx);
        for index in [256, 257, 258, 1] {
            let echo = Arc::new(|c: Rgb| format!("{:02x}{:02x}{:02x}", c.r, c.g, c.b));
            p.send_event(Event::ColorRequest(index, echo));
        }
        let replies: Vec<String> = std::iter::from_fn(|| rx.try_recv().ok())
            .map(|(_, signal)| match signal {
                TermSignal::PtyWrite(s) => s,
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(replies, ["18181b", "ffffff", "18181b", "c62828"]);
    }

    /// The question gets through the PTY, not only the parser. Windows'
    /// ConPTY drops it, so there `COLORFGBG` says the background instead.
    #[cfg(unix)]
    #[test]
    fn a_background_query_from_the_shell_is_answered() {
        let spec = sh_spec("printf '\\033]11;?\\007'; sleep 3");
        let (tx, rx) = smol::channel::unbounded();
        let h = PtyHandle::spawn(&spec, 1, tx).unwrap();
        let end = Instant::now() + Duration::from_secs(15);
        loop {
            match rx.try_recv() {
                Ok((_, TermSignal::PtyWrite(s))) => {
                    assert!(s.starts_with("\x1b]11;rgb:ffff/ffff/ffff"), "{s:?}");
                    break;
                }
                Ok((_, TermSignal::Wakeup)) => h.clear_wake(),
                Ok((_, TermSignal::Exited(c))) => panic!("shell ended ({c}) without the query"),
                Ok(_) => {}
                Err(_) => std::thread::sleep(Duration::from_millis(10)),
            }
            assert!(Instant::now() < end, "no colour query arrived");
        }
    }

    #[test]
    fn titles_are_ignored() {
        let (tx, rx) = smol::channel::unbounded();
        EventProxy::new(1, tx).send_event(Event::Title("x".into()));
        assert!(rx.is_empty());
    }

    #[test]
    fn child_exit_reports_code() {
        let (tx, rx) = smol::channel::unbounded();
        let _h = PtyHandle::spawn(&exit_spec(42), 3, tx).unwrap();
        assert_eq!(recv_exit(&rx, Duration::from_secs(10)).map(|e| e.1), Some(42));
    }

    #[test]
    fn signals_carry_generation() {
        let (tx, rx) = smol::channel::unbounded();
        let _h = PtyHandle::spawn(&exit_spec(0), 9, tx).unwrap();
        assert_eq!(recv_exit(&rx, Duration::from_secs(10)).map(|e| e.0), Some(9));
    }

    #[test]
    fn spawn_fails_for_missing_cwd() {
        let (tx, _rx) = smol::channel::unbounded();
        let mut spec = exit_spec(0);
        spec.cwd = "/definitely/not/here".into();
        assert!(PtyHandle::spawn(&spec, 1, tx).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn shutdown_kills_hup_ignoring_shell() {
        let (tx, _rx) = smol::channel::unbounded();
        let h = PtyHandle::spawn(&sh_spec("trap '' HUP; sleep 30"), 1, tx).unwrap();
        std::thread::sleep(Duration::from_millis(300));
        let t = Instant::now();
        smol::block_on(h.shutdown(TermStopBudget(Duration::from_millis(500))));
        assert!(t.elapsed() < Duration::from_secs(2));
    }

    #[cfg(unix)]
    #[test]
    fn input_reaches_shell() {
        let (tx, rx) = smol::channel::unbounded();
        let h = PtyHandle::spawn(&sh_spec("read x; exit $x"), 1, tx).unwrap();
        h.write(b"7\r".to_vec());
        assert_eq!(recv_exit(&rx, Duration::from_secs(10)).map(|e| e.1), Some(7));
    }

    #[test]
    fn shutdown_of_running_shell_completes() {
        #[cfg(unix)]
        let spec = sh_spec("sleep 30");
        #[cfg(windows)]
        let spec = SpawnSpec {
            args: vec!["/K".to_string()],
            ..exit_spec(0)
        };
        let (tx, _rx) = smol::channel::unbounded();
        let h = PtyHandle::spawn(&spec, 1, tx).unwrap();
        std::thread::sleep(Duration::from_millis(500));
        let t = Instant::now();
        smol::block_on(h.shutdown(TermStopBudget(Duration::from_secs(2))));
        assert!(t.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn stops_in_flight_covers_background_stops() {
        #[cfg(unix)]
        let spec = sh_spec("trap '' HUP; while :; do sleep 1; done");
        #[cfg(windows)]
        let spec = SpawnSpec {
            args: vec!["/K".to_string()],
            ..exit_spec(0)
        };
        let (tx, _rx) = smol::channel::unbounded();
        let h = PtyHandle::spawn(&spec, 1, tx).unwrap();
        std::thread::sleep(Duration::from_millis(300));
        drop(h);
        // Counted on the calling thread, so there is no window where a stop is invisible.
        assert!(stops_in_flight() >= 1);
        let end = Instant::now() + Duration::from_secs(10);
        while stops_in_flight() != 0 {
            assert!(Instant::now() < end, "stop never finished");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    #[test]
    fn shell_output_reaches_the_grid() {
        #[cfg(unix)]
        let spec = sh_spec("echo trlui-hello");
        #[cfg(windows)]
        let spec = SpawnSpec {
            args: vec!["/C".to_string(), "echo trlui-hello".to_string()],
            ..exit_spec(0)
        };
        let (tx, rx) = smol::channel::unbounded();
        let h = PtyHandle::spawn(&spec, 1, tx).unwrap();
        assert!(recv_exit(&rx, Duration::from_secs(10)).is_some());
        let end = Instant::now() + Duration::from_secs(5);
        loop {
            let snap = crate::ui::terminal::layout::snapshot(&h.term().lock());
            let text: String = snap.rows.iter().flatten().map(|c| c.ch).collect();
            if text.contains("trlui-hello") {
                break;
            }
            assert!(Instant::now() < end, "output never reached the grid");
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}
