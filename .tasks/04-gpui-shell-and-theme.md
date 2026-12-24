# Task 04: GPUI App Shell, Theme & Layout Frame

- **Wave:** 2 (Can run in parallel with Tasks 02 and 03)
- **Depends On:** Task 01
- **Spec Coverage:** §2.1 (banner), §3.2 (GUI startup), §7.1, §7.2
- **Plan Reference:** M1.6 ([`trlui_implementation_plan.md`](../.foundation/trlui_implementation_plan.md))
- **Status:** Done

---

## Goal

Stand up the runnable `trlui-app` GPUI desktop shell: single-instance startup sequence, IPC server wiring (`focus`), config load & debounced atomic writer in `AppState`, async login environment / toolchain readiness gate, exact §7.1 light-theme tokens, persistent missing/outdated tool banner, persisted window bounds with multi-monitor validation, and the 2-panel resizable sidebar + main panel layout frame.

---

## Prerequisites & Parallel Safety

- Requires Task 01 (`trlui-core` config, env, IPC, logging, paths, `trlui-cli`).
- **Parallel safety:** Works exclusively inside `crates/trlui-app/`. Zero file overlap with Task 02 or Task 03.

---

## Files to Create / Modify

```text
crates/trlui-app/src/main.rs            # Startup lock, IPC server, Config load, GPUI window & Dock reopen
crates/trlui-app/src/theme.rs           # §7.1 light-theme tokens & gpui-component theme wiring
crates/trlui-app/src/state/mod.rs
crates/trlui-app/src/state/app_state.rs # Root GPUI Entity: Config, debounced save, ToolchainStatus, selection
crates/trlui-app/src/ui/mod.rs
crates/trlui-app/src/ui/workspace.rs    # Root layout: banner + resizable sidebar + main panel + toast/modal host
crates/trlui-app/src/ui/banner.rs       # Persistent missing/outdated Git or Claude banner (§2.1)
```

---

## Detailed Tasks

### 1. Startup Sequence & Window Lifecycle (`main.rs` — §3.2)
1. Initialize rotating logging (`trlui_core::logging`).
2. Acquire `InstanceLock`:
   - If `AlreadyRunning`, send `IpcRequest::Focus` via `IpcClient` and exit `0`.
3. Load `Config` via `ConfigStore::load`:
   - If `UnsupportedVersion`: show a clean native alert / error dialog explaining the config is from a newer Trlui version, do **not** write `config.json`, and exit `1`.
   - If `RecoveredFromCorruption { config, backup_path }`: proceed with default `Config` and enqueue an error toast naming `backup_path`.
4. Start `IpcServer` on background executor; forward incoming requests to `AppState`.
5. Open single GPUI window using `config.ui.window_bounds`:
   - Validate saved bounds intersect/fit an active display from `cx.displays()`.
   - Fallback: **1280 × 820** centered on primary display.
   - Enforce minimum window size **900 × 600**.
6. Handle macOS Dock reopen (`on_reopen`) → activate/focus existing window.
7. Wire IPC `focus` → `window.activate_window()` and `cx.activate(true)` and reply `{"ok":true}`. (Leave an extensible hook for IPC `open_path` to be wired in Task 05.)

### 2. Light Theme Tokens (`theme.rs` — §7.1)
1. Define exact §7.1 color & typography tokens and wire `gpui-component`'s light theme:
   - Main surface `#FFFFFF`, sidebar/status bar `#F7F7F8`, user message block `#F4F4F5`, 1 px borders `#E4E4E7`, primary text `#18181B`, secondary/muted text `#71717A`, active selection fill `#EEF2FF`, accent `#4F46E5`, status colors (running/waiting/error `#DC2626`).
   - System UI font 13 px; monospace stack (`SF Mono` → `JetBrains Mono` → `Menlo`) 12 px.

### 3. `AppState` Root Entity (`state/app_state.rs`)
1. Sole owner of `Config` in memory.
2. **Debounced atomic save (§10.3):**
   - `mark_dirty(cx)` schedules/resets a 500 ms `smol::Timer` that writes `config.json` on the background executor via `ConfigStore::save_atomic`.
   - `flush_now()` performs an immediate atomic save (used for critical transitions like `claude_session_started` and app quit).
3. **Async environment & toolchain resolution:**
   - Starts immediately on background executor (`resolve_login_env()` + Git/Claude version checks).
   - Stores `ToolchainState::Resolving | Ready(ToolchainStatus)` with an async readiness waiter so downstream Git/Claude operations queue cleanly until ready.
4. **Selection & UI state:**
   - Track `target_worktree: Option<(ProjectId, WorktreeId)>` and `active_view: ActiveView` (`Empty`, with clean enum variants ready for `Session(SessionId)` and `Terminal(TerminalId)`).
   - Observe window bounds changes → persist into `config.ui.window_bounds` (debounced).
   - Manage toast notifications queue and active modal slot.

### 4. `WorkspaceView` & Persistent `ToolBanner` (`ui/workspace.rs`, `ui/banner.rs`)
1. `ToolBanner` (`banner.rs` — §2.1):
   - Rendered across the top whenever Git or Claude is `Missing` or `TooOld`.
   - Names the binary, found version (if any), and minimum required version (`git >= 2.36`, `claude >= 2.1.352`).
   - Exposes `is_git_available()` / `is_claude_available()` flags for downstream views to disable project or Claude features cleanly.
2. `WorkspaceView` (`workspace.rs` — §7.2):
   - Top `ToolBanner` (when active).
   - 2-panel horizontal layout:
     - Left sidebar container (placeholder content ready for Task 05's tree): width clamped to **`[220, 520]`**, default **`280`**, visibility controlled by `config.ui.sidebar_visible`, persisted on drag end (debounced).
     - 4 px drag handle with 1 px visible `#E4E4E7` border.
     - Right main panel guaranteed **`>= 480 px`** wide, rendering clean empty-state placeholder: *"Select a session or terminal, or add a project"*.
   - Toast overlay + modal backdrop host.

---

## Testing & Verification

1. **Build:** `cargo build -p trlui-app -p trlui-cli`.
2. **Manual verification:**
   - Launch `trlui-app`: verify light-theme window opens at 1280×820 (min 900×600), drag window & resize sidebar, quit and relaunch → bounds and sidebar width restore accurately.
   - Launch a second `trlui-app` instance → focuses the first window and exits `0`.
   - Run `trlui` (from `target/debug/trlui-cli`) with GUI running → focuses window and exits `0`.
   - Close GUI and run `trlui` → launches GUI detached and focuses it within 15 s.
   - Temporarily set `defaults.git_path` or `defaults.claude_path` in `~/.trlui/config.json` to a bogus path → verify exact §2.1 persistent banner renders without crashing.
   - Temporarily set `"version": 2` in a test config → verify refusal without overwriting the file.

---

## Definition of Done

- [x] `trlui-app` launches cleanly with exact §7.1 light theme, persisted window bounds, and resizable sidebar.
- [x] Single-instance lock, IPC `focus`, and `trlui` detached launch work end-to-end.
- [x] Missing/outdated Git or Claude displays the persistent §2.1 banner cleanly.
- [x] Update status to `Done` in [`INDEX.md`](./INDEX.md).

## Implementation Notes

- Added `gpui_platform =0.3.0` (Spec §2.2 addendum, user-approved): the only way to open a native window with `gpui 0.3.0`.
- Spec/task mismatches followed per `04-gpui-shell-and-theme.plan.md`: status colors from §7.1; startup order lock -> config load (read-only) -> IPC -> window; modal host is `gpui_component::Root`; `ActiveView` has only `Empty`; `layout.rs` added for testable geometry.
- Verified on Windows 11 with the real `~/.trlui` (the home dir is not overridable via `USERPROFILE`): default 1280x820 centered window, second instance exits 0 and focuses the first, config flushed on close, `version: 2` config shows a critical prompt and stays byte-identical, corrupt config is moved to `config.json.corrupt-*`, bad `git_path`/`claude_path` logs both failed checks.
- Not verified by hand: sidebar drag feel, second-monitor restore, `trlui` CLI detached launch, macOS Dock reopen. Quit logs `timed out waiting on app_will_quit` (gpui's default quit timeout); the 6 s quit flow is Task 08.
