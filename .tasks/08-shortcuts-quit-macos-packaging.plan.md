# Task 08: Shortcuts, Quit & macOS Packaging Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Global shortcuts and native menu bar, one bounded 6 s Quit flow for every Claude process and terminal, the `'trlui'` shell command installer, and a signed `Trlui.app` built by `scripts/bundle-macos.sh`.

**Architecture:** Logic that needs no window lives in testable units: `trlui-core::shell_command` (bundle lookup, symlink, admin script) and `trlui-app::state::quit` (quit decision, deadline runner, lock/socket release). `AppState` coordinates shutdown. Worktree-dependent actions are registered on the `WorkspaceView` element only while they apply, because that is what enables or disables a macOS menu item. App-wide actions (Quit, Install, About) are registered on `App`.

**Tech Stack:** Rust 1.100 / edition 2024, `gpui` 0.3.0, `gpui-component` 1.1.0, `smol` 2.0, `nix` 0.32 (Unix), `cargo-bundle` 0.12 (dev tool), Bash, `codesign`.

**Spec:** [`.foundation/trlui_technical_specification.md`](../.foundation/trlui_technical_specification.md) §7.6, §11, §12, §14; [`trlui_implementation_plan.md`](../.foundation/trlui_implementation_plan.md) §3.4, M5.1–M5.5; task file [`08-shortcuts-quit-macos-packaging.md`](./08-shortcuts-quit-macos-packaging.md).

## Before You Start

- **Prerequisites are not closed.** `INDEX.md` lists Tasks 06 and 07 as `In Progress`, although their code is committed. Finish their manual checks first, or get the user's go-ahead to start 08 anyway.
- **Toolchain:** plain `cargo` on the current Windows host is 1.98.1 and fails with "requires rustc 1.100". Use `cargo +1.100.1 …` there. Commands below write `cargo`.
- **Tasks 6 and 8 need a Mac.** Tasks 1–5 and 7 can be written and unit-tested on Windows, except `#[cfg(unix)]` tests and macOS code, which must also be run on the Mac. Do not mark Task 08 `Done` without the macOS run.
- **Baseline (measured on Windows):** `cargo test --workspace` passes; `cargo clippy --workspace --all-targets` reports 12 warnings, all in `trlui-app` (cleared in Task 7).

## Global Constraints

- `trlui-core` and `trlui-cli` never depend on `gpui`, `gpui-component`, `alacritty_terminal` or `tokio`. No new crates, no version bumps.
- Only `AppState` mutates and saves config.
- Shortcuts (Spec §7.6): `Cmd+N`, `Cmd+T`, `Cmd+B`, `Cmd+.`, `Cmd+W`, `Cmd+Q`. They work from Sidebar, Chat and Terminal focus.
- Confirmation copy: `N Claude sessions are still working. Quit anyway?`, buttons `Cancel` / `Quit`. For N = 1 use `1 Claude session is still working. Quit anyway?`. Running terminals do not trigger it.
- Budgets already exist: `StopBudgets::quit()` (2.5 s / 1.5 s / 1.5 s) and `TermStopBudget::quit()` (1.5 s). Global: SIGKILL stragglers at **5.5 s**, stop waiting at **5.8 s**, total under **6 s**.
- Bundle: `CFBundleIdentifier = dev.trlui.Trlui`, `LSMinimumSystemVersion = 13.0`, executable `Contents/MacOS/Trlui`, CLI at `Contents/Resources/bin/trlui`.
- PATH snippet, verbatim: `export PATH="$HOME/.local/bin:$PATH"`.
- Honor Spec §14: no settings UI, notarization, auto-update or terminal persistence.
- One Conventional Commit per task on the current branch, ending with `Co-Authored-By: Claude Opus 5.6 <noreply@anthropic.com>`. Stage only that task's files.

## Findings That Shape the Plan

Checked against the crate sources (`gpui`, `gpui_platform_macos`, `gpui-base` and `cargo-bundle` at the pinned versions).

| Finding | Consequence |
| :--- | :--- |
| `on_app_quit` futures get only 200 ms (`SHUTDOWN_TIMEOUT`). | The 6 s stop must finish **before** `cx.quit()`. |
| The macOS platform has no `applicationShouldTerminate` hook. Dock → Quit and logout go straight to `on_app_quit`. | Those paths cannot prompt. They get a synchronous kill + save fallback (Task 3). `Cmd+Q`, `Cmd+W`, the menu and the red button all use the full flow. |
| macOS menu validation ignores `MenuItem::disabled` and asks `is_action_available`, which is always true for `App::on_action` handlers. | New Session / New Terminal must be registered conditionally on an element, not globally. |
| With no focused element, actions dispatch from the root node and never reach `WorkspaceView`. | `WorkspaceView` needs a focus anchor and an `on_focus_lost` fallback. |
| Global action listeners run while the window is already borrowed. | Use `cx.defer` before calling `MainWindow` `handle.update(...)`, or it returns `Err`. |
| Key bindings match before `on_key_down`. | A global `ctrl-w` on Linux/Windows would steal readline keys from the terminal; those platforms use `ctrl-shift-…`. |
| The CLI's Cargo binary is named `trlui` (`[[bin]] name`). | The script copies `target/release/trlui`. The task file's `target/release/trlui-cli` does not exist. |
| `cargo-bundle` rejects unknown keys, so the current `osx_minimum_system_version` makes the manifest fail to parse. | Move it to `[package.metadata.bundle.osx] minimum_system_version`. |
| `cargo-bundle` names the executable after the bin target (`trlui-app`) and resolves icon globs from the working directory. | Run it from `crates/trlui-app`; rename the executable and patch `Info.plist` before signing. |
| `.gitignore` line `Icon?` matches `assets/icons/` on case-insensitive checkouts (confirmed with `git check-ignore`). | Add a negation, or the icon is silently never committed. |

**Deviations from the task file:** (1) Reveal and Open Config Folder use GPUI's `reveal_path` / `open_with_system` instead of spawning `open -R` / `xdg-open` / `explorer`: same result, already in use, no PATH lookup. (2) Installer logic goes in a new `trlui-core/src/shell_command.rs`, per the "headless logic in core" rule. (3) Quit logic goes in a new `state/quit.rs` so it can be tested without a window.

## Files

| File | Responsibility |
| :--- | :--- |
| `crates/trlui-core/src/claude/{process,shutdown}.rs` | `kill_now`, cancel-safe `spawn` |
| `crates/trlui-core/src/shell_command.rs` *(new)* | Locate bundled CLI, symlink, PATH check, admin script |
| `crates/trlui-app/src/state/quit.rs` *(new)* | `quit_decision`, `drain_with_deadline`, `ProcessGuards` |
| `crates/trlui-app/src/state/{app_state,session_entity,terminal_pty}.rs` | Quit coordinator, stop handover, in-flight stop count |
| `crates/trlui-app/src/ui/quit.rs` *(new)* | `request_quit` and the quitting overlay |
| `crates/trlui-app/src/ui/modals/{install_cli,about}.rs` *(new)* | Installer and About dialogs |
| `crates/trlui-app/src/actions.rs` *(new)* | Actions, shortcut table, global handlers |
| `crates/trlui-app/src/platform/{mod,macos,fallback}.rs` *(new)* | Menu bar, reveal, open config folder |
| `crates/trlui-app/src/{main,ui/workspace,ui/chat/*,ui/terminal/mod}.rs` | Wiring |
| `scripts/bundle-macos.sh`, `scripts/make-icon.py`, `assets/icons/Trlui.{icns,png}` *(new)*; `.gitignore`, `crates/trlui-app/Cargo.toml` | Packaging |

## Review Focus

1. **Impatient quitting:** `Cmd+Q` pressed twice, or `trlui <path>` run during shutdown. Expect one dialog, one shutdown, and a clear CLI error, not a new session. Test: `quit_decision_table` (Task 3).
2. **Quit while Claude is still starting:** the handshake has no process handle in the UI yet. Expect the child to be killed, not orphaned. Test: `dropping_spawn_future_kills_child` (Task 1).
3. **Quit just after Archive or closing a terminal:** that stop runs on the longer single budget and the entity no longer owns the process. Expect quit to take it over. Test: `stops_in_flight_covers_background_stops` (Task 3), manual check (Task 8).
4. **A real file or directory already at the install path:** expect refusal, never overwriting. Test: `refuses_to_replace_non_symlink` (Task 2).
5. **App path with spaces or quotes, or the user cancels the password prompt:** expect correct quoting, and a quiet return to the dialog. Tests: `admin_script_quotes_path`, `cancel_is_not_an_error` (Task 2).

---

### Task 1: Core — immediate kill and cancel-safe spawn

**Files:**
- Modify: `crates/trlui-core/src/claude/process.rs`, `crates/trlui-core/tests/bin/fake_claude.rs`
- Test: `crates/trlui-core/tests/claude_protocol_tests.rs`

**Interfaces — Produces:**
- `ClaudeProcess::kill_now(&self)`: sets `ExitIntent::Stop`, then calls the existing `shutdown::hard_kill`. Non-blocking.
- Dropping the `ClaudeProcess::spawn(..)` future before it resolves kills the child and its group.

- [ ] **Step 1: Write the failing tests**

`fake_claude` writes its own pid to the path in `FAKE_CLAUDE_SELF_PID_FILE` at startup when that variable is set. `wait_for_pid` / `wait_dead` are small test helpers extracted from the polling loops in `unresponsive_process_group_is_killed`.

```rust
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
```

- [ ] **Step 2: Run and see them fail:** `cargo test -p trlui-core --test claude_protocol_tests`. Expected: compile error, no method `kill_now`. (Run on Unix for the second test.)
- [ ] **Step 3: Implement.** For cancel safety, hold a private guard around `Arc<Inner>` from just after the child is spawned until the handshake succeeds. Its `Drop` calls `hard_kill` if still armed; disarm it before each normal return.
- [ ] **Step 4: Run** `cargo test -p trlui-core`. Expected: all pass.
- [ ] **Step 5: Commit** `feat: immediate claude kill and cancel-safe spawn (task 08)`

---

### Task 2: Core — `'trlui'` shell command logic

**Files:**
- Create: `crates/trlui-core/src/shell_command.rs` (unit tests inside)
- Modify: `crates/trlui-core/src/lib.rs` (`pub mod shell_command;`)

**Interfaces — Produces:**
```rust
pub const INSTALLED_BUNDLE: &str = "/Applications/Trlui.app";
pub const CLI_IN_BUNDLE: &str = "Contents/Resources/bin/trlui";
pub const ADMIN_LINK: &str = "/usr/local/bin/trlui";
pub const PATH_SNIPPET: &str = r#"export PATH="$HOME/.local/bin:$PATH""#;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CliSource { Ready(PathBuf), Temporary(PathBuf), NotBundled }

pub fn locate_cli(gui_exe: &Path, installed_bundle: &Path) -> CliSource;
pub fn user_link(home: &Path) -> PathBuf;                     // <home>/.local/bin/trlui
pub fn path_contains(path_var: &str, dir: &Path) -> bool;
pub fn check_replaceable(link: &Path) -> Result<(), InstallError>;
pub fn install_symlink(cli: &Path, link: &Path) -> Result<(), InstallError>;
pub fn verify_link(link: &Path, cli: &Path) -> bool;          // canonical paths are equal
pub fn admin_osascript_arg(cli: &Path) -> String;             // the single `-e` argument

#[derive(Debug, PartialEq, Eq)]
pub enum AdminOutcome { Installed, Cancelled, Failed(String) }
pub fn admin_outcome(success: bool, stderr: &str) -> AdminOutcome;

#[derive(Debug, thiserror::Error)]
pub enum InstallError {
    #[error("{0} already exists and is not a symlink. Move it away and try again.")]
    NotASymlink(PathBuf),
    #[error("could not install to {path}: {source}")]
    Io { path: PathBuf, #[source] source: std::io::Error },
    #[error("installing the trlui command is only supported on macOS and Linux")]
    Unsupported,
}
```

Decisions:
- `locate_cli`: if `installed_bundle/CLI_IN_BUNDLE` is a file → `Ready` with that path. Otherwise use the bundle containing `gui_exe` (`<X>.app/Contents/MacOS/<exe>`) if it has the CLI: `Temporary` when its path has a `target` or `AppTranslocation` component or starts with `/Volumes/`, else `Ready`. No such bundle → `NotBundled`.
- `check_replaceable`: missing path or any symlink (including broken) → `Ok`; anything else → `NotASymlink`.
- `install_symlink`: create the parent directory, `check_replaceable`, symlink to a temporary sibling name, then rename over `link` so an existing link is never briefly missing. Returns `Unsupported` off Unix.
- `path_contains`: compare `std::env::split_paths` entries to `dir`, ignoring a trailing slash; fall back to `same_file` when both exist.

- [ ] **Step 1: Write the failing tests**

```rust
fn bundle(root: &Path) -> PathBuf { // creates the CLI file, returns the GUI exe path
    let cli = root.join(CLI_IN_BUNDLE);
    std::fs::create_dir_all(cli.parent().unwrap()).unwrap();
    std::fs::write(&cli, "").unwrap();
    root.join("Contents/MacOS/Trlui")
}

#[test] fn locate_prefers_installed_bundle() {
    let t = tempfile::tempdir().unwrap();
    let (inst, dev) = (t.path().join("Applications/Trlui.app"), t.path().join("target/Trlui.app"));
    bundle(&inst);
    let exe = bundle(&dev);
    assert_eq!(locate_cli(&exe, &inst), CliSource::Ready(inst.join(CLI_IN_BUNDLE)));
}
#[test] fn locate_flags_temporary_and_unbundled() {
    let t = tempfile::tempdir().unwrap();
    let none = t.path().join("none.app");
    let dev = t.path().join("target/release/Trlui.app");
    let exe = bundle(&dev);
    assert_eq!(locate_cli(&exe, &none), CliSource::Temporary(dev.join(CLI_IN_BUNDLE)));
    let home_apps = t.path().join("Apps/Trlui.app");
    let exe = bundle(&home_apps);
    assert_eq!(locate_cli(&exe, &none), CliSource::Ready(home_apps.join(CLI_IN_BUNDLE)));
    assert_eq!(locate_cli(&t.path().join("target/debug/trlui-app"), &none), CliSource::NotBundled);
}
#[cfg(unix)] #[test] fn path_lookup() {
    let d = Path::new("/h/.local/bin");
    assert!(path_contains("/usr/bin:/h/.local/bin/", d));
    assert!(!path_contains("/usr/bin:/h/.local/bin2", d));
    assert!(!path_contains("", d));
}
#[cfg(unix)] #[test] fn installs_and_replaces_symlink() {
    let t = tempfile::tempdir().unwrap();
    let app = t.path().join("My App.app");
    bundle(&app);
    let (cli, link) = (app.join(CLI_IN_BUNDLE), user_link(t.path()));
    install_symlink(&cli, &link).unwrap();
    assert!(verify_link(&link, &cli));
    std::fs::remove_file(&link).unwrap();
    std::os::unix::fs::symlink("/nowhere", &link).unwrap(); // broken link from an old install
    install_symlink(&cli, &link).unwrap();
    assert!(verify_link(&link, &cli));
}
#[cfg(unix)] #[test] fn refuses_to_replace_non_symlink() {
    let t = tempfile::tempdir().unwrap();
    let link = t.path().join("trlui");
    std::fs::write(&link, "mine").unwrap();
    assert!(matches!(install_symlink(Path::new("/x"), &link), Err(InstallError::NotASymlink(_))));
    assert_eq!(std::fs::read_to_string(&link).unwrap(), "mine");
    let dir = t.path().join("d");
    std::fs::create_dir(&dir).unwrap();
    assert!(check_replaceable(&dir).is_err());
}
#[test] fn admin_script_quotes_path() {
    assert_eq!(
        admin_osascript_arg(Path::new("/Applications/Trlui.app/Contents/Resources/bin/trlui")),
        r#"do shell script "mkdir -p /usr/local/bin && ln -sfn '/Applications/Trlui.app/Contents/Resources/bin/trlui' /usr/local/bin/trlui" with administrator privileges"#
    );
    // Shell quoting first ('\''), then AppleScript escaping of \ and ".
    assert_eq!(
        admin_osascript_arg(Path::new(r#"/A b/it's "x"/trlui"#)),
        r#"do shell script "mkdir -p /usr/local/bin && ln -sfn '/A b/it'\\''s \"x\"/trlui' /usr/local/bin/trlui" with administrator privileges"#
    );
}
#[test] fn cancel_is_not_an_error() {
    assert_eq!(admin_outcome(true, ""), AdminOutcome::Installed);
    assert_eq!(admin_outcome(false, "0:94: execution error: User canceled. (-128)\n"), AdminOutcome::Cancelled);
    assert_eq!(admin_outcome(false, "ln: denied\n"), AdminOutcome::Failed("ln: denied".into()));
}
```

- [ ] **Step 2: Run** `cargo test -p trlui-core shell_command`. Expected: compile errors.
- [ ] **Step 3: Implement** the interface above.
- [ ] **Step 4: Run again.** Expected: pass, on a Unix host too.
- [ ] **Step 5: Commit** `feat: trlui shell command install logic (task 08)`

---

### Task 3: Unified Quit flow

**Files:**
- Create: `crates/trlui-app/src/state/quit.rs`, `crates/trlui-app/src/ui/quit.rs`
- Modify: `state/{mod,app_state,session_entity,terminal_pty,head_watcher}.rs`, `ui/{mod,workspace}.rs`, `main.rs` (all under `crates/trlui-app/src/`)

**Interfaces:**
- Consumes: `ClaudeProcess::kill_now`, cancel-safe spawn (Task 1); `AppState::stop_all_terminals`; `open_confirm`.
- Produces:
```rust
// state/quit.rs
pub const QUIT_KILL_AT: Duration = Duration::from_millis(5500);
pub const QUIT_DRAIN_CAP: Duration = Duration::from_millis(5800);
#[derive(Debug, PartialEq, Eq)]
pub enum QuitDecision { Ignore, Prompt(String), Start }
pub fn quit_decision(working: usize, prompt_open: bool, stopping: bool) -> QuitDecision;
#[derive(Debug, PartialEq, Eq)]
pub enum DrainOutcome { Clean, Killed, TimedOut }
pub async fn drain_with_deadline(work: impl Future<Output = ()>, kill_at: Duration, cap: Duration, kill: impl FnOnce()) -> DrainOutcome;
pub struct ProcessGuards { /* Option<InstanceLock>, Option<IpcServer> */ }  // impl Global; moved from main.rs
impl ProcessGuards { pub fn new(lock: InstanceLock, server: Option<IpcServer>) -> Self; pub fn release(&mut self); }
// state/terminal_pty.rs
pub fn stops_in_flight() -> usize;
// state/session_entity.rs
pub fn kill_now(&mut self);
// state/app_state.rs
pub fn is_quitting(&self) -> bool;
pub fn begin_quit(&mut self, cx: &mut Context<Self>);
pub fn emergency_stop(&mut self, cx: &mut Context<Self>);
// ui/quit.rs
pub fn request_quit(state: &Entity<AppState>, window: &mut Window, cx: &mut App);
```

- [ ] **Step 1: Write the failing tests** (in `state/quit.rs` and `state/terminal_pty.rs`)

```rust
#[test] fn quit_decision_table() {
    use QuitDecision::*;
    assert_eq!(quit_decision(0, false, false), Start);
    assert_eq!(quit_decision(1, false, false), Prompt("1 Claude session is still working. Quit anyway?".into()));
    assert_eq!(quit_decision(3, false, false), Prompt("3 Claude sessions are still working. Quit anyway?".into()));
    assert_eq!(quit_decision(3, true, false), Ignore);  // second Cmd+Q while the dialog is open
    assert_eq!(quit_decision(0, false, true), Ignore);  // already stopping
}
#[test] fn drain_clean_never_kills() {
    let mut killed = false;
    let out = smol::block_on(drain_with_deadline(async {}, ms(50), ms(100), || killed = true));
    assert_eq!((out, killed), (DrainOutcome::Clean, false));
}
#[test] fn drain_kills_then_reaps() {
    let (tx, rx) = smol::channel::bounded::<()>(1);
    let work = async move { let _ = rx.recv().await; };
    let out = smol::block_on(drain_with_deadline(work, ms(50), ms(2000), move || { let _ = tx.try_send(()); }));
    assert_eq!(out, DrainOutcome::Killed);
}
#[test] fn drain_is_bounded() {
    let t = Instant::now();
    let out = smol::block_on(drain_with_deadline(std::future::pending(), ms(50), ms(150), || {}));
    assert_eq!(out, DrainOutcome::TimedOut);
    assert!(t.elapsed() < ms(1000));
}
#[cfg(unix)] #[test] fn release_removes_socket_and_unlocks() {
    // from_base(tempdir/.trlui): acquire the lock, start IpcServer, release() twice (second is a no-op).
    // Assert: default_socket_path() and socket_pointer_path() are gone;
    // InstanceLock::try_acquire returns Acquired again.
}
// terminal_pty.rs
#[cfg(unix)] #[test] fn stops_in_flight_covers_background_stops() {
    // Spawn sh_spec("trap '' HUP; while :; do sleep 1; done"), wait 300 ms, drop the handle.
    // Assert: stops_in_flight() >= 1 within 200 ms, and it returns to 0 within 10 s.
}
```
`ms(n)` is `Duration::from_millis(n)`.

- [ ] **Step 2: Run** `cargo test -p trlui-app quit`. Expected: compile errors.
- [ ] **Step 3: Implement `state/quit.rs` and `stops_in_flight`.** `drain_with_deadline` keeps polling `work` after calling `kill`. `release()` drops the server (which removes the socket and `trlui.sockpath`) and then the lock. `stops_in_flight` reads a static `AtomicUsize`. Increment it on the calling thread in `shutdown()` and `Drop`, before the background work is queued; decrement it through an RAII guard when `stop_blocking` returns.
- [ ] **Step 4: Make `SessionEntity` stoppable at any moment.**
  - Store the spawn task in `spawn_task: Option<Task<()>>` instead of detaching it.
  - Add `stopping_process: Option<Rc<ClaudeProcess>>`, set whenever a stop is awaited (in `shutdown` and in the `SpawnedAction::StopProcess` branch) and cleared when that stop or the exit event finishes. A second `shutdown` with no `process` calls `stop(budgets)` on `stopping_process`, so quit takes over a slower archive stop.
  - `shutdown` while the phase is still `Spawning`: drop `spawn_task` (Task 1 kills the child), set the phase to `NotRunning`, call `finish_interrupted`, return a ready task.
  - `kill_now`: drop `spawn_task` if still spawning, and call `kill_now()` on `process` and `stopping_process`.
- [ ] **Step 5: Implement the `AppState` coordinator.** `begin_quit`, a no-op when already quitting:
  1. Set `quitting`, clear `pending_save`, drop all HEAD watchers (add `HeadWatcherManager::clear()`), notify.
  2. Start every `SessionEntity::shutdown(StopBudgets::quit())` and `stop_all_terminals(TermStopBudget::quit())` at once.
  3. In a foreground task, run `drain_with_deadline` with work = all of those tasks, then `stops_in_flight() == 0` polled every 20 ms. The kill callback calls `kill_now()` on every session. Terminals need no extra kill: their own budget ends by 2 s.
  4. Finally: save synchronously, release `ProcessGuards`, set `quit_finished`, log the `DrainOutcome` and elapsed time, `cx.quit()`.

  The synchronous save takes the `SaveSequencer` lock, claims the next generation and calls `ConfigStore::save_atomic`. On error, log it and still quit. While `quitting`: `spawn_context` returns `Err("Trlui is quitting.")`, `new_session` returns `None`, and `new_terminal` returns early.
- [ ] **Step 6: Implement `ui/quit.rs`.** `request_quit` counts sessions whose status is `Running` or `Waiting` and follows `quit_decision`. Dialog: title `Quit Trlui?`, body = the prompt text, destructive button `Quit`. Track whether it is open with a `Weak<()>` in `AppState` whose `Rc<()>` is captured by the confirm closure, so every way of dismissing it (Cancel, Esc, backdrop) clears the state. While `is_quitting()`, `WorkspaceView` covers its content with a mouse-blocking overlay reading `Quitting…`.
- [ ] **Step 7: Wire `main.rs`.**
  - In the `open_window` closure: `window.on_window_should_close(cx, …)` calls `request_quit` and always returns `false`.
  - IPC loop: while quitting, answer every request with `IpcResponse::error("Trlui is quitting")`.
  - `on_app_quit`: if the coordinator has not finished, call `emergency_stop`: `kill_now` on every session, synchronous save, release guards. Do this in the callback body, not in the returned future, so the 200 ms limit does not apply.
- [ ] **Step 8: Run** `cargo test -p trlui-app` (all pass), then start the app: close with nothing running (exits promptly), and close with a terminal running `sleep 1000` (no prompt, exits within 6 s).
- [ ] **Step 9: Commit** `feat: unified bounded quit flow (task 08)`

---

### Task 4: Install and About dialogs

**Files:**
- Create: `crates/trlui-app/src/ui/modals/install_cli.rs`, `crates/trlui-app/src/ui/modals/about.rs`
- Modify: `crates/trlui-app/src/ui/modals/mod.rs`

**Interfaces:**
- Consumes: everything from `trlui_core::shell_command` (Task 2).
- Produces: `install_cli::open(state: Entity<AppState>, window: &mut Window, cx: &mut App)`, `about::open(window: &mut Window, cx: &mut App)`, and the pure `install_cli::notice(source: &CliSource) -> Option<String>`.

- [ ] **Step 1: Write the failing test**

```rust
#[test] fn notices() {
    assert_eq!(notice(&CliSource::Ready("/x".into())), None);
    assert_eq!(notice(&CliSource::Temporary("/x".into())).unwrap(),
        "Trlui is running from a temporary location. Copy Trlui.app to /Applications first, or the command will stop working when this copy is removed.");
    assert_eq!(notice(&CliSource::NotBundled).unwrap(),
        "This is a development build without a bundled trlui command. Run scripts/bundle-macos.sh and open Trlui.app to install it.");
}
```

- [ ] **Step 2: Run** `cargo test -p trlui-app notices`. Expected: compile error.
- [ ] **Step 3: Implement the installer** as an entity-backed dialog, following the pattern in `new_worktree.rs`.
  - Title `Install 'trlui' Shell Command`. Two radio choices: `~/.local/bin/trlui` (selected, "No admin rights needed") and `/usr/local/bin/trlui` ("Asks for an administrator password"). Buttons `Cancel` / `Install`.
  - Show `notice` in amber. `NotBundled` disables Install; `Temporary` only warns.
  - Install runs in `background_spawn` with the button disabled. User path: `install_symlink`. Admin path: `check_replaceable(ADMIN_LINK)`, then `/usr/bin/osascript -e <admin_osascript_arg>` via `smol::process`, then `admin_outcome`.
  - `Cancelled` returns to the choices with no message. Errors appear in the dialog in red. Success requires `verify_link` and shows `Installed. Open a new terminal and run trlui.`
  - For the user path, if the resolved toolchain `PATH` lacks `~/.local/bin`, success also shows `~/.local/bin is not on your PATH. Add this line to your shell profile:` with `PATH_SNIPPET` in the mono font and a **Copy** button. Await `wait_for_toolchain()` for the PATH; never judge from the process environment.
- [ ] **Step 4: Implement About:** title `Trlui`, body `Version <CARGO_PKG_VERSION>`, one `OK` button.
- [ ] **Step 5: Run** `cargo test -p trlui-app` and `cargo check -p trlui-app`. Expected: pass. "Never used" warnings for the two `open` functions are fine until Task 5.
- [ ] **Step 6: Commit** `feat: shell command installer and about dialogs (task 08)`

---

### Task 5: Actions, shortcuts, menu bar and platform helpers

**Files:**
- Create: `crates/trlui-app/src/actions.rs`, `crates/trlui-app/src/platform/{mod,macos,fallback}.rs`
- Modify: `main.rs`, `state/app_state.rs`, `state/registry.rs`, `ui/workspace.rs`, `ui/chat/{composer,mod,status_bar}.rs`, `ui/terminal/mod.rs`

**Interfaces:**
- Consumes: `request_quit` (Task 3), `install_cli::open`, `about::open` (Task 4).
- Produces:
```rust
// actions.rs
actions!(trlui, [NewSession, NewTerminal, ToggleSidebar, StopTurn, AddProject, CloseWindow, Quit, InstallCli, OpenConfigFolder, About, HideApp]);
pub fn shortcuts(macos: bool) -> Vec<(&'static str, Box<dyn Action>)>;
pub fn bind_keys(cx: &mut App);                                    // context None for every binding
pub fn register_global(state: Entity<AppState>, cx: &mut App);
// platform/mod.rs
pub fn install_menus(cx: &mut App);                                // no-op in fallback.rs
pub fn reveal_in_finder(path: &Path, cx: &App);                    // cx.reveal_path
pub fn open_config_folder(paths: &TrluiPaths, cx: &App);           // cx.open_with_system(paths.base())
// state/registry.rs
pub fn actionable_target(config: &Config, target: Option<&(ProjectId, WorktreeId)>, missing: impl Fn(&ProjectId, &WorktreeId) -> bool) -> Option<(ProjectId, WorktreeId)>;
// state/app_state.rs
pub fn actionable_target(&self) -> Option<(ProjectId, WorktreeId)>;
pub fn active_turn(&self) -> Option<SessionId>;                    // active view is a session that is Running/Waiting
```

| Action | macOS | Linux / Windows |
| :--- | :--- | :--- |
| NewSession / NewTerminal / ToggleSidebar | `cmd-n` / `cmd-t` / `cmd-b` | `ctrl-shift-n` / `ctrl-shift-t` / `ctrl-shift-b` |
| StopTurn | `cmd-.` | `ctrl-.` |
| CloseWindow / Quit | `cmd-w` / `cmd-q` | `ctrl-shift-w` / `ctrl-shift-q` |
| HideApp | `cmd-h` | — |

- [ ] **Step 1: Write the failing tests**

```rust
#[test] fn shortcuts_match_spec_on_macos() {
    let keys: Vec<_> = shortcuts(true).iter().map(|(k, _)| *k).collect();
    for k in ["cmd-n", "cmd-t", "cmd-b", "cmd-.", "cmd-w", "cmd-q"] { assert!(keys.contains(&k), "{k}"); }
}
#[test] fn shortcuts_are_unique_and_leave_terminal_control_keys_alone() {
    for mac in [true, false] {
        let mut keys: Vec<_> = shortcuts(mac).iter().map(|(k, _)| *k).collect();
        let n = keys.len(); keys.sort(); keys.dedup();
        assert_eq!(keys.len(), n);
        assert!(!keys.iter().any(|k| k.strip_prefix("ctrl-")
            .is_some_and(|r| r.len() == 1 && r.chars().all(|c| c.is_ascii_alphabetic()))));
    }
}
// registry.rs, using the existing config fixtures there
#[test] fn actionable_target_requires_known_present_worktree() {
    // None target -> None; unknown worktree id -> None; missing(..) == true -> None; otherwise Some(target).
}
```

- [ ] **Step 2: Run** `cargo test -p trlui-app shortcuts` and `cargo test -p trlui-app actionable`. Expected: compile errors.
- [ ] **Step 3: Implement `actions.rs`.** `register_global` handles Quit, CloseWindow, InstallCli, About, OpenConfigFolder and HideApp. Handlers that need the window go through `cx.defer`, then the `MainWindow` handle (see Findings). Quit and CloseWindow both call `request_quit`. Calls to `install_cli::open` / `about::open` are skipped while `window.has_active_dialog(cx)`.
- [ ] **Step 4: Register workspace actions on the `WorkspaceView` root element.**
  - Always: `ToggleSidebar` (via `set_sidebar_visible`), `AddProject` (via `add_project_via_picker`).
  - Only when `actionable_target()` is `Some`: `NewSession` (create, select, and request composer focus through `pending_composer_focus`) and `NewTerminal`.
  - Only when `active_turn()` is `Some`: `StopTurn`, calling `stop_turn` on that session.
  - Remove `StopTurn`, `bind_keys` and the `on_action` from `ui/chat`; the binding must now also work from sidebar focus.
  - Focus anchor: a zero-size child `div` with `track_focus(&self.focus)`, focused in `new()` and from `cx.on_focus_lost`. Do not put `track_focus` on the root element, or clicking the transcript would blur the composer.

  Dialogs render outside this element, so these shortcuts are inactive under a modal. That is intended.
- [ ] **Step 5: Support Edit-menu Copy and Paste in the terminal.** Move the Copy/Paste bodies of `on_key` into `copy_selection` and `paste_clipboard`, and add `on_action` handlers for `gpui_component::input::{Copy, Paste}` on the grid element. Off macOS both handlers must call `cx.propagate()`: `ctrl-c` is bound to `Copy` at the window root there, and swallowing it would break sending `ETX`.
- [ ] **Step 6: Build the menu bar in `platform/macos.rs`** with `cx.set_menus`, called after all `bind_keys` so key equivalents appear.
  - **Trlui:** `About Trlui`, separator, `Install 'trlui' Shell Command…`, `Open Config Folder`, separator, `Hide Trlui`, separator, `Quit Trlui`
  - **File:** `New Session`, `New Terminal`, `Add Project…`, separator, `Close Window`
  - **Edit:** `Undo`, `Redo`, separator, `Cut`, `Copy`, `Paste`, `Select All`, using `MenuItem::os_action` with the `gpui_component::input` actions
  - **View:** `Toggle Sidebar`
- [ ] **Step 7: Route both status bars through `platform::reveal_in_finder`.** If the worktree is Missing, push the toast `This worktree is missing on disk.` instead. Plain click still copies the path.
- [ ] **Step 8: Run** `cargo test -p trlui-app`, then check in the app: every shortcut from sidebar, composer and terminal focus, and right after launch before clicking anything; `Ctrl+C` in a terminal still interrupts; no action fires twice.
- [ ] **Step 9: Commit** `feat: global shortcuts, macos menu bar and platform helpers (task 08)`

---

### Task 6: Icon and `Trlui.app` bundle (macOS host)

**Files:**
- Create: `scripts/bundle-macos.sh` (executable), `scripts/make-icon.py`, `assets/icons/Trlui.png`, `assets/icons/Trlui.icns`
- Modify: `.gitignore`, `crates/trlui-app/Cargo.toml`

- [ ] **Step 1: Un-ignore the icons.** After the `Icon?` line in `.gitignore` add `!/assets/icons/`. Check: `git check-ignore assets/icons/Trlui.icns` prints nothing and exits 1.
- [ ] **Step 2: Create the icon.** `make-icon.py` (Pillow, a dev-only tool) draws a 1024×1024 transparent canvas with a centered 824×824 rounded square (radius 185, fill `#FFFFFF`, 8 px border `#E4E4E7`) and a `>_` glyph in `#4F46E5`, drawn as thick rounded lines rather than text so no font is needed. It saves both files. View the PNG at 1024 and 32 px, and run `iconutil -c iconset` on the `.icns` to confirm it is valid.
- [ ] **Step 3: Fix the bundle metadata.** Keep `name`, `identifier` and `icon`, delete `osx_minimum_system_version`, and add:

```toml
[package.metadata.bundle.osx]
minimum_system_version = "13.0"
```

- [ ] **Step 4: Write `scripts/bundle-macos.sh`**

```bash
#!/usr/bin/env bash
# Build, assemble and ad-hoc sign Trlui.app (Spec §12.1).
set -euo pipefail

[[ "$(uname -s)" == "Darwin" ]] || { echo "bundle-macos.sh must run on macOS" >&2; exit 1; }
cargo bundle --help >/dev/null 2>&1 || {
  echo "cargo-bundle is missing. Run: cargo install cargo-bundle --version '^0.12' --locked" >&2; exit 1; }

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
export CARGO_TARGET_DIR="$ROOT/target"
export MACOSX_DEPLOYMENT_TARGET=13.0
APP="$CARGO_TARGET_DIR/release/bundle/osx/Trlui.app"
PLIST="$APP/Contents/Info.plist"

cargo build --release -p trlui-app -p trlui-cli
# cargo-bundle resolves icon paths from the working directory.
(cd crates/trlui-app && cargo bundle --release)

# cargo-bundle names the executable after the bin target; the spec wants "Trlui".
mv "$APP/Contents/MacOS/trlui-app" "$APP/Contents/MacOS/Trlui"
/usr/libexec/PlistBuddy -c "Set :CFBundleExecutable Trlui" "$PLIST"

mkdir -p "$APP/Contents/Resources/bin"
cp "$CARGO_TARGET_DIR/release/trlui" "$APP/Contents/Resources/bin/trlui"
chmod +x "$APP/Contents/Resources/bin/trlui"

expect() {
  local got; got="$(/usr/libexec/PlistBuddy -c "Print :$1" "$PLIST")"
  [[ "$got" == "$2" ]] || { echo "Info.plist $1 is '$got', expected '$2'" >&2; exit 1; }
}
expect CFBundleIdentifier dev.trlui.Trlui
expect LSMinimumSystemVersion 13.0

codesign --force --deep -s - "$APP"
codesign --verify --deep --strict "$APP"

echo "Built $APP"
echo "Install: rm -rf /Applications/Trlui.app && cp -R \"$APP\" /Applications/"
```

- [ ] **Step 5: Verify on macOS.** Run `./scripts/bundle-macos.sh` twice; both exit 0. Then `"$APP/Contents/Resources/bin/trlui" --version` prints `trlui 0.1.0`, and `open "$APP"` shows the window, icon and menu bar.
- [ ] **Step 6: Commit** `feat: macos bundle script and app icon (task 08)`. Check with `git show --stat` that both icon files are in the commit.

---

### Task 7: Warning, platform and log audit

**Files:** the `trlui-app` files listed below, plus whatever macOS clippy reports.

- [ ] **Step 1: Clear the clippy baseline.** Tasks 3 and 5 should already use `set_sidebar_visible`, `stop_all_terminals` and `TermStopBudget::quit`. Fix the rest:
  - Delete unused code: `TerminalEvent` re-export (`state/mod.rs`), `ToolchainGate::state`, `AppState::{claude_available, set_active_view}`, `LiveProcess::kind` and `LiveKind`, `GridSnapshot::{cols, mode}`. Keep any that Tasks 3–5 started using.
  - Apply the lint suggestions: the collapsible `if`s (`head_watcher.rs`, `session_model.rs`), `mut self` and default-then-assign (`terminal_pty.rs`), `sort_by_key` (`attach_worktree.rs`).
  - `shape_and_paint` (`terminal/canvas.rs`, 9 arguments): group the paint inputs in a small struct. Do not add an `#[allow]`.
- [ ] **Step 2: Run** `cargo clippy --workspace --all-targets -- -D warnings` on Windows **and** macOS, plus `cargo clippy -p trlui-core -p trlui-cli --all-targets --target x86_64-unknown-linux-gnu -- -D warnings` where that target builds. Expected: exit 0. Report any platform you could not check.
- [ ] **Step 3: Audit logs.** Rotation is already covered by `rotation_keeps_three_files` with `MAX_LOG_BYTES` = 5 MB and `LOG_FILES` = 3. Run `rg -n 'tracing::' crates/*/src` and confirm no call logs prompt text, transcript content, tool input, raw Claude stdout, an `EnvMap` or clipboard data. Then use the app for one turn and read `~/.trlui/logs/trlui.log`. Fix anything found.
- [ ] **Step 4: Check Spec §14** item by item against the UI and menus. Expected: no non-goal has been added.
- [ ] **Step 5: Run** `cargo test --workspace`. Expected: all pass.
- [ ] **Step 6: Commit** `chore: clear warnings and audit platform guards (task 08)`

---

### Task 8: macOS acceptance and close-out

**Files:** `.tasks/08-shortcuts-quit-macos-packaging.md`, `.tasks/INDEX.md`

Run against `/Applications/Trlui.app`, not `cargo run`. Record each result. If something fails, fix it in its own commit and rerun the item.

- [ ] **Launch:** Spotlight launch; a Trlui terminal has the full login `PATH` (Homebrew, `~/.local/bin`, nvm/volta/mise). Dock click, `trlui` and a second launch focus the existing window. Disconnecting a monitor leaves the window on a visible display.
- [ ] **CLI installer:** install to `~/.local/bin`, then to `/usr/local/bin`; each works from a fresh terminal with Trlui running and with it closed. Cancelling the password prompt shows no error. With `~/.local/bin` off `PATH` the snippet appears and copies. A regular file at the target is refused and left intact. `trlui /path/to/worktree` attaches and focuses the composer.
- [ ] **Shortcuts and menus:** all six shortcuts from Sidebar, Chat and Terminal focus. With no target, or a Missing one, New Session and New Terminal are greyed out and the keys do nothing. Edit menu works in the composer; Copy and Paste work in the terminal. `Cmd`+click reveals the worktree; Open Config Folder opens `~/.trlui/`.
- [ ] **Concurrency:** several Claude sessions and terminals across worktrees, with no UI stalls.
- [ ] **Quit, normal:** with one Running and one Waiting session, each of `Cmd+Q`, `Cmd+W`, the red button and the menu prompts with the right count. Cancel, Esc and a backdrop click keep everything running and allow a later quit. A second `Cmd+Q` does not stack dialogs.
- [ ] **Quit, hard:** confirm quit with (a) Claude running a long `Bash` command, (b) a terminal running `trap '' HUP; while :; do sleep 1; done`, (c) a prompt sent under a second earlier, and (d) a running session archived a moment earlier. For each, the app exits within **6 s** (the log records elapsed time) and `ps -axo pid,pgid,command` shows no leftover `claude`, tool or shell process.
- [ ] **After quit:** `config.json` holds the last change, even one made under 500 ms before quitting; `trlui.sock` and `trlui.sockpath` are gone; relaunch works at once. (`trlui.lock` stays on disk by design; only the lock is released.)
- [ ] **Dock → Quit during a turn:** exits without a prompt (see Findings), config is saved, no `claude` process remains, and the session shows "Interrupted" on relaunch.
- [ ] **Close out:** run `cargo test --workspace` and clippy once more, tick the Definition of Done, set Task 08 to `Done` in `INDEX.md`, and commit `chore: complete task 08 acceptance (task 08)`.

---

## Coverage

| Requirement | Task |
| :--- | :---: |
| §7.6 shortcuts, menu bar, reveal, config folder (M5.1) | 5 (dialogs: 4) |
| §11.2 confirm, parallel stop, 6 s cap, flush, socket, lock (M5.2) | 1, 3 |
| §12.1 bundle, icon, signing (M5.3) | 6 |
| §12.2 installer, PATH hint, admin path (M5.4) | 2, 4 |
| M5.5 audit, §14 non-goals, acceptance suite | 7, 8 |
