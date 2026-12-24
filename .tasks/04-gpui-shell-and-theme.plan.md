# Task 04 — GPUI App Shell, Theme & Layout Frame: Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A runnable `trlui-app` GPUI window: single-instance startup, IPC `focus`, config load + debounced atomic writer owned by `AppState`, background toolchain gate, §7.1 light theme, §2.1 tool banner, persisted/validated window bounds, and the resizable sidebar + main panel frame.

**Architecture:** All decidable logic lives in small pure functions/structs with unit tests (`theme`, `layout`, `banner` copy, `ToolchainGate`, `SaveSequencer`); GPUI glue (`AppState` entity, `WorkspaceView`, `main.rs`) is thin and verified manually. Toasts and modals use `gpui-component`'s `Root` layers (`window.push_notification`, `window.open_dialog`), so `AppState` only queues toasts for the view to drain.

**Tech Stack:** Rust 1.100 / 2024, `gpui =0.3.0`, `gpui-component 1.1.0`, `smol 2`, `trlui-core`.

**Spec:** `.foundation/trlui_technical_specification.md` (Rev 2) §2.1, §3.2, §7.1, §7.2, §10.3; task file `.tasks/04-gpui-shell-and-theme.md`.

## Global Constraints

- Work only inside `crates/trlui-app/` (plus `Cargo.toml` workspace deps for Step 0 and `.tasks/INDEX.md` at the end).
- No `tokio`; async via GPUI executors + `smol` (`smol::Timer`, `smol::channel`).
- Only `AppState` writes `config.json`; writes go through `ConfigStore::save_atomic`; debounce 500 ms; `flush_now()` is immediate.
- Never write `config.json` when `ConfigStore::load` returns `UnsupportedVersion` or `Io`.
- Window: default **1280 × 820** centered on primary display; minimum **900 × 600**.
- Sidebar width clamp **[220, 520]**, default **280**; main panel **≥ 480 px**; handle **4 px** hit target, **1 px** `#E4E4E7` visible border.
- Theme tokens (§7.1, exact): surface `#FFFFFF`; sidebar/chrome `#F7F7F8`; border `#E4E4E7`; text `#18181B`; muted `#71717A`; selection bg `#EEF2FF`; selection indicator/accent `#4F46E5`; status idle `#A1A1AA`, running `#4F46E5`, waiting `#D97706`, error `#DC2626`; user message block `#F4F4F5` (§7.4); UI font system 13 px; mono `SF Mono` → `JetBrains Mono` → `Menlo` 12 px.
- Tool minimums: `git >= 2.36` (`trlui_core::env::MIN_GIT`), `claude >= 2.1.352` (`MIN_CLAUDE`).
- Empty-state copy, exact: `Select a session or terminal, or add a project`.
- One commit for the whole task at the end (project rule `.claude/rules/commit-after-done.md` overrides per-step commits).
- No new features beyond §14 non-goals (no settings UI, no dark mode).

## Spec / Task Mismatches (follow the spec)

1. **Status colors:** the task file lists only "running/waiting/error `#DC2626`". Spec §7.1 is idle `#A1A1AA` / running `#4F46E5` / waiting `#D97706` / error `#DC2626` → use the spec.
2. **Startup order:** spec §3.2 is lock → IPC → window → config. The window needs persisted bounds, and a v2 config must abort before anything else, so the order is **lock → config load (read only) → IPC → window**. No observable difference for IPC clients beyond a refused v2 start.
3. **Modal slot:** instead of a hand-rolled modal slot in `AppState`, the modal host is `gpui_component::Root`'s dialog layer (`window.open_dialog`). Task 05 opens its modals through it.
4. **`ActiveView`:** only `Empty` is added now; Tasks 06/07 add `Session(SessionId)` / `Terminal(TerminalId)` (no `TerminalId` type exists yet — YAGNI).
5. **Extra file:** `crates/trlui-app/src/layout.rs` (pure window/sidebar geometry) is added inside the crate so it can be unit-tested; it is within Task 04's file ownership.

## Review Focus

1. **Saved bounds on a now-disconnected/smaller monitor** → window must open on a connected display at the default size (not off-screen). Test: `restore_bounds_rejects_offscreen` / `restore_bounds_rejects_partially_offscreen`.
2. **Primary display smaller than 1280×820** (e.g. 1280×800 laptop) → default size shrinks to fit, never below 900×600. Test: `default_size_fits_small_display`.
3. **Hand-edited `ui.sidebar_width`** (NaN, negative, 5000) or a narrow window → displayed width always within `[220, 520]` and leaves ≥ 480 px for main panel when the window allows. Test: `sidebar_width_sanitizes_garbage`, `sidebar_width_respects_main_panel`.
4. **Overlapping saves** (debounced save in flight while `flush_now` runs, or two debounced writes) → no stale snapshot overwrites a newer one; writes never share `config.json.tmp` concurrently. Test: `sequencer_skips_stale_generation`.
5. **Downstream work queued before toolchain resolves** → every waiter registered before or after resolution receives the status exactly once. Test: `gate_wakes_early_and_late_waiters`.

---

## Step 0 (blocking decision): native platform crate

`gpui 0.3.0` contains only test platforms; its examples open windows via `gpui_platform::application()`. `gpui_platform 0.3.0` ("Selects the GPUI platform backend for the current target", zed-industries/gpui) is **not in Spec §2.2**, and `.claude/rules/architecture.md` forbids changing pins without an explicit request.

- [ ] **Get user approval** to add `gpui_platform = "=0.3.0"` to `[workspace.dependencies]` and `gpui_platform.workspace = true` to `crates/trlui-app/Cargo.toml`. Record it as a Spec §2.2 addendum note in the commit message. If refused, stop: there is no other way to open a native window with `gpui 0.3.0`.

---

### Task 1: Crate wiring + §7.1 theme

**Files:**
- Modify: `Cargo.toml` (workspace dep from Step 0), `crates/trlui-app/Cargo.toml`
- Create: `crates/trlui-app/src/theme.rs`, `crates/trlui-app/src/state/mod.rs`, `crates/trlui-app/src/ui/mod.rs`
- Modify: `crates/trlui-app/src/main.rs` (module declarations only for now)

**Interfaces:**
- Produces (`theme.rs`):
  - `pub mod tokens { pub const SURFACE: u32 = 0xFFFFFF; CHROME = 0xF7F7F8; BORDER = 0xE4E4E7; TEXT = 0x18181B; TEXT_MUTED = 0x71717A; SELECTION_BG = 0xEEF2FF; ACCENT = 0x4F46E5; USER_MESSAGE_BG = 0xF4F4F5; }` (all `pub const u32`)
  - `pub enum Status { Idle, Running, Waiting, Error }` with `pub const fn hex(self) -> u32` (`0xA1A1AA`, `0x4F46E5`, `0xD97706`, `0xDC2626`)
  - `pub fn color(hex: u32) -> gpui::Hsla` (via `gpui::rgb(hex).into()`)
  - `pub const UI_FONT_SIZE: f32 = 13.0; pub const MONO_FONT_SIZE: f32 = 12.0; pub const MONO_FONT_STACK: [&str; 3] = ["SF Mono", "JetBrains Mono", "Menlo"];`
  - `pub fn pick_mono_font(available: &[String]) -> &'static str` — first stack entry present in `available`, else `"Menlo"`.
  - `pub fn apply(cx: &mut gpui::App)` — call after `gpui_component::init(cx)`.

- [ ] **Step 1: Add deps to `crates/trlui-app/Cargo.toml`:** `gpui_platform.workspace = true`, `tracing.workspace = true`; dev-dep `tempfile.workspace = true`. Keep existing entries.

- [ ] **Step 2: Write failing tests in `theme.rs`**

```rust
#[test] fn tokens_match_spec() {
    assert_eq!(tokens::SURFACE, 0xFFFFFF); assert_eq!(tokens::CHROME, 0xF7F7F8);
    assert_eq!(tokens::BORDER, 0xE4E4E7); assert_eq!(tokens::TEXT, 0x18181B);
    assert_eq!(tokens::TEXT_MUTED, 0x71717A); assert_eq!(tokens::SELECTION_BG, 0xEEF2FF);
    assert_eq!(tokens::ACCENT, 0x4F46E5); assert_eq!(tokens::USER_MESSAGE_BG, 0xF4F4F5);
    assert_eq!(Status::Idle.hex(), 0xA1A1AA); assert_eq!(Status::Running.hex(), 0x4F46E5);
    assert_eq!(Status::Waiting.hex(), 0xD97706); assert_eq!(Status::Error.hex(), 0xDC2626);
}
#[test] fn mono_font_fallback_order() {
    let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
    assert_eq!(pick_mono_font(&s(&["Menlo", "SF Mono"])), "SF Mono");
    assert_eq!(pick_mono_font(&s(&["Menlo", "JetBrains Mono"])), "JetBrains Mono");
    assert_eq!(pick_mono_font(&s(&["Arial"])), "Menlo");
}
```

- [ ] **Step 3: Run** `cargo test -p trlui-app theme` → FAIL (items undefined).

- [ ] **Step 4: Implement `theme.rs`.** `apply`: `Theme::change(ThemeMode::Light, None, cx)`, then `Theme::global_mut(cx)` set `background=SURFACE`, `sidebar=CHROME`, `border=BORDER`, `foreground=TEXT`, `muted_foreground=TEXT_MUTED`, `list_active=SELECTION_BG`, `primary=ACCENT`, `danger=Status::Error`, `warning=Status::Waiting`, `font_size=px(13)`, `mono_font_size=px(12)`, `mono_font_family=pick_mono_font(&cx.text_system().all_font_names())`. Leave `font_family` as gpui-component's resolved system UI font. Add `mod theme; mod state; mod ui;` to `main.rs` (empty `state/mod.rs`, `ui/mod.rs` for now).

- [ ] **Step 5: Run** `cargo test -p trlui-app theme` → PASS; `cargo check -p trlui-app` → OK.

---

### Task 2: Window & sidebar geometry (`layout.rs`)

**Files:** Create `crates/trlui-app/src/layout.rs`; add `mod layout;` in `main.rs`.

**Interfaces:**
- Consumes: `trlui_core::config::WindowBounds { x: i32, y: i32, width: u32, height: u32 }`.
- Produces:
  - `pub const DEFAULT_WINDOW: (f32, f32) = (1280.0, 820.0); pub const MIN_WINDOW: (f32, f32) = (900.0, 600.0);`
  - `pub const SIDEBAR_MIN: f32 = 220.0; SIDEBAR_DEFAULT = 280.0; SIDEBAR_MAX = 520.0; MAIN_MIN = 480.0; HANDLE_HIT = 4.0; HANDLE_VISIBLE = 1.0;`
  - `pub fn restore_bounds(saved: Option<WindowBounds>, displays: &[Bounds<Pixels>]) -> Option<Bounds<Pixels>>` — `None` if no saved bounds or the (min-size-enlarged) rect is not fully contained in at least one display.
  - `pub fn default_size(primary: Size<Pixels>) -> Size<Pixels>` — `min(DEFAULT, primary)` per axis, floored at `MIN_WINDOW`.
  - `pub fn to_saved(b: Bounds<Pixels>) -> WindowBounds` — rounded.
  - `pub fn clamp_sidebar_width(requested: f32, window_width: f32) -> f32` — non-finite → `SIDEBAR_DEFAULT`; upper = `min(SIDEBAR_MAX, window_width - MAIN_MIN - HANDLE_VISIBLE)`; result = `requested.clamp(SIDEBAR_MIN, upper.max(SIDEBAR_MIN))`.

- [ ] **Step 1: Write failing tests** (`display(x,y,w,h)` helper builds `Bounds<Pixels>`):

```rust
#[test] fn restore_bounds_accepts_contained() { /* saved {100,100,1200,800} in display (0,0,1920,1080) → Some(same) */ }
#[test] fn restore_bounds_on_second_monitor() { /* saved {2000,100,1200,800}, displays [(0,0,1920,1080),(1920,0,2560,1440)] → Some */ }
#[test] fn restore_bounds_rejects_offscreen() { /* saved {5000,5000,1200,800} → None */ }
#[test] fn restore_bounds_rejects_partially_offscreen() { /* saved {1500,100,1200,800}, single 1920x1080 → None */ }
#[test] fn restore_bounds_enlarges_below_min() { /* saved {0,0,400,300} → Some with size 900x600 */ }
#[test] fn restore_bounds_none_without_saved_or_displays() { /* None saved → None; Some saved + [] displays → None */ }
#[test] fn default_size_fits_small_display() {
    assert_eq!(default_size(size(px(1920.), px(1080.))), size(px(1280.), px(820.)));
    assert_eq!(default_size(size(px(1280.), px(800.))), size(px(1280.), px(800.)));
    assert_eq!(default_size(size(px(800.), px(500.))), size(px(900.), px(600.)));
}
#[test] fn sidebar_width_respects_main_panel() {
    assert_eq!(clamp_sidebar_width(280., 1280.), 280.);
    assert_eq!(clamp_sidebar_width(600., 1280.), 520.);
    assert_eq!(clamp_sidebar_width(100., 1280.), 220.);
    assert_eq!(clamp_sidebar_width(500., 900.), 419.);
    assert_eq!(clamp_sidebar_width(500., 600.), 220.); // window narrower than min: sidebar min wins
}
#[test] fn sidebar_width_sanitizes_garbage() {
    assert_eq!(clamp_sidebar_width(f32::NAN, 1280.), 280.);
    assert_eq!(clamp_sidebar_width(-5., 1280.), 220.);
    assert_eq!(clamp_sidebar_width(f32::INFINITY, 1280.), 280.);
}
#[test] fn to_saved_rounds() { /* (10.4, 20.6, 1280.5, 819.5) → {10, 21, 1281, 820} — use f32::round */ }
```

- [ ] **Step 2: Run** `cargo test -p trlui-app layout` → FAIL.
- [ ] **Step 3: Implement** per Interfaces.
- [ ] **Step 4: Run** `cargo test -p trlui-app layout` → PASS.

---

### Task 3: Banner copy & `ToolBanner` element (`ui/banner.rs`)

**Files:** Create `crates/trlui-app/src/ui/banner.rs`; `pub mod banner;` in `ui/mod.rs`.

**Interfaces:**
- Consumes: `trlui_core::env::{ToolCheck, ToolchainStatus, MIN_GIT}`, `trlui_core::claude::hints::claude_tool_message(&ToolCheck) -> Option<String>`.
- Produces:
  - `pub fn git_tool_message(check: &ToolCheck) -> Option<String>`
  - `pub fn banner_messages(status: &ToolchainStatus) -> Vec<String>` — git line first, then claude line; empty when both `Ok`.
  - `pub fn is_available(check: &ToolCheck) -> bool` (`matches!(check, ToolCheck::Ok { .. })`)
  - `#[derive(IntoElement)] pub struct ToolBanner { messages: Vec<SharedString> }`, `pub fn new(messages: Vec<String>) -> Self`; `RenderOnce` renders nothing when empty, else a full-width banner using only §7.1 tokens: `tokens::CHROME` background, 1 px bottom `tokens::BORDER`, a 3 px left stripe in `Status::Error`, text `tokens::TEXT` 13 px, one line per message, `px_3 py_2`. Not dismissible (persistent per §2.1).

- [ ] **Step 1: Write failing tests** with exact copy:

```rust
#[test] fn git_missing_copy() {
    assert_eq!(git_tool_message(&ToolCheck::Missing).unwrap(),
        "`git` was not found. Git 2.36.0 or newer is required; project features are disabled.");
}
#[test] fn git_too_old_copy() {
    let c = ToolCheck::TooOld { path: "/usr/bin/git".into(), found: Version::new(2,35,1), minimum: MIN_GIT };
    assert_eq!(git_tool_message(&c).unwrap(),
        "`git` 2.35.1 is too old. Git 2.36.0 or newer is required; project features are disabled.");
}
#[test] fn banner_order_and_ok() {
    // both Ok → empty; git Missing + claude Missing → [git line, claude_tool_message(Missing)]
    // git Ok + claude TooOld(2.1.300) → ["`claude` 2.1.300 is too old. Claude Code 2.1.352 or newer is required for Claude sessions."]
}
#[test] fn availability() { assert!(is_available(&ok_check())); assert!(!is_available(&ToolCheck::Missing)); }
```

- [ ] **Step 2: Run** `cargo test -p trlui-app banner` → FAIL.
- [ ] **Step 3: Implement.** Copy mirrors `claude_tool_message` wording (core) so both lines read alike.
- [ ] **Step 4: Run** `cargo test -p trlui-app banner` → PASS.

---

### Task 4: `AppState` root entity (`state/app_state.rs`)

**Files:** Create `crates/trlui-app/src/state/app_state.rs`; `pub mod app_state; pub use app_state::*;` in `state/mod.rs`.

**Interfaces:**
- Consumes: `ConfigStore::save_atomic(&TrluiPaths, &Config) -> Result<(), ConfigSaveError>`, `env::{resolve_login_env, check_toolchain}`, `layout::{clamp_sidebar_width, SIDEBAR_MIN, SIDEBAR_MAX}`, `banner::is_available`, `ipc::IpcResponse`.
- Produces (used by Tasks 05–08):
  - `pub enum ToolchainState { Resolving, Ready(Arc<ToolchainStatus>) }`
  - `pub struct ToolchainGate` — `new()`, `state(&self) -> &ToolchainState`, `wait(&mut self) -> smol::channel::Receiver<Arc<ToolchainStatus>>` (already-resolved → receiver pre-filled), `resolve(&mut self, status: ToolchainStatus)` (stores, sends to and drops all waiters; a second call replaces the state and is a no-op for waiters).
  - `pub struct SaveSequencer` — `next(&mut self) -> u64` (monotonic generation), `should_write(&mut self, generation: u64) -> bool` (true and records iff `generation > last_written`). Shared as `Arc<Mutex<SaveSequencer>>`; the background write locks it for the whole check+write so writes never overlap.
  - `pub enum ActiveView { Empty }`
  - `pub enum ToastKind { Info, Error }`, `pub struct Toast { pub kind: ToastKind, pub message: SharedString }`
  - `pub struct AppState` with:
    - `pub fn new(paths: TrluiPaths, config: Config, cx: &mut Context<Self>) -> Self` — spawns toolchain resolution: `cx.background_spawn(async move { check_toolchain(resolve_login_env().await, &defaults).await })`, then `this.update(|s, cx| { s.toolchain.resolve(status); cx.notify() })`; logs each non-`Ok` check with `tracing::warn!`.
    - `pub fn config(&self) -> &Config`, `pub fn paths(&self) -> &TrluiPaths`
    - `pub fn update_config(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut Config))` → `f`, `mark_dirty`, `cx.notify()`
    - `pub fn mark_dirty(&mut self, cx: &mut Context<Self>)` — replaces `self.pending_save: Option<Task<()>>` (dropping cancels); new task: `smol::Timer::after(Duration::from_millis(500))`, then `write_snapshot`.
    - `pub fn flush_now(&mut self, cx: &mut Context<Self>) -> Task<Result<(), ConfigSaveError>>` — clears `pending_save`, writes the current snapshot immediately.
    - private `fn write_snapshot(&mut self, cx) -> Task<Result<(), ConfigSaveError>>` — takes `generation = seq.next()`, clones config + paths, `cx.background_spawn` { lock sequencer; if `should_write` → `save_atomic` }. On error: `tracing::error!` and `push_toast(Error, "Could not save ~/.trlui/config.json: {err}")` at most once until a later save succeeds.
    - `pub fn toolchain(&self) -> &ToolchainState`, `pub fn git_available(&self) -> bool`, `pub fn claude_available(&self) -> bool` (false while `Resolving`), `pub fn wait_for_toolchain(&mut self) -> impl Future<Output = Option<Arc<ToolchainStatus>>> + 'static` (`rx.recv().await.ok()`)
    - `pub fn target_worktree(&self) -> Option<&(ProjectId, WorktreeId)>`, `pub fn set_target_worktree(&mut self, t: Option<(ProjectId, WorktreeId)>, cx)`, `pub fn active_view(&self) -> &ActiveView`, `pub fn set_active_view(&mut self, v: ActiveView, cx)`
    - `pub fn push_toast(&mut self, kind: ToastKind, message: impl Into<SharedString>, cx)`, `pub fn take_toasts(&mut self) -> Vec<Toast>`
    - `pub fn set_window_bounds(&mut self, b: WindowBounds, cx)` — no-op if equal to current, else `update_config`.
    - `pub fn set_sidebar_width(&mut self, w: f32, cx)` — stores `w.clamp(SIDEBAR_MIN, SIDEBAR_MAX)` (window-relative clamping is render-only); no-op if unchanged.
    - `pub fn set_sidebar_visible(&mut self, v: bool, cx)` (used by Task 08 `Cmd+B`)
    - `pub fn handle_open_path(&mut self, path: String, cx) -> Task<IpcResponse>` — Task 05 hook; returns `IpcResponse::error("Opening paths is not supported yet")` now.

- [ ] **Step 1: Write failing pure tests** (no GPUI context needed):

```rust
#[test] fn gate_wakes_early_and_late_waiters() {
    let mut g = ToolchainGate::new();
    let early1 = g.wait(); let early2 = g.wait();
    assert!(matches!(g.state(), ToolchainState::Resolving));
    g.resolve(status_ok());
    let late = g.wait();
    smol::block_on(async {
        for rx in [early1, early2, late] { assert!(rx.recv().await.is_ok()); assert!(rx.recv().await.is_err()); }
    });
    assert!(matches!(g.state(), ToolchainState::Ready(_)));
}
#[test] fn sequencer_skips_stale_generation() {
    let mut s = SaveSequencer::default();
    let a = s.next(); let b = s.next();
    assert!(s.should_write(b)); assert!(!s.should_write(a)); assert!(!s.should_write(b));
    let c = s.next(); assert!(s.should_write(c));
}
```

- [ ] **Step 2: Run** `cargo test -p trlui-app app_state` → FAIL.
- [ ] **Step 3: Implement `ToolchainGate`, `SaveSequencer`, then `AppState`** per Interfaces.
- [ ] **Step 4: Run** `cargo test -p trlui-app app_state` → PASS; `cargo check -p trlui-app` → OK.

---

### Task 5: `WorkspaceView` (`ui/workspace.rs`)

**Files:** Create `crates/trlui-app/src/ui/workspace.rs`; `pub mod workspace;` in `ui/mod.rs`.

**Interfaces:**
- Consumes: `AppState` API (Task 4), `ToolBanner`/`banner_messages` (Task 3), `layout::*` (Task 2), `theme::{tokens, color}` (Task 1), `gpui_component::{WindowExt, notification::Notification}`.
- Produces: `pub struct WorkspaceView`, `pub fn new(app_state: Entity<AppState>, window: &mut Window, cx: &mut Context<Self>) -> Self`; `impl Render`. Task 05 replaces `render_sidebar_placeholder`; Tasks 06/07 replace `render_main_panel`'s `ActiveView` match arms.

- [ ] **Step 1: Implement `new`.**
  - `cx.observe_in(&app_state, window, |this, state, window, cx| { this.drain_toasts(&state, window, cx); cx.notify() })` stored in `_subscriptions`.
  - `cx.observe_window_bounds(window, |this, window, cx| ...)` → `app_state.set_window_bounds(layout::to_saved(window.window_bounds().get_bounds()), cx)` (`get_bounds` yields restore bounds when maximized/fullscreen).
  - Drain toasts once in `new` (the corrupt-config toast is queued before the window exists).
  - `drain_toasts`: each `Toast` → `window.push_notification(Notification::error(msg).autohide(false))` for `Error`, `Notification::info(msg)` for `Info`.
- [ ] **Step 2: Implement sidebar drag.** Private `struct DraggedSidebar;` (`impl Render` → `Empty`). State field `live_width: Option<f32>`.
  - Handle element (only when `sidebar_visible`): `div().w(px(HANDLE_VISIBLE)).h_full().bg(color(tokens::BORDER)).relative()` with an absolutely positioned child `w(px(HANDLE_HIT)).left(px(-1.5)).h_full().cursor_col_resize()` and `.on_drag(DraggedSidebar, |_, _, _, cx| cx.new(|_| DraggedSidebar))`.
  - Root container: `.on_drag_move::<DraggedSidebar>(|this, e, window, cx| { this.live_width = Some(clamp_sidebar_width(f32::from(e.event.position.x), f32::from(window.viewport_size().width))); cx.notify() })` and `.on_drop::<DraggedSidebar>(...)` / `.on_mouse_up(MouseButton::Left, ...)` that, if `live_width.take()` is `Some(w)`, calls `app_state.set_sidebar_width(w, cx)` (debounced persist on drag end only).
- [ ] **Step 3: Implement `render`.** `v_flex().size_full().bg(color(tokens::SURFACE)).text_color(color(tokens::TEXT)).text_size(px(UI_FONT_SIZE))`:
  1. `ToolBanner::new(banner_messages(status))` when `ToolchainState::Ready(status)`; nothing while `Resolving`.
  2. `h_flex().flex_1().min_h_0()`:
     - if `config.ui.sidebar_visible`: sidebar `div().w(px(clamp_sidebar_width(live_width.unwrap_or(config.ui.sidebar_width), viewport_w))).h_full().flex_none().bg(color(tokens::CHROME))` with an empty placeholder child, then the handle.
     - main panel `div().flex_1().min_w(px(MAIN_MIN)).h_full().bg(color(tokens::SURFACE))`; `ActiveView::Empty` → centered `text_color(color(tokens::TEXT_MUTED))` text `Select a session or terminal, or add a project`.
  - Toast and modal overlays are rendered by `gpui_component::Root` (Task 6 wraps this view in it).
- [ ] **Step 4: Run** `cargo check -p trlui-app` → OK, no warnings from new code.

---

### Task 6: Startup sequence & window lifecycle (`main.rs`)

**Files:** Modify `crates/trlui-app/src/main.rs`.

**Interfaces:**
- Consumes: `TrluiPaths::from_home`, `logging::init_logging`, `InstanceLock::try_acquire -> Result<LockOutcome, CoreError>`, `IpcClient::send(&paths, &IpcRequest::Focus)`, `ConfigStore::load -> Result<LoadOutcome, ConfigLoadError>`, `IpcServer::start(&paths, Sender<RequestEnvelope>)`, `AppState`, `WorkspaceView`, `theme::apply`, `layout::{restore_bounds, default_size, MIN_WINDOW}`.
- Produces: `struct MainWindow(AnyWindowHandle)` and `struct ProcessGuards { _lock: InstanceLock, server: Option<IpcServer> }`, both `impl Global`; `fn focus_main_window(cx: &mut App)` (used by IPC, Dock reopen, and later Task 05 `open_path`).

- [ ] **Step 1: Pre-GPUI phase (plain `fn main`).**
  1. `TrluiPaths::from_home()`; on error `eprintln!` and `std::process::exit(1)`.
  2. `init_logging(&paths)`; on error `eprintln!` warning and continue.
  3. `InstanceLock::try_acquire`: `Err` → log + exit `1`; `AlreadyRunning` → `smol::block_on(IpcClient::send(&paths, &IpcRequest::Focus))`, log outcome, exit `0` regardless; `Acquired(lock)` → keep.
  4. `let load = ConfigStore::load(&paths);` (read-only; never writes on `Err`).
- [ ] **Step 2: GPUI phase.** `let app = gpui_platform::application();` `app.on_reopen(|cx| focus_main_window(cx));` `app.run(move |cx| { ... })`:
  1. `gpui_component::init(cx); theme::apply(cx);`
  2. `match load`:
     - `Err(ConfigLoadError::UnsupportedVersion { found, supported })` → `show_fatal(cx, "Trlui can't open this configuration", &format!("~/.trlui/config.json is version {found}, but this version of Trlui supports version {supported}. Update Trlui to continue. The file was not changed."))`; return.
     - `Err(ConfigLoadError::Io { path, source })` → `show_fatal(cx, "Trlui can't read its configuration", &format!("{}: {source}", path.display()))`; return.
     - `Ok(Loaded(c))` → config `c`; `Ok(RecoveredFromCorruption { config, backup_path })` → config, and after `AppState` exists push `Error` toast `config.json was corrupt and was moved to {backup_path}. Trlui started with an empty configuration.`
  3. `let app_state = cx.new(|cx| AppState::new(paths.clone(), config, cx));`
  4. IPC: `let (tx, rx) = smol::channel::unbounded::<RequestEnvelope>(); let server = IpcServer::start(&paths, tx)` — on `Err(e)` log and push `Error` toast `The trlui command can't reach this window: {e}`; `cx.set_global(ProcessGuards { _lock: lock, server: server.ok() })`.
  5. Window: `displays = cx.displays().iter().map(|d| d.bounds()).collect::<Vec<_>>()`; `primary = cx.primary_display()`; `bounds = restore_bounds(saved, &displays).unwrap_or_else(|| Bounds::centered(primary.as_ref().map(|d| d.id()), default_size(primary size or DEFAULT_WINDOW), cx))`. `WindowOptions { window_bounds: Some(gpui::WindowBounds::Windowed(bounds)), window_min_size: Some(size(px(900.), px(600.))), titlebar: Some(TitlebarOptions { title: Some("Trlui".into()), ..Default::default() }), focus: true, show: true, ..Default::default() }`. `cx.open_window(opts, |window, cx| { let ws = cx.new(|cx| WorkspaceView::new(app_state.clone(), window, cx)); cx.new(|cx| gpui_component::Root::new(ws, window, cx)) })`; on error log + `std::process::exit(1)`; else `cx.set_global(MainWindow(handle.into()))`; `cx.activate(true)`.
  6. IPC loop: `cx.spawn(async move |cx| while let Ok((req, reply)) = rx.recv().await { let resp = match req { IpcRequest::Focus => { cx.update(focus_main_window).ok(); IpcResponse::ok() } IpcRequest::OpenPath { path } => { let t = app_state.update(cx, |s, cx| s.handle_open_path(path, cx)); let r = t.await; cx.update(focus_main_window).ok(); r } }; let _ = reply.send(resp).await; }).detach();` (adapt `.ok()`/`?` to gpui 0.3's `AsyncApp::update` return type).
  7. Quit: `cx.on_window_closed(|cx| if cx.windows().is_empty() { cx.quit() }).detach();` and `cx.on_app_quit(move |cx| { let flush = app_state.update(cx, |s, cx| s.flush_now(cx)); cx.try_global_mut... take ProcessGuards.server (drop removes socket); async move { let _ = flush.await; } }).detach();` (Task 08 replaces this with the 6 s quit flow.)
- [ ] **Step 3: `fn focus_main_window(cx: &mut App)`** — if `MainWindow` global exists: `handle.update(cx, |_, window, _| window.activate_window())`; then `cx.activate(true)`.
- [ ] **Step 4: `fn show_fatal(cx: &mut App, title: &str, detail: &str)`** — open a 480×200 non-resizable window with a plain view showing `title`/`detail`, then `window.prompt(PromptLevel::Critical, title, Some(detail), &["Quit"], cx)`; spawn awaiting the receiver, then `std::process::exit(1)` (nothing to flush: no `AppState` exists; drop of the lock happens on exit).
- [ ] **Step 5: Run** `cargo build -p trlui-app -p trlui-cli` → OK; `cargo test -p trlui-app` → all Task 1–4 tests PASS; `cargo test -p trlui-core -p trlui-cli` → still PASS.

---

### Task 7: Manual verification, index, commit

Use a scratch home where possible (`HOME`/`USERPROFILE` pointed at a temp dir) so the real `~/.trlui/` is untouched.

- [ ] **Step 1: Manual checks** (record each result in the task file's DoD):
  1. Launch `target/debug/trlui-app` → light window 1280×820 centered (or fitted on a smaller display), cannot shrink below 900×600, empty-state copy shown.
  2. Drag sidebar: stays within [220, 520] and main panel ≥ 480; quit; within ~1 s `config.json` has `ui.sidebar_width` and `ui.window_bounds`; relaunch → both restored.
  3. Move window to a second monitor, quit, disconnect monitor (or edit `window_bounds.x` to `10000`), relaunch → default centered window.
  4. Second `trlui-app` while running → first window focuses, second exits `0` (`echo $?`).
  5. `target/debug/trlui` (no args) while running → focuses, exit `0`. GUI closed → `trlui` launches GUI detached and returns within 15 s.
  6. Set `defaults.git_path` / `defaults.claude_path` to `/nope` → banner shows both exact lines; app does not crash.
  7. Set `"version": 2` → critical prompt, exit `1`, file byte-identical (`sha256sum` before/after).
  8. Write `{` into `config.json` → app starts empty, error toast names the `config.json.corrupt-*` backup.
  9. macOS: minimize the window, click the Dock icon → window activates (`on_reopen`). Closing the window quits and flushes config.
- [ ] **Step 2: Update** `.tasks/INDEX.md` row 04 → `[x]` / `Done`; check off DoD boxes in `.tasks/04-gpui-shell-and-theme.md` and set its Status to `Done`; note the four spec/task mismatches above and the `gpui_platform` addition under the task file.
- [ ] **Step 3: Commit** on the current branch:

```bash
git add Cargo.toml Cargo.lock crates/trlui-app .tasks/INDEX.md .tasks/04-gpui-shell-and-theme.md .tasks/04-gpui-shell-and-theme.plan.md
git commit -m "feat: gpui app shell with theme, window bounds, tool banner and resizable sidebar (task 04)"
```
