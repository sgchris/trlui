# Task 07: Embedded Terminal Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Embedded terminals per worktree: `alacritty_terminal` 0.26.0 PTY + event loop, a GPUI canvas grid renderer with a light ANSI palette, full keyboard, clipboard, mouse and resize input, and the terminal lifecycle (naming, rename, exit banner + Restart, close confirmation, 28 px status bar).

**Architecture:** Three layers in `trlui-app`. (1) A GPUI-free `PtyHandle` owns the PTY, the `EventLoop` thread and the `FairMutex<Term>`, and reports `TermSignal`s over a `smol::channel`, so it is unit-testable without a window. (2) `TerminalEntity` (GPUI entity) pumps those signals, owns status/title/restart/shutdown and the clipboard bridge; `AppState` keeps an in-memory registry of them. (3) `TerminalView` renders a snapshot of the grid on a GPUI `canvas` and translates input through pure functions in `input.rs`. All decision-heavy logic (naming, env, colors, row layout, key/mouse/paste encoding, grid sizing, status transitions) lives in pure functions with unit tests.

**Tech Stack:** Rust 1.100 / edition 2024, `gpui` 0.3.0, `gpui-component` 1.1.0, `alacritty_terminal` 0.26.0, `smol` 2.0, `nix` 0.32 (unix only).

**Spec:** [`.foundation/trlui_technical_specification.md`](../.foundation/trlui_technical_specification.md) §6.3, §7.1, §7.3, §7.5, §9, §11.1 — and the task file [`07-embedded-terminal.md`](./07-embedded-terminal.md).

## Global Constraints

- `alacritty_terminal`, `gpui`, `nix` (for `SIGKILL`) are used only in `trlui-app`; nothing is added to `trlui-core`/`trlui-cli`. No `tokio`.
- Pins stay as in root `Cargo.toml`: `alacritty_terminal = "0.26.0"`, `gpui = "=0.3.0"`, `nix = "0.32"`. Add to `crates/trlui-app/Cargo.toml`: `[target.'cfg(unix)'.dependencies] nix.workspace = true` (same shape as `trlui-core`).
- Shell: `trlui_core::env::resolve_shell(&env)` with args `["-l"]` on Unix; `%COMSPEC%` (default `cmd.exe`) with no args on Windows. CWD = worktree path.
- Env: resolved login env (`ToolchainStatus.env`) if ready, else `fallback_env(process_env, home)`; then set `TERM=xterm-256color`, `COLORTERM=truecolor`, `TERM_PROGRAM=Trlui`.
- `term::Config { scrolling_history: 10_000, ..Default::default() }`.
- Title is `<shell_name> (N)`, N = smallest positive integer not used by a **non-closed** terminal (running *or* exited) in that worktree. Titles are never changed by OSC title sequences.
- Exit banner text exactly: `[Process exited with code X]`. Button label: `Restart`.
- Close: running → confirm, then drop PTY (SIGHUP), wait **2 s** (single) / **1.5 s** (quit), then `SIGKILL`. Exited → close immediately.
- Font: monospace stack via `theme::pick_mono_font`, `theme::MONO_FONT_SIZE` (12 px). Background `#FFFFFF`, default fg `#18181B`, selection `#EEF2FF` (`tokens::SELECTION_BG`).
- Grid size: `cols = floor(w / cell_w).max(2)`, `rows = floor(h / line_h).max(1)`.
- Status bar: 28 px, `📁 <tilde path>` (click copies, Cmd/platform-click reveals), `⎇ <branch>`, `PID <n>` or `exited <code>`.
- Terminals are **never** written to `Config` / `config.json`, never restored.
- Global shortcuts (`Cmd+N/T/B/W/Q`, `Cmd+.`) must propagate out of the terminal (wired in Task 08).
- Commit on the current branch after each task (`.claude/rules/commit-after-done.md`), Conventional Commit, ending with `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`.

## Files (decomposition)

| File | Responsibility |
| :--- | :--- |
| `crates/trlui-app/src/state/terminal_model.rs` *(new, pure)* | Naming, shell command, env, exit-code mapping, `TermStatus`, signal→status transition, grid sizing, stop budgets. |
| `crates/trlui-app/src/state/terminal_pty.rs` *(new, GPUI-free)* | `PtyHandle`: spawn PTY + `EventLoop`, `EventProxy`, wake coalescing, write/resize/shutdown(SIGKILL escalation). |
| `crates/trlui-app/src/state/terminal_entity.rs` | `TerminalEntity`: signal pump, status/title, clipboard bridge, restart, shutdown, selection & scroll helpers. |
| `crates/trlui-app/src/state/app_state.rs` | Terminal registry, `ActiveView::Terminal`, create/select/rename/close, scope stop hooks. |
| `crates/trlui-app/src/ui/terminal/palette.rs` *(new, pure)* | Light ANSI 16, xterm-256, truecolor, cell attribute → colors. |
| `crates/trlui-app/src/ui/terminal/layout.rs` *(new, pure)* | Grid snapshot → per-row bg rects + text runs; pixel→grid point. |
| `crates/trlui-app/src/ui/terminal/canvas.rs` | Cell metrics, the GPUI `canvas` paint pass, cursor. |
| `crates/trlui-app/src/ui/terminal/input.rs` *(pure)* | Key → bytes/actions, paste encoding, mouse reports, wheel→lines. |
| `crates/trlui-app/src/ui/terminal/mod.rs` | `TerminalView`: focus, event handlers, resize, exited overlay, status bar. |
| `crates/trlui-app/src/ui/workspace.rs`, `ui/sidebar/item_row.rs`, `ui/sidebar/mod.rs`, `ui/mod.rs`, `state/mod.rs` | Wiring only. |

**Task-file mismatch note:** the task lists one file per concern; this plan adds `terminal_model.rs`, `terminal_pty.rs`, `palette.rs`, `layout.rs` to keep logic testable. All are inside Task 07's owned trees (`state/terminal_*`, `ui/terminal/*`), mirroring the existing `session_model.rs` split, so Task 06 parallel safety is unchanged.

**alacritty API facts the plan relies on (0.26.0, verified in registry source):**
- `tty::new(&tty::Options, WindowSize, window_id: u64) -> io::Result<Pty>`; `Options { shell: Option<Shell>, working_directory, drain_on_exit, env: HashMap<String,String>, escape_args }`; `Shell::new(program, args)`.
- `EventLoop::new(Arc<FairMutex<Term<U>>>, proxy: U, pty, drain_on_exit: bool, ref_test: bool) -> io::Result<_>`; `.channel() -> EventLoopSender`; `.spawn() -> JoinHandle<_>`; `Notifier(pub EventLoopSender)` implements `Notify` and `OnResize`; `Msg::{Input, Resize, Shutdown}`.
- `Event::{Wakeup, Title, ResetTitle, ClipboardStore(ClipboardType,String), ClipboardLoad(ClipboardType, Arc<dyn Fn(&str)->String>), PtyWrite(String), ChildExit(ExitStatus), ...}`.
- **`impl Drop for Pty` sends `SIGHUP` then calls blocking `child.wait()`** — the PTY must therefore only ever be dropped on the event-loop thread (via `Msg::Shutdown`), never on the GPUI main thread, and SIGKILL escalation needs the child pid captured before the PTY moves into the loop (`pty.child().id()` on unix).
- `Term::renderable_content()` → `RenderableContent { display_iter, selection: Option<SelectionRange>, cursor, display_offset, colors, mode }`; `term.resize(TermSize::new(cols, rows))` (`term::test::TermSize`); `selection_to_string()`; `scroll_display(Scroll)`; `selection::{Selection, SelectionType::{Simple, Semantic, Lines}}`.

## Review Focus

1. **Shell that ignores SIGHUP** (`trap '' HUP`, a child keeping the PTY open) — Close must still finish within ~2 s by SIGKILL and never freeze the UI. Test: `shutdown_kills_hup_ignoring_shell` in Task 2.
2. **Spawn failure** (worktree deleted on disk, bad `$SHELL`/`%COMSPEC%`) — the terminal shows `[Failed to start shell: <error>]` with Restart instead of panicking or vanishing. Tests: `spawn_fails_for_missing_cwd` (Task 2), `spawn_failure_status_text` (Task 1).
3. **Stale signals after Restart/Close** — a `ChildExit` from the previous PTY must not mark the freshly restarted shell as exited. Test: `stale_generation_signal_is_ignored` (Task 1).
4. **Degenerate pane sizes** (main panel squeezed, window minimised to 0×0, sub-cell widths) — clamp to ≥2×1, no panic, no resize storm. Tests: `grid_size_clamps_zero_bounds`, `grid_size_floors` (Task 1).
5. **Hostile or messy paste** (CRLF text from Windows, pasted text containing `\x1b[201~`) — newlines become `\r`, and the bracket terminator is stripped so paste can't break out of bracketed mode. Test: `bracketed_paste_strips_terminator_and_normalizes_newlines` (Task 6).

---

### Task 1: Pure terminal model (`state/terminal_model.rs`)

**Files:**
- Create: `crates/trlui-app/src/state/terminal_model.rs` (tests in the same file, `#[cfg(test)] mod tests`)
- Modify: `crates/trlui-app/src/state/mod.rs` (`pub mod terminal_model;`)
- Modify: `crates/trlui-app/Cargo.toml` (unix `nix` dependency, see Global Constraints)

**Interfaces — Produces:**
```rust
pub const TERM_SCROLLBACK: usize = 10_000;
pub fn shell_name(program: &Path) -> String;                // file_stem, lowercased: "/bin/zsh"→"zsh", r"C:\Windows\System32\cmd.exe"→"cmd"
pub fn shell_command(env: &EnvMap) -> (PathBuf, Vec<String>); // unix: (resolve_shell(env), ["-l"]); windows: (COMSPEC or "cmd.exe", [])
pub fn terminal_env(base: &EnvMap) -> HashMap<String, String>; // base + the 3 vars (overriding)
pub fn next_terminal_index(used: impl IntoIterator<Item = u32>) -> u32;
pub fn terminal_title(shell_name: &str, index: u32) -> String; // "zsh (1)"
pub fn exit_code(status: &std::process::ExitStatus) -> i32;   // code(), else unix 128+signal, else -1
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TermStatus { Running { pid: Option<u32> }, Exited(i32), SpawnFailed(String) }
impl TermStatus {
    pub fn is_running(&self) -> bool;
    pub fn banner(&self) -> Option<String>;     // Exited→"[Process exited with code X]", SpawnFailed(e)→"[Failed to start shell: e]"
    pub fn status_label(&self) -> String;       // "PID 123" | "PID —" | "exited 42" | "failed"
}
pub fn apply_exit(current_gen: u64, signal_gen: u64, status: &TermStatus, code: i32) -> Option<TermStatus>;
pub fn grid_size(width: f32, height: f32, cell_width: f32, line_height: f32) -> (u16, u16); // (cols, rows)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TermStopBudget(pub Duration);
impl TermStopBudget { pub fn single() -> Self /*2 s*/; pub fn quit() -> Self /*1500 ms*/; }
```

- [ ] **Step 1: Write the failing tests**

```rust
#[test] fn shell_name_basename() {
    assert_eq!(shell_name(Path::new("/bin/zsh")), "zsh");
    assert_eq!(shell_name(Path::new("/opt/homebrew/bin/fish")), "fish");
    assert_eq!(shell_name(Path::new(r"C:\Windows\System32\cmd.exe")), "cmd");
}
#[test] fn next_index_fills_smallest_gap() {
    assert_eq!(next_terminal_index([]), 1);
    assert_eq!(next_terminal_index([1, 2]), 3);
    assert_eq!(next_terminal_index([2, 3]), 1);
    assert_eq!(next_terminal_index([1, 3]), 2);
}
#[test] fn title_format() { assert_eq!(terminal_title("zsh", 2), "zsh (2)"); }
#[test] fn env_adds_and_overrides_terminal_vars() {
    let mut base = EnvMap::new();
    base.insert("TERM".into(), "dumb".into());
    base.insert("PATH".into(), "/x".into());
    let e = terminal_env(&base);
    assert_eq!(e["TERM"], "xterm-256color");
    assert_eq!(e["COLORTERM"], "truecolor");
    assert_eq!(e["TERM_PROGRAM"], "Trlui");
    assert_eq!(e["PATH"], "/x");
}
#[cfg(unix)] #[test] fn shell_command_uses_login_flag() {
    let mut env = EnvMap::new(); env.insert("SHELL".into(), "/bin/bash".into());
    assert_eq!(shell_command(&env), (PathBuf::from("/bin/bash"), vec!["-l".to_string()]));
}
#[cfg(windows)] #[test] fn shell_command_uses_comspec() {
    let mut env = EnvMap::new(); env.insert("COMSPEC".into(), r"C:\Windows\System32\cmd.exe".into());
    assert_eq!(shell_command(&env).1, Vec::<String>::new());
    assert_eq!(shell_command(&EnvMap::new()).0, PathBuf::from("cmd.exe"));
}
#[test] fn banners_match_spec() {
    assert_eq!(TermStatus::Exited(42).banner().as_deref(), Some("[Process exited with code 42]"));
    assert_eq!(TermStatus::Running { pid: Some(7) }.banner(), None);
    assert_eq!(TermStatus::Running { pid: Some(7) }.status_label(), "PID 7");
    assert_eq!(TermStatus::Exited(0).status_label(), "exited 0");
}
#[test] fn spawn_failure_status_text() {
    let s = TermStatus::SpawnFailed("No such file or directory".into());
    assert_eq!(s.banner().as_deref(), Some("[Failed to start shell: No such file or directory]"));
    assert!(!s.is_running());
}
#[test] fn stale_generation_signal_is_ignored() {
    let running = TermStatus::Running { pid: Some(1) };
    assert_eq!(apply_exit(2, 1, &running, 0), None);
    assert_eq!(apply_exit(2, 2, &running, 42), Some(TermStatus::Exited(42)));
    assert_eq!(apply_exit(2, 2, &TermStatus::Exited(1), 5), None); // first exit wins
}
#[test] fn grid_size_floors() { assert_eq!(grid_size(805.0, 170.0, 8.0, 17.0), (100, 10)); }
#[test] fn grid_size_clamps_zero_bounds() {
    assert_eq!(grid_size(0.0, 0.0, 8.0, 17.0), (2, 1));
    assert_eq!(grid_size(5.0, 3.0, 8.0, 17.0), (2, 1));
    assert_eq!(grid_size(f32::NAN, -10.0, 8.0, 17.0), (2, 1));
}
#[cfg(unix)] #[test] fn exit_code_maps_signal() {
    use std::os::unix::process::ExitStatusExt;
    assert_eq!(exit_code(&std::process::ExitStatus::from_raw(42 << 8)), 42);
    assert_eq!(exit_code(&std::process::ExitStatus::from_raw(9)), 137);
}
```

- [ ] **Step 2: Run and confirm failure** — `cargo test -p trlui-app terminal_model` → FAIL (module/functions missing).
- [ ] **Step 3: Implement** the signatures above. `grid_size`: treat non-finite / negative input as 0, then floor-divide, clamp to `[2, u16::MAX]` / `[1, u16::MAX]`. `next_terminal_index`: collect into a `HashSet`, return first `n ≥ 1` not present.
- [ ] **Step 4: Run** `cargo test -p trlui-app terminal_model` → PASS; `cargo check -p trlui-app` clean.
- [ ] **Step 5: Commit** — `feat: terminal model helpers for naming, env and status (task 07)`.

---

### Task 2: GPUI-free PTY bridge (`state/terminal_pty.rs`)

**Files:**
- Create: `crates/trlui-app/src/state/terminal_pty.rs` (tests in-file)
- Modify: `crates/trlui-app/src/state/mod.rs`

**Interfaces:**
- Consumes (Task 1): `exit_code`, `TERM_SCROLLBACK`, `TermStopBudget`.
- Produces:
```rust
pub enum TermSignal {                       // sent as (generation, signal); Debug by hand
    Wakeup, PtyWrite(String), Exited(i32), ClipboardStore(String),
    ClipboardLoad(Arc<dyn Fn(&str) -> String + Send + Sync>),
}
pub struct SpawnSpec { pub program: PathBuf, pub args: Vec<String>, pub cwd: PathBuf,
                       pub env: HashMap<String, String>, pub cols: u16, pub rows: u16,
                       pub cell_width: u16, pub cell_height: u16 }
#[derive(Clone)]
pub struct EventProxy { gen: u64, tx: smol::channel::Sender<(u64, TermSignal)>, wake: Arc<AtomicBool> }
impl alacritty_terminal::event::EventListener for EventProxy { fn send_event(&self, e: Event); }
pub type TermHandle = Arc<FairMutex<Term<EventProxy>>>;
pub struct PtyHandle { /* term, notifier: Notifier, pid: Option<u32>, join: Option<JoinHandle<..>>, wake */ }
impl PtyHandle {
    pub fn spawn(spec: &SpawnSpec, gen: u64, tx: smol::channel::Sender<(u64, TermSignal)>) -> io::Result<Self>;
    pub fn term(&self) -> &TermHandle;
    pub fn pid(&self) -> Option<u32>;
    pub fn write(&self, bytes: Vec<u8>);                         // Msg::Input; errors ignored
    pub fn resize(&mut self, cols: u16, rows: u16, cell_w: u16, cell_h: u16); // term.resize + notifier.on_resize
    pub fn clear_wake(&self);                                    // consumer calls after handling a Wakeup
    pub fn shutdown(self, budget: TermStopBudget) -> impl Future<Output = ()> + Send + 'static;
}
```
- `send_event` mapping: `Wakeup` → send `Wakeup` only if `!wake.swap(true)` (coalescing: at most one pending Wakeup in the channel); `Title`/`ResetTitle`/`MouseCursorDirty`/`Bell`/`CursorBlinkingChange` → ignore; `PtyWrite(s)` → `PtyWrite(s)`; `ChildExit(st)` → `Exited(exit_code(&st))`; `ClipboardStore(_, s)` → `ClipboardStore(s)`; `ClipboardLoad(_, f)` → `ClipboardLoad(f)` (handled on the GPUI side in Task 3; tests match variants with `matches!`, since the closure isn't `PartialEq`); `TextAreaSizeRequest(f)` → `PtyWrite(f(current WindowSize))`; `ColorRequest` → ignore (palette is GPUI-side).
- `shutdown`: send `Msg::Shutdown`; move the `JoinHandle` into `smol::unblock(move || join.join())`; race it against `smol::Timer::after(budget.0)`; on timeout, unix: `nix::sys::signal::kill(Pid::from_raw(pid as i32), Signal::SIGKILL)` (ignore `ESRCH`), then await the join with a further 500 ms cap and log a `tracing::warn!` if it is still alive; windows: log and return (ConPTY teardown happens on the loop thread).
- `spawn`: `tty::new(&Options{ shell: Some(Shell::new(program, args)), working_directory: Some(cwd), drain_on_exit: false, env, escape_args: false })`; build `Term::new(Config{ scrolling_history: TERM_SCROLLBACK, ..Default::default() }, &TermSize::new(cols, rows), proxy)`; capture `pid` (`pty.child().id()` on unix, `None` on windows); `EventLoop::new(term.clone(), proxy, pty, false, false)?`; `notifier = Notifier(loop.channel())`; `join = loop.spawn()`. Check `cwd.is_dir()` first and return `io::ErrorKind::NotFound` with the path, since some platforms spawn anyway and fail later.

- [ ] **Step 1: Write the failing tests** (use `smol::block_on`; a helper `recv_exit(rx, timeout) -> Option<i32>` that skips non-`Exited` signals and gives up after the timeout)

```rust
#[test] fn wake_flag_coalesces() {
    let (tx, rx) = smol::channel::unbounded();
    let p = EventProxy::new(1, tx);
    p.send_event(Event::Wakeup); p.send_event(Event::Wakeup); p.send_event(Event::Wakeup);
    assert_eq!(rx.len(), 1);
    p.clear_wake_for_test(); p.send_event(Event::Wakeup);
    assert_eq!(rx.len(), 2);
}
#[test] fn titles_are_ignored() {
    let (tx, rx) = smol::channel::unbounded();
    EventProxy::new(1, tx).send_event(Event::Title("x".into()));
    assert!(rx.is_empty());
}
#[test] fn child_exit_reports_code() {          // unix: ("/bin/sh", ["-c","exit 42"]); windows: ("cmd.exe", ["/C","exit 42"])
    let (tx, rx) = smol::channel::unbounded();
    let _h = PtyHandle::spawn(&exit_spec(42), 3, tx).unwrap();
    assert_eq!(recv_exit(&rx, Duration::from_secs(5)), Some(42));
}
#[test] fn signals_carry_generation() { /* spawn exit_spec(0) with gen 9, assert received tuple .0 == 9 */ }
#[test] fn spawn_fails_for_missing_cwd() {
    let (tx, _rx) = smol::channel::unbounded();
    let mut spec = exit_spec(0); spec.cwd = "/definitely/not/here".into();
    assert!(PtyHandle::spawn(&spec, 1, tx).is_err());
}
#[cfg(unix)] #[test] fn shutdown_kills_hup_ignoring_shell() {
    let (tx, _rx) = smol::channel::unbounded();
    let h = PtyHandle::spawn(&sh_spec("trap '' HUP; sleep 30"), 1, tx).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    let t = Instant::now();
    smol::block_on(h.shutdown(TermStopBudget(Duration::from_millis(500))));
    assert!(t.elapsed() < Duration::from_secs(2));
}
#[cfg(unix)] #[test] fn input_reaches_shell() {
    // spawn sh_spec("read x; exit $x"), write(b"7\r".to_vec()), expect recv_exit == Some(7)
}
```

- [ ] **Step 2: Run** `cargo test -p trlui-app terminal_pty` → FAIL.
- [ ] **Step 3: Implement** `EventProxy` (+ `#[cfg(test)] fn clear_wake_for_test`) and `PtyHandle` per the interface.
- [ ] **Step 4: Run** `cargo test -p trlui-app terminal_pty` → PASS (on Windows the `cfg(unix)` tests are skipped; `child_exit_reports_code` must pass on both).
- [ ] **Step 5: Commit** — `feat: alacritty pty bridge with coalesced wakeups and kill escalation (task 07)`.

---

### Task 3: `TerminalEntity` (`state/terminal_entity.rs`)

**Files:**
- Create: `crates/trlui-app/src/state/terminal_entity.rs`
- Modify: `crates/trlui-app/src/state/mod.rs` (`pub mod terminal_entity; pub use terminal_entity::{TerminalEntity, TerminalEvent};`)

**Interfaces:**
- Consumes: Task 1 (`TermStatus`, `apply_exit`, `TermStopBudget`, `terminal_title`), Task 2 (`PtyHandle`, `SpawnSpec`, `TermHandle`, `TermSignal`), existing `TerminalRowId`.
- Produces:
```rust
pub enum TerminalEvent { StatusChanged }               // impl EventEmitter<TerminalEvent>
pub struct TerminalEntity { /* id, title: SharedString, index: u32, spec: SpawnSpec,
                               gen: u64, pty: Option<PtyHandle>, status: TermStatus, _pump: Task<()> */ }
impl TerminalEntity {
    pub fn new(id: TerminalRowId, title: String, index: u32, spec: SpawnSpec, cx: &mut Context<Self>) -> Self;
    pub fn id(&self) -> TerminalRowId;      pub fn index(&self) -> u32;
    pub fn title(&self) -> SharedString;    pub fn set_title(&mut self, t: String, cx: &mut Context<Self>);
    pub fn status(&self) -> &TermStatus;    pub fn term(&self) -> Option<TermHandle>;
    pub fn write(&mut self, bytes: Vec<u8>);                 // also scroll_display(Scroll::Bottom)
    pub fn resize(&mut self, cols: u16, rows: u16, cell_w: u16, cell_h: u16); // no-op if unchanged
    pub fn restart(&mut self, cx: &mut Context<Self>);       // gen += 1, respawn with current size, keep title
    pub fn shutdown(&mut self, budget: TermStopBudget, cx: &mut Context<Self>) -> Task<()>;
    pub fn scroll(&mut self, scroll: Scroll, cx: &mut Context<Self>);
    pub fn start_selection(&mut self, ty: SelectionType, point: Point, side: Side, cx: &mut Context<Self>);
    pub fn update_selection(&mut self, point: Point, side: Side, cx: &mut Context<Self>);
    pub fn clear_selection(&mut self, cx: &mut Context<Self>);
    pub fn selection_text(&self) -> Option<String>;          // None when empty
    pub fn mode(&self) -> TermMode;                          // TermMode::empty() when no PTY
}
```
- Spawning (`new` and `restart`) goes through one private `spawn(&mut self, cx)`: on `Err(e)` set `SpawnFailed(e.to_string())` and emit `StatusChanged`; on Ok set `Running { pid }`. The pump task is created once in `new` and owns the receiver; `spawn` reuses the same sender with the new generation.
- Pump loop (`cx.spawn(async move |this, cx| while let Ok((g, sig)) = rx.recv().await { ... })`):
  - `Wakeup` → `pty.clear_wake()`, `cx.notify()` (GPUI coalesces notifies into one frame; the flag keeps the channel at ≤1 pending wakeup → no main-thread flood under `seq 1 200000`).
  - `PtyWrite(s)` (current gen only) → `write`.
  - `ClipboardStore(s)` → `cx.write_to_clipboard(ClipboardItem::new_string(s))`.
  - `ClipboardLoad(f)` → `cx.read_from_clipboard().and_then(|c| c.text())` → `write(f(&text).into_bytes())`.
  - `Exited(code)` → `if let Some(s) = apply_exit(self.gen, g, &self.status, code)` set, `pty = None` is **not** done here (the loop thread already ended and dropped its PTY); keep the `PtyHandle` until restart/close so the last grid stays visible; emit `StatusChanged`, `cx.notify()`.
- `shutdown`: take the `PtyHandle`; if `None` or status not running, return a ready task; else `cx.background_spawn(handle.shutdown(budget))`.
- `Drop` safety: never drop a `PtyHandle` on the main thread while its loop may still run — `restart` must first `shutdown(TermStopBudget::single())` the old handle on the background executor (detached) before spawning the new one.

- [ ] **Step 1:** No GPUI test harness exists in this crate (no `gpui` `test-support` dev-dependency); behaviour is covered by Tasks 1–2 unit tests plus Task 9 manual checks. Write the code.
- [ ] **Step 2: Run** `cargo check -p trlui-app` → clean, no warnings in the new file.
- [ ] **Step 3: Commit** — `feat: terminal entity with restart, clipboard bridge and shutdown (task 07)`.

---

### Task 4: `AppState` terminal registry & lifecycle

**Files:**
- Modify: `crates/trlui-app/src/state/app_state.rs` (terminal-only additions; keep in a `// ---- Terminals (Task 07) ----` section)
- Modify: `crates/trlui-app/src/state/registry.rs` only if needed for `ActiveView::Terminal` to pass through `reconcile_selection` (it already does via `v => v.clone()`; add one test row if you touch it)

**Interfaces:**
- Consumes: Tasks 1–3; existing `TerminalRowId`, `TerminalSummary { id, title, exited }`, `LiveKind::Terminal`, `ProcessScope`, `ToolchainState`.
- Produces:
```rust
pub enum ActiveView { Empty, Session(SessionId), Terminal(TerminalRowId) }   // new variant
struct TerminalRecord { id: TerminalRowId, pid: ProjectId, wid: WorktreeId,
                        entity: Entity<TerminalEntity>, _sub: Subscription }
// AppState fields: terminals: Vec<TerminalRecord> (creation order), next_terminal_id: u64
impl AppState {
    pub fn new_terminal(&mut self, pid: &ProjectId, wid: &WorktreeId, cx: &mut Context<Self>); // replaces stub; creates + selects
    pub fn terminals_for(&self, wid: &WorktreeId, cx: &App) -> Vec<TerminalSummary>;   // signature gains cx
    pub fn terminal_entity(&self, id: TerminalRowId) -> Option<Entity<TerminalEntity>>;
    pub fn terminal_location(&self, id: TerminalRowId) -> Option<(ProjectId, WorktreeId)>;
    pub fn select_terminal(&mut self, id: TerminalRowId, cx: &mut Context<Self>);       // sets target worktree too
    pub fn rename_terminal(&mut self, id: TerminalRowId, raw: &str, cx: &mut Context<Self>) -> bool; // normalize_project_name rules; in-memory only
    pub fn terminal_is_running(&self, id: TerminalRowId, cx: &App) -> bool;
    pub fn close_terminal(&mut self, id: TerminalRowId, cx: &mut Context<Self>) -> Task<()>;  // remove row now, shutdown(single) in background; clear ActiveView if shown
    pub fn stop_all_terminals(&mut self, budget: TermStopBudget, cx: &mut Context<Self>) -> Task<()>; // for Task 08 quit
    fn terminal_spawn_spec(&self, wid_path: &Path) -> SpawnSpec;   // env from ToolchainState::Ready(status).env, else fallback_env(process_env(), dirs::home_dir())
}
```
- `new_terminal`: refuse (toast `"This worktree is missing on disk."`) when `is_project_missing`/`is_worktree_missing`; `index = next_terminal_index(indices of records in wid)`; title `terminal_title(shell_name(&program), index)`; initial size 80×24 (resized on first paint); push record; `select_terminal`. Terminals work while the toolchain is still resolving and when git/claude are missing (Spec §2.1, §3.2 step 5).
- `on_terminal_event(StatusChanged)` → `cx.notify()` (sidebar greys the row).
- Scope hooks: `live_processes_in` appends running terminals in scope as `LiveProcess { kind: LiveKind::Terminal, title }`; `stop_processes_in` also shuts down and **removes** the terminals in scope (single budget) so removing a project/worktree never leaves orphan shells or dangling rows.
- `reconcile()`: if `ActiveView::Terminal(id)` and no record → `ActiveView::Empty`.
- Update the call site in `ui/sidebar/mod.rs` (`|w| st.terminals_for(w, cx)`) — signature-only change.
- Persistence: nothing in this task reads or writes `self.config` for terminals.

- [ ] **Step 1:** Implement the above.
- [ ] **Step 2: Verify never-persisted structurally** — `grep -rn "terminal" crates/trlui-core/src/config` → no matches; `grep -n "update_config\|mark_dirty" crates/trlui-app/src/state/app_state.rs` shows no call inside the Terminals section.
- [ ] **Step 3: Run** `cargo check -p trlui-app` and `cargo test -p trlui-app` → clean / all PASS (existing sidebar `visible_rows_*` tests still pass).
- [ ] **Step 4: Commit** — `feat: in-memory terminal registry with naming, rename and close (task 07)`.

---

### Task 5: Light palette & row layout (`ui/terminal/palette.rs`, `ui/terminal/layout.rs`)

**Files:**
- Create: `crates/trlui-app/src/ui/terminal/palette.rs`, `crates/trlui-app/src/ui/terminal/layout.rs` (tests in-file)
- Create: `crates/trlui-app/src/ui/terminal/mod.rs` (module declarations only for now); Modify: `crates/trlui-app/src/ui/mod.rs` (`pub mod terminal;`)

**Interfaces — Produces:**
```rust
// palette.rs (colors as 0xRRGGBB u32; convert with theme::color at paint time)
pub const DEFAULT_FG: u32 = 0x18181B;  pub const DEFAULT_BG: u32 = 0xFFFFFF;
pub const CURSOR: u32 = 0x18181B;      pub const SELECTION_BG: u32 = 0xEEF2FF;
pub const ANSI: [u32; 16] = [
    0x18181B, 0xC62828, 0x2E7D32, 0x9A6700, 0x1D4ED8, 0xA21CAF, 0x0E7490, 0x6E7781, // normal
    0x52525B, 0xDC2626, 0x16A34A, 0xB45309, 0x2563EB, 0xC026D3, 0x0891B2, 0x8C959F, // bright
];
pub fn indexed_rgb(i: u8) -> u32;    // 0–15 ANSI; 16–231 cube (levels 0,95,135,175,215,255); 232–255 gray 8+10n
pub fn resolve(c: &vte::ansi::Color, is_fg: bool) -> u32; // Named(Foreground/Background/Cursor/Dim*/Bright*) → constants/ANSI; Spec(rgb) → rgb; Indexed(i) → indexed_rgb
pub struct CellColors { pub fg: u32, pub bg: Option<u32> }  // bg None = default background (not painted)
pub fn cell_colors(fg: &Color, bg: &Color, flags: Flags, selected: bool) -> CellColors;
   // BOLD + Named normal 0–7 fg → bright variant; INVERSE swaps (default bg becomes DEFAULT_BG explicit);
   // DIM → fg blended 50% toward DEFAULT_BG; HIDDEN → fg = bg; selected → bg = SELECTION_BG

// layout.rs
#[derive(Clone)] pub struct CellSnap { pub ch: char, pub zerowidth: Vec<char>, pub fg: Color, pub bg: Color, pub flags: Flags }
pub struct GridSnapshot { pub cols: usize, pub rows: Vec<Vec<CellSnap>>, pub selection: Option<SelectionRange>,
                          pub cursor: Option<(usize /*row*/, usize /*col*/, CursorShape)>, pub display_offset: usize, pub mode: TermMode }
pub fn snapshot<T>(term: &Term<T>) -> GridSnapshot;   // called under the FairMutex lock; copies only the visible rows
pub struct BgRect { pub row: usize, pub col: usize, pub len: usize, pub color: u32 }
pub struct TextRunSpec { pub row: usize, pub col: usize, pub text: String, pub fg: u32,
                         pub bold: bool, pub italic: bool, pub underline: bool, pub strike: bool }
pub fn layout_rows(snap: &GridSnapshot) -> (Vec<BgRect>, Vec<TextRunSpec>);
pub fn pixel_to_point(x: f32, y: f32, cell_w: f32, line_h: f32, cols: usize, rows: usize,
                      display_offset: usize) -> (alacritty_terminal::index::Point, Side);
```
- Layout rules (the decisions): adjacent cells merge into one `BgRect` when their resolved bg is equal and `Some`; `WIDE_CHAR_SPACER` / `LEADING_WIDE_CHAR_SPACER` cells contribute no text; a text run breaks on any style change **and immediately after a `WIDE_CHAR` cell**, so every run starts on its true grid column (glyph widths never drift the grid); runs of only spaces with default bg are dropped; zero-width chars are appended to their base char.

- [ ] **Step 1: Write the failing tests**

```rust
#[test] fn cube_and_gray_ramp() {
    assert_eq!(indexed_rgb(16), 0x000000); assert_eq!(indexed_rgb(196), 0xFF0000);
    assert_eq!(indexed_rgb(231), 0xFFFFFF); assert_eq!(indexed_rgb(232), 0x080808);
    assert_eq!(indexed_rgb(255), 0xEEEEEE); assert_eq!(indexed_rgb(3), ANSI[3]);
}
#[test] fn truecolor_passthrough() { assert_eq!(resolve(&Color::Spec(Rgb{r:1,g:2,b:3}), true), 0x010203); }
#[test] fn default_bg_is_not_painted() {
    let c = cell_colors(&Color::Named(NamedColor::Foreground), &Color::Named(NamedColor::Background), Flags::empty(), false);
    assert_eq!((c.fg, c.bg), (DEFAULT_FG, None));
}
#[test] fn inverse_swaps() {
    let c = cell_colors(&Color::Named(NamedColor::Foreground), &Color::Named(NamedColor::Background), Flags::INVERSE, false);
    assert_eq!((c.fg, c.bg), (DEFAULT_BG, Some(DEFAULT_FG)));
}
#[test] fn bold_brightens_named() {
    assert_eq!(cell_colors(&Color::Named(NamedColor::Red), &Color::Named(NamedColor::Background), Flags::BOLD, false).fg, ANSI[9]);
}
#[test] fn selection_tints_bg() {
    assert_eq!(cell_colors(&Color::Named(NamedColor::Foreground), &Color::Named(NamedColor::Background), Flags::empty(), true).bg, Some(SELECTION_BG));
}
#[test] fn adjacent_backgrounds_merge() { /* row "ab c" with bg red,red,default,red → BgRects [(col0,len2),(col3,len1)] */ }
#[test] fn wide_char_breaks_run_and_skips_spacer() {
    /* row: '中'(WIDE_CHAR), spacer, 'x' → runs [("中", col 0), ("x", col 2)] */
}
#[test] fn style_change_breaks_run() { /* "ab" bold + "cd" plain → two runs at cols 0 and 2 */ }
#[test] fn pixel_to_point_maps_and_clamps() {
    let (p, side) = pixel_to_point(19.0, 40.0, 8.0, 17.0, 80, 24, 0);
    assert_eq!((p.line.0, p.column.0), (2, 2)); assert_eq!(side, Side::Left);
    let (p, _) = pixel_to_point(-5.0, 9999.0, 8.0, 17.0, 80, 24, 3);
    assert_eq!((p.line.0, p.column.0), (23 - 3, 0));   // viewport row 23 shifted by display_offset
}
```

- [ ] **Step 2: Run** `cargo test -p trlui-app ui::terminal` → FAIL.
- [ ] **Step 3: Implement.** `pixel_to_point`: col/row floor-divided and clamped to grid; `side = Right` if x is in the right half of the cell; map viewport row through `alacritty_terminal::term::viewport_to_point(display_offset, Point::new(row, Column(col)))`.
- [ ] **Step 4: Run** → PASS.
- [ ] **Step 5: Commit** — `feat: light ansi palette and terminal row layout (task 07)`.

---

### Task 6: Input translation (`ui/terminal/input.rs`)

**Files:**
- Create: `crates/trlui-app/src/ui/terminal/input.rs` (tests in-file)

**Interfaces — Produces:**
```rust
#[derive(Debug, PartialEq, Eq)]
pub enum KeyAction { Send(Vec<u8>), Copy, Paste, Propagate, Ignore }
pub fn key_action(ks: &gpui::Keystroke, mode: TermMode) -> KeyAction;
pub fn paste_bytes(text: &str, mode: TermMode) -> Vec<u8>;
pub fn should_report_mouse(mode: TermMode, shift: bool) -> bool;   // mode.intersects(MOUSE_MODE) && !shift
#[derive(Debug, Clone, Copy, PartialEq, Eq)] pub enum MouseBtn { Left, Middle, Right, WheelUp, WheelDown }
#[derive(Debug, Clone, Copy, PartialEq, Eq)] pub enum MouseKind { Press, Release, Drag }
pub fn mouse_report(btn: MouseBtn, kind: MouseKind, col: usize, row: usize,
                    mods: gpui::Modifiers, mode: TermMode) -> Option<Vec<u8>>;
pub struct WheelAccum(f32);
impl WheelAccum { pub fn lines(&mut self, delta_px: f32, line_h: f32) -> i32; } // carries remainder; +up
pub fn alt_scroll_bytes(lines: i32, mode: TermMode) -> Option<Vec<u8>>; // ALT_SCREEN && ALTERNATE_SCROLL && !MOUSE_MODE → repeated ↑/↓ (APP_CURSOR aware)
```
- `key_action` rules, in order: `platform` held → `c`→`Copy`, `v`→`Paste`, everything else `Propagate` (never send bytes for Cmd chords; Ctrl+C is never Copy). Named keys use xterm sequences with modifier param `1 + shift·1 + alt·2 + ctrl·4` when any modifier is held (`\x1b[1;5A`). Ctrl+letter → `letter & 0x1f`; Ctrl+`space`/`@` → `0x00`, `[`→`0x1b`, `\`→`0x1c`, `]`→`0x1d`, `^`→`0x1e`, `_`/`/`→`0x1f`. Alt (no ctrl/platform) on a named key or when `key_char` is `None` → `ESC` prefix; otherwise send `key_char` as typed (macOS Option composes characters; no option-as-meta setting — §14). Printable: `key_char` bytes. Unknown → `Ignore`.
- `paste_bytes`: replace `\r\n` and `\n` with `\r`; if `BRACKETED_PASTE`, remove every `\x1b[201~` occurrence and wrap in `\x1b[200~ … \x1b[201~`.
- `mouse_report`: returns `None` unless `should_report_mouse(...)` would be true and the kind is enabled (`Drag` requires `MOUSE_DRAG` or `MOUSE_MOTION`). Button code: Left 0, Middle 1, Right 2, WheelUp 64, WheelDown 65; `+32` for Drag; `+4` shift, `+8` alt, `+16` ctrl. `SGR_MOUSE` → `\x1b[<{b};{col+1};{row+1}{M|m}` (`m` only for Release). Otherwise X10/normal: `\x1b[M` + `[32+b', 32+col+1, 32+row+1]` with release `b' = 3`; `None` when `col+1 > 223 || row+1 > 223`.

- [ ] **Step 1: Write the failing tests** (helper `ks("ctrl-c")` = `gpui::Keystroke::parse("ctrl-c").unwrap()`)

```rust
#[test] fn control_keys() {
    let n = TermMode::empty();
    assert_eq!(key_action(&ks("ctrl-c"), n), KeyAction::Send(vec![0x03]));
    assert_eq!(key_action(&ks("ctrl-d"), n), KeyAction::Send(vec![0x04]));
    assert_eq!(key_action(&ks("ctrl-z"), n), KeyAction::Send(vec![0x1a]));
    assert_eq!(key_action(&ks("escape"), n), KeyAction::Send(vec![0x1b]));
    assert_eq!(key_action(&ks("tab"), n), KeyAction::Send(b"\t".to_vec()));
    assert_eq!(key_action(&ks("shift-tab"), n), KeyAction::Send(b"\x1b[Z".to_vec()));
    assert_eq!(key_action(&ks("enter"), n), KeyAction::Send(b"\r".to_vec()));
    assert_eq!(key_action(&ks("backspace"), n), KeyAction::Send(vec![0x7f]));
}
#[test] fn arrows_respect_app_cursor() {
    assert_eq!(key_action(&ks("up"), TermMode::empty()), KeyAction::Send(b"\x1b[A".to_vec()));
    assert_eq!(key_action(&ks("up"), TermMode::APP_CURSOR), KeyAction::Send(b"\x1bOA".to_vec()));
    assert_eq!(key_action(&ks("ctrl-right"), TermMode::empty()), KeyAction::Send(b"\x1b[1;5C".to_vec()));
    assert_eq!(key_action(&ks("home"), TermMode::APP_CURSOR), KeyAction::Send(b"\x1bOH".to_vec()));
}
#[test] fn nav_and_function_keys() {
    let n = TermMode::empty();
    for (k, s) in [("pageup", "\x1b[5~"), ("pagedown", "\x1b[6~"), ("delete", "\x1b[3~"), ("end", "\x1b[F"),
                   ("f1", "\x1bOP"), ("f4", "\x1bOS"), ("f5", "\x1b[15~"), ("f10", "\x1b[21~"), ("f12", "\x1b[24~")] {
        assert_eq!(key_action(&ks(k), n), KeyAction::Send(s.as_bytes().to_vec()), "{k}");
    }
}
#[test] fn cmd_chords() {
    let n = TermMode::empty();
    assert_eq!(key_action(&ks("cmd-c"), n), KeyAction::Copy);
    assert_eq!(key_action(&ks("cmd-v"), n), KeyAction::Paste);
    for k in ["cmd-n", "cmd-t", "cmd-b", "cmd-w", "cmd-q", "cmd-."] { assert_eq!(key_action(&ks(k), n), KeyAction::Propagate); }
}
#[test] fn printable_and_alt() {
    let mut a = ks("a"); a.key_char = Some("a".into());
    assert_eq!(key_action(&a, TermMode::empty()), KeyAction::Send(b"a".to_vec()));
    assert_eq!(key_action(&ks("alt-backspace"), TermMode::empty()), KeyAction::Send(b"\x1b\x7f".to_vec()));
}
#[test] fn plain_paste_normalizes_newlines() {
    assert_eq!(paste_bytes("a\r\nb\nc", TermMode::empty()), b"a\rb\rc".to_vec());
}
#[test] fn bracketed_paste_strips_terminator_and_normalizes_newlines() {
    assert_eq!(paste_bytes("x\x1b[201~y\n", TermMode::BRACKETED_PASTE), b"\x1b[200~xy\r\x1b[201~".to_vec());
}
#[test] fn sgr_mouse() {
    let m = TermMode::MOUSE_REPORT_CLICK | TermMode::SGR_MOUSE;
    let none = gpui::Modifiers::default();
    assert_eq!(mouse_report(MouseBtn::Left, MouseKind::Press, 4, 9, none, m), Some(b"\x1b[<0;5;10M".to_vec()));
    assert_eq!(mouse_report(MouseBtn::Left, MouseKind::Release, 4, 9, none, m), Some(b"\x1b[<0;5;10m".to_vec()));
    assert_eq!(mouse_report(MouseBtn::WheelUp, MouseKind::Press, 0, 0, none, m), Some(b"\x1b[<64;1;1M".to_vec()));
    assert_eq!(mouse_report(MouseBtn::Left, MouseKind::Drag, 0, 0, none, m), None);          // no drag mode
}
#[test] fn normal_mouse_encoding_and_limits() {
    let m = TermMode::MOUSE_REPORT_CLICK;
    assert_eq!(mouse_report(MouseBtn::Left, MouseKind::Press, 0, 0, gpui::Modifiers::default(), m), Some(vec![0x1b, b'[', b'M', 32, 33, 33]));
    assert_eq!(mouse_report(MouseBtn::Left, MouseKind::Press, 300, 0, gpui::Modifiers::default(), m), None);
}
#[test] fn shift_bypasses_mouse_mode() { assert!(!should_report_mouse(TermMode::MOUSE_REPORT_CLICK, true)); }
#[test] fn wheel_accumulates_fractional_lines() {
    let mut w = WheelAccum(0.0);
    assert_eq!(w.lines(10.0, 17.0), 0); assert_eq!(w.lines(10.0, 17.0), 1);
}
#[test] fn alt_screen_wheel_sends_arrows() {
    let m = TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL;
    assert_eq!(alt_scroll_bytes(2, m), Some(b"\x1b[A\x1b[A".to_vec()));
    assert_eq!(alt_scroll_bytes(1, TermMode::empty()), None);
}
```

- [ ] **Step 2: Run** `cargo test -p trlui-app terminal::input` → FAIL.
- [ ] **Step 3: Implement.** If `Keystroke::parse` doesn't fill `key_char` for named keys, the tests set it explicitly where needed; don't depend on it in `key_action` for named keys.
- [ ] **Step 4: Run** → PASS.
- [ ] **Step 5: Commit** — `feat: terminal key, paste and mouse encoding (task 07)`.

---

### Task 7: Canvas renderer & `TerminalView` (`ui/terminal/canvas.rs`, `ui/terminal/mod.rs`)

**Files:**
- Create: `crates/trlui-app/src/ui/terminal/canvas.rs`
- Modify: `crates/trlui-app/src/ui/terminal/mod.rs`

**Interfaces:**
- Consumes: Task 3 entity API, Task 5 (`snapshot`, `layout_rows`, `pixel_to_point`, palette consts), Task 6 (all), Task 1 (`grid_size`, `TermStatus`), `AppState::{terminal_entity, terminal_location, branch, paths}`, `crate::ui::sidebar::branch_label`, `theme::{color, tokens, pick_mono_font, MONO_FONT_SIZE}`.
- Produces:
```rust
// canvas.rs
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CellMetrics { pub cell_width: Pixels, pub line_height: Pixels, pub ascent: Pixels }
pub fn measure(window: &Window, font: &Font) -> CellMetrics; // advance('m') width; line_height = (ascent + descent).ceil(); ascent from text_system
pub fn terminal_canvas(entity: Entity<TerminalEntity>, metrics: CellMetrics, font: Font, focused: bool) -> impl IntoElement;
// mod.rs
pub const STATUS_BAR_HEIGHT: f32 = 28.0;
pub struct TerminalView { /* app_state, entity, focus: FocusHandle, metrics: Option<CellMetrics>,
                              wheel: WheelAccum, mouse_down: Option<MouseBtn>, copied_until: Option<Instant>, _subs */ }
impl TerminalView {
    pub fn new(app_state: Entity<AppState>, entity: Entity<TerminalEntity>, window: &mut Window, cx: &mut Context<Self>) -> Self;
    pub fn focus(&self, window: &mut Window);
}
impl Focusable for TerminalView
```
- Paint pass (inside `canvas(prepaint, paint)`): in **prepaint**, compute `(cols, rows) = grid_size(bounds.w, bounds.h, cell_w, line_h)` and call `entity.resize(...)` (entity no-ops when unchanged); then `let snap = { let t = term.lock(); layout::snapshot(&t) };` — the lock guard is dropped at the end of that block, **before** shaping or painting. In **paint**: fill bounds `DEFAULT_BG`; `paint_quad` each `BgRect`; for each `TextRunSpec`, `window.text_system().shape_line(text, font_size, &[TextRun{..}], None)` and paint at `(origin.x + col·cell_w, origin.y + row·line_h)`; cursor (only when `display_offset == 0` and `SHOW_CURSOR`): Block → filled `CURSOR` rect with the glyph repainted in `DEFAULT_BG`; Underline → 2 px bar; Beam → 2 px bar; unfocused → 1 px hollow outline. Don't paint the cursor when status is not running.
- `TerminalView` render: `v_flex` with (1) the canvas in a flex-1 div tracked by `self.focus` with `.on_key_down`, `.on_mouse_down/up/move`, `.on_scroll_wheel`; (2) when `status().banner()` is `Some`, an overlay strip at the bottom of the grid area showing the banner text (muted) and a `Button::new("term-restart").label("Restart")` → `entity.restart`; (3) the status bar.
- Key handler: `key_action` → `Send(b)` → `entity.write(b)` + `cx.stop_propagation()`; `Copy` → `selection_text()` to clipboard if `Some` (otherwise nothing), stop propagation; `Paste` → read clipboard text → `paste_bytes` → write; `Propagate` → do **not** stop propagation; `Ignore` → stop. No input is written when the status is not running.
- Mouse handler: if `should_report_mouse(mode, shift)` → `mouse_report` → write; else left-press → `start_selection(match click_count {1 => Simple, 2 => Semantic, _ => Lines})` (single click without drag clears selection on mouse-up), drag → `update_selection`; right/middle ignored. Wheel: `lines = wheel.lines(delta.y, line_h)`; mouse mode → repeated `WheelUp/Down` reports; else `alt_scroll_bytes` if `Some`; else `entity.scroll(Scroll::Delta(lines))`. Mouse-down focuses the view.
- Status bar: same visual recipe as `ui/chat/status_bar.rs` (28 px, `CHROME` bg, top border, 12 px muted text, gap 16, px 12) with items `📁 <shorten_tilde(path)>` (click → copy, shows `Copied` for 1.5 s; `modifiers().platform` click → `cx.reveal_path`), `⎇ <branch_label(...)>`, `status().status_label()`.
- Observe the entity (`cx.observe(&entity, |_, _, cx| cx.notify())`) and the app state (branch/path changes).

- [ ] **Step 1:** Implement `canvas.rs` and `mod.rs`.
- [ ] **Step 2: Run** `cargo check -p trlui-app` and `cargo test -p trlui-app` → clean / PASS.
- [ ] **Step 3: Commit** — `feat: terminal canvas renderer, input handling and status bar (task 07)`.

---

### Task 8: Workspace & sidebar wiring

**Files:**
- Modify: `crates/trlui-app/src/ui/workspace.rs` (terminal-only branch + map)
- Modify: `crates/trlui-app/src/ui/sidebar/item_row.rs` (`render_terminal_row` + rename helpers for terminals)
- Modify: `crates/trlui-app/src/ui/sidebar/mod.rs` (only: `terminals_for(w, cx)` call, `RowKey::Terminal` keyboard activation → `select_terminal`)

**Interfaces:**
- Consumes: Task 4 `AppState` API, Task 7 `TerminalView`, `modals::confirm::{open_confirm, ConfirmSpec}`.
- Workspace: add `terminal_views: HashMap<TerminalRowId, Entity<TerminalView>>`; `ActiveView::Terminal(id)` → get-or-create view from `terminal_entity(id)`, render it like the chat branch (`flex_1().min_w(px(MAIN_MIN)).h_full()`), and focus it the first frame it becomes active (track `last_focused_terminal: Option<TerminalRowId>`); `retain` views whose id still has an entity.
- Terminal row (Spec §7.3): click → `select_terminal`; selected styling when `active_view == Terminal(tid)` (same as session rows); `click_count >= 2` → `start_terminal_rename(wid, tid, window, cx)` reusing the session inline-rename input pattern in this file (commit via `rename_terminal`, Escape cancels, blank keeps the old title); right-click context menu with **Rename** and **Close**; exited/failed rows keep muted text. `×` / **Close**:
  - running → `open_confirm(ConfirmSpec { title: "Close terminal?".into(), body: format!("“{title}” is still running. Closing it will end the process.").into(), items: vec![], confirm_label: "Close".into(), destructive: true }, move |_, cx| state.update(cx, |s, cx| s.close_terminal(tid, cx).detach()), window, cx)`;
  - not running → `close_terminal(tid, cx).detach()` immediately.
  The `×` click must `stop_propagation` so it doesn't also select the row.
- Existing worktree/project removal confirmations already list `live_processes_in`; they now include running terminals automatically (Task 4).

- [ ] **Step 1:** Implement.
- [ ] **Step 2: Run** `cargo build -p trlui-app` and `cargo test -p trlui-app` → success / PASS.
- [ ] **Step 3: Commit** — `feat: mount terminal view and wire sidebar terminal rows (task 07)`.

---

### Task 9: Manual verification, INDEX & DoD

**Files:**
- Modify: `.tasks/INDEX.md` (07 → `In Progress` at start of Task 1, `Done` + `[x]` here), `.tasks/07-embedded-terminal.md` (tick DoD, Status: Done)

- [ ] **Step 1: Build** — `cargo build -p trlui-app` → success; `cargo test -p trlui-app` → all PASS; `cargo tree -p trlui-core -e normal | grep -E "alacritty|gpui|tokio"` → no output.
- [ ] **Step 2: Manual checks** (run the app; on Windows, `Cmd` = the platform key, so Cmd+C/V can only be checked on macOS):
  1. `+>_` on a worktree → `pwd` is the worktree; `which claude` resolves; `echo $TERM_PROGRAM` → `Trlui`; `echo $TERM` → `xterm-256color`.
  2. Two terminals → `zsh (1)`, `zsh (2)`; close `(1)`; new one → `zsh (1)`. An exited `(2)` still blocks index 2.
  3. `vim`, `htop`, `git log --color`, `claude` → legible light colors; drag the sidebar and the window edge → reflows without garbage; mouse in `vim`/`htop`; Shift+drag selects in mouse mode; wheel scrolls scrollback in the shell and scrolls `less` in alt screen.
  4. `sleep 100` + `Ctrl+C` interrupts; `Cmd+C` with no selection does nothing; with selection copies; `Cmd+V` of multi-line text in zsh pastes without executing (bracketed).
  5. `seq 1 200000` → sidebar hover, row clicks and switching to a chat stay responsive; switch away and back mid-output → grid is current.
  6. `exit 42` → greyed row, `[Process exited with code 42]`, status bar `exited 42`; **Restart** → fresh prompt, same title.
  7. `×` on running terminal → confirmation; on exited → closes at once. `trap '' HUP` then close → row disappears immediately, process gone within ~2 s (`ps`).
  8. Remove a worktree that has a running terminal → its title is listed in the confirmation and the shell is stopped.
  9. Restart the app → no terminals restored; `config.json` contains no terminal data.
- [ ] **Step 3:** Update INDEX + task file DoD; **Commit** — `chore: mark task 07 done`.

---

## Self-review notes

- **Spec coverage:** §6.3 naming/rename/exit/close/not-persisted → Tasks 1, 4, 8; §7.5 canvas/scrollback/input/clipboard/bracketed/mouse/resize/status bar → Tasks 5–7; §9 spawn options, event handling, background buffering → Tasks 1–3 (the event loop runs regardless of which view is shown; views only snapshot); §11.1 SIGHUP → 2 s → SIGKILL → Task 2; §7.1 colors/font → Tasks 5, 7.
- **Deferred to Task 08 by design:** registering global shortcut actions and the 6 s quit flow (`stop_all_terminals(TermStopBudget::quit())` is provided for it).
- **Open item:** Spec only defines `Cmd+C`/`Cmd+V`; on Windows/Linux dev builds there is no copy/paste chord. Not added (would be a feature outside the spec); raise with the user if needed.
