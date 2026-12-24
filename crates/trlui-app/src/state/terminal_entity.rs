//! One embedded terminal: owns the PTY, pumps its signals and tracks status.

use alacritty_terminal::grid::Scroll;
use alacritty_terminal::index::{Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::TermMode;
use gpui::{AppContext as _, ClipboardItem, Context, EventEmitter, SharedString, Task};

use super::app_state::TerminalRowId;
use super::terminal_model::{TermStatus, TermStopBudget, apply_exit};
use super::terminal_pty::{PtyHandle, SpawnSpec, TermHandle, TermSignal};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalEvent {
    StatusChanged,
}

pub struct TerminalEntity {
    id: TerminalRowId,
    title: SharedString,
    index: u32,
    spec: SpawnSpec,
    gen_: u64,
    tx: smol::channel::Sender<(u64, TermSignal)>,
    pty: Option<PtyHandle>,
    status: TermStatus,
    _pump: Task<()>,
}

impl EventEmitter<TerminalEvent> for TerminalEntity {}

impl TerminalEntity {
    pub fn new(
        id: TerminalRowId,
        title: String,
        index: u32,
        spec: SpawnSpec,
        cx: &mut Context<Self>,
    ) -> Self {
        let (tx, rx) = smol::channel::unbounded();
        let pump = cx.spawn(async move |this, cx| {
            while let Ok((g, sig)) = rx.recv().await {
                if this.update(cx, |s, cx| s.on_signal(g, sig, cx)).is_err() {
                    break;
                }
            }
        });
        let mut this = Self {
            id,
            title: title.into(),
            index,
            spec,
            gen_: 1,
            tx,
            pty: None,
            status: TermStatus::Exited(0),
            _pump: pump,
        };
        this.spawn(cx);
        this
    }

    pub fn id(&self) -> TerminalRowId {
        self.id
    }

    pub fn index(&self) -> u32 {
        self.index
    }

    pub fn title(&self) -> SharedString {
        self.title.clone()
    }

    pub fn set_title(&mut self, t: String, cx: &mut Context<Self>) {
        self.title = t.into();
        cx.notify();
    }

    pub fn status(&self) -> &TermStatus {
        &self.status
    }

    pub fn term(&self) -> Option<TermHandle> {
        self.pty.as_ref().map(|p| p.term().clone())
    }

    fn spawn(&mut self, cx: &mut Context<Self>) {
        match PtyHandle::spawn(&self.spec, self.gen_, self.tx.clone()) {
            Ok(h) => {
                self.status = TermStatus::Running { pid: h.pid() };
                self.pty = Some(h);
            }
            Err(e) => {
                tracing::warn!(%e, "terminal shell failed to start");
                self.status = TermStatus::SpawnFailed(e.to_string());
                self.pty = None;
            }
        }
        cx.emit(TerminalEvent::StatusChanged);
        cx.notify();
    }

    fn on_signal(&mut self, g: u64, sig: TermSignal, cx: &mut Context<Self>) {
        if let TermSignal::Exited(code) = sig {
            if let Some(s) = apply_exit(self.gen_, g, &self.status, code) {
                self.status = s;
                cx.emit(TerminalEvent::StatusChanged);
                cx.notify();
            }
            return;
        }
        if g != self.gen_ {
            return;
        }
        match sig {
            TermSignal::Wakeup => {
                if let Some(p) = &self.pty {
                    p.clear_wake();
                }
                cx.notify();
            }
            TermSignal::PtyWrite(s) => {
                if let Some(p) = self.pty.as_ref().filter(|_| self.status.is_running()) {
                    p.write(s.into_bytes());
                }
            }
            TermSignal::ClipboardStore(s) => {
                cx.write_to_clipboard(ClipboardItem::new_string(s));
            }
            TermSignal::ClipboardLoad(f) => {
                let text = cx
                    .read_from_clipboard()
                    .and_then(|c| c.text())
                    .unwrap_or_default();
                if let Some(p) = self.pty.as_ref().filter(|_| self.status.is_running()) {
                    p.write(f(&text).into_bytes());
                }
            }
            TermSignal::Exited(_) => {}
        }
    }

    /// Send user input; jumps the view back to the live screen.
    pub fn write(&mut self, bytes: Vec<u8>) {
        if !self.status.is_running() {
            return;
        }
        if let Some(p) = &self.pty {
            p.term().lock().scroll_display(Scroll::Bottom);
            p.write(bytes);
        }
    }

    /// Resize the grid and PTY; no-op when nothing changed.
    pub fn resize(&mut self, cols: u16, rows: u16, cell_w: u16, cell_h: u16) {
        let s = &mut self.spec;
        if (s.cols, s.rows, s.cell_width, s.cell_height) == (cols, rows, cell_w, cell_h) {
            return;
        }
        (s.cols, s.rows, s.cell_width, s.cell_height) = (cols, rows, cell_w, cell_h);
        if let Some(p) = &mut self.pty {
            p.resize(cols, rows, cell_w, cell_h);
        }
    }

    /// Replace the shell with a fresh one at the current size; keeps the title.
    pub fn restart(&mut self, cx: &mut Context<Self>) {
        self.gen_ += 1;
        if let Some(old) = self.pty.take() {
            cx.background_spawn(old.shutdown(TermStopBudget::single()))
                .detach();
        }
        self.spawn(cx);
    }

    /// Stop the shell (SIGHUP, then SIGKILL after `budget`). Later signals are ignored.
    pub fn shutdown(&mut self, budget: TermStopBudget, cx: &mut Context<Self>) -> Task<()> {
        self.gen_ += 1;
        match self.pty.take() {
            Some(p) if self.status.is_running() => cx.background_spawn(p.shutdown(budget)),
            _ => Task::ready(()),
        }
    }

    pub fn scroll(&mut self, scroll: Scroll, cx: &mut Context<Self>) {
        if let Some(p) = &self.pty {
            p.term().lock().scroll_display(scroll);
            cx.notify();
        }
    }

    pub fn start_selection(
        &mut self,
        ty: SelectionType,
        point: Point,
        side: Side,
        cx: &mut Context<Self>,
    ) {
        if let Some(p) = &self.pty {
            p.term().lock().selection = Some(Selection::new(ty, point, side));
            cx.notify();
        }
    }

    pub fn update_selection(&mut self, point: Point, side: Side, cx: &mut Context<Self>) {
        if let Some(p) = &self.pty {
            if let Some(sel) = &mut p.term().lock().selection {
                sel.update(point, side);
            }
            cx.notify();
        }
    }

    pub fn clear_selection(&mut self, cx: &mut Context<Self>) {
        if let Some(p) = &self.pty {
            p.term().lock().selection = None;
            cx.notify();
        }
    }

    /// Selected text, or `None` when there is no (or an empty) selection.
    pub fn selection_text(&self) -> Option<String> {
        let p = self.pty.as_ref()?;
        p.term().lock().selection_to_string().filter(|s| !s.is_empty())
    }

    pub fn mode(&self) -> TermMode {
        self.pty
            .as_ref()
            .map(|p| *p.term().lock().mode())
            .unwrap_or_else(TermMode::empty)
    }
}
