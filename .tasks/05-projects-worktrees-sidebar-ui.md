# Task 05: Projects, Worktrees UI, `HEAD` Watcher & Sidebar Tree

- **Wave:** 3 (Unblocks Wave 4 parallel Tasks 06 and 07)
- **Depends On:** Task 02 (`trlui-core::git`), Task 04 (`trlui-app` shell)
- **Spec Coverage:** §3.5 (`open_path`), §4.1–§4.4, §5.3–§5.6, §7.3
- **Plan Reference:** M2.2 (app), M2.3, M2.4 (watcher), M2.6 (modal), M2.7, M2.8 (modal), M2.9 ([`trlui_implementation_plan.md`](../.foundation/trlui_implementation_plan.md))
- **Status:** Done

---

## Goal

Connect `trlui-core::git` to `trlui-app` and build the complete project and worktree management experience: `AppState::open_path` + IPC `open_path`, Add/Remove Project, on-disk validation (`Missing` & `Prune`), live `HEAD` file watching via `notify` v9, New/Attach/Delete Worktree modals, reusable confirmation modals, and the full Left Sidebar Tree UI.

---

## Prerequisites

- Requires Task 02 (`GitEngine`, `OpenPath`, branch/worktree create & delete) and Task 04 (`AppState`, `WorkspaceView`, `Theme`, modal/toast host).

---

## Files to Create / Modify

```text
crates/trlui-app/src/state/app_state.rs           # Wire open_path, IPC open_path, project/worktree CRUD, validation
crates/trlui-app/src/state/head_watcher.rs        # notify v9 watcher on HEAD parent dirs (200 ms debounce)
crates/trlui-app/src/ui/workspace.rs              # Mount SidebarTree & worktree/confirm modals
crates/trlui-app/src/ui/sidebar/mod.rs            # Sidebar tree container, [+ Add Project], keyboard navigation
crates/trlui-app/src/ui/sidebar/project_row.rs    # Project header, inline rename, `+` and `⋯` menus
crates/trlui-app/src/ui/sidebar/worktree_row.rs   # Two-line worktree node, hover/selected/focused actions, Missing state
crates/trlui-app/src/ui/sidebar/item_row.rs       # Session row, Terminal row, collapsible Archived (N) group
crates/trlui-app/src/ui/modals/mod.rs
crates/trlui-app/src/ui/modals/new_worktree.rs    # Feature input, live preview, existing-branch, cancellable fetch
crates/trlui-app/src/ui/modals/attach_worktree.rs # nucleo-matcher fuzzy picker
crates/trlui-app/src/ui/modals/delete_worktree.rs # Stats, branch checkbox, locked double-confirm
crates/trlui-app/src/ui/modals/confirm.rs         # Reusable confirmation dialogs (Remove Project, etc.)
```

---

## Detailed Tasks

### 1. `AppState::open_path`, IPC `open_path`, Add/Remove Project & Validation (M2.2 app, M2.3)
1. **`AppState::open_path(target, create_session)`:**
   - Await env/Git readiness; abort with toast if Git unavailable.
   - Run `GitEngine::resolve_open_path(target)` on background executor.
   - Match existing project via `same_file::is_same_file(project.root_path, main_path)`. Create project if missing (`name = folder_name(main_path)`, main worktree with `is_main: true, created_by_trlui: false, owns_branch: false`).
   - If `matched_path` is a linked worktree not yet registered (`is_same_file`), attach it (`is_main: false, created_by_trlui: false, owns_branch: false`).
   - Expand project, select worktree, refresh live branch, register `HEAD` watcher.
   - If `create_session == true`: focus an existing non-archived empty session (`turns == 0` and no transcript records) on this worktree if present; otherwise create a new empty session record and select it.
2. **Wire IPC `open_path`:** invoke `open_path(path, true)`, reply `{"ok":true}` or `{"ok":false,"error":...}`, and activate/focus window on success.
3. **Add Project (§4.2):** `cx.prompt_for_paths` (directory, single select) → canonicalize → `open_path(path, false)`.
4. **Remove Project (§4.3):**
   - Collect live/running sessions and live terminals under the project; show confirmation modal listing them if any exist.
   - On confirm: stop all project processes in parallel (hook cleanly into session/terminal managers so Tasks 06 & 07 plug right in), delete `~/.trlui/sessions/<id>.jsonl` for all sessions (active + archived) in the project, stop `HEAD` watchers, remove project from `Config`, save. Never touch repository files.
5. **On-Disk Validation (§4.4):**
   - Run at startup (after env/Git ready) and on app activation.
   - If `project.root_path` does not exist → mark project `Missing` (only menu action: Remove Project from Trlui).
   - Else run `git -C <root_path> worktree list --porcelain -z` once per project. Mark any configured worktree `Missing` if `!wt.path.exists()` or it is absent / `prunable` in the list (matched via `is_same_file`).
   - Missing worktrees: greyed out with **Missing** label, prompt/terminal creation disabled, hover actions **Remove from Trlui** (delete transcripts + config entry) and **Prune** (`git -C <main> worktree prune`, then remove from Trlui).

### 2. Live Branch Names & `HEAD` File Watcher (M2.4)
1. Implement `HeadWatcherManager` (`state/head_watcher.rs`) using `notify` 9.0:
   - Resolve each worktree's `HEAD` path via `GitEngine::resolve_head_file_path`.
   - **Atomic-rename resilience:** watch the **parent directory** of `HEAD` (`RecursiveMode::NonRecursive`) and filter `notify::Event`s for paths whose filename equals `HEAD`.
   - Debounce events per worktree by **200 ms** on a background `smol` task, re-read `GitEngine::read_live_branch`, and emit an update to `AppState` only if changed.
   - Expose `AppState::refresh_branch(project_id, worktree_id)` for startup, app activation, and post-Claude-turn refresh (Task 06).

### 3. Worktree Modals (M2.6, M2.7, M2.8)
1. **New Worktree Modal (`modals/new_worktree.rs` — §5.3):**
   - Live input normalization (replace whitespace runs with `-`) and inline validation errors.
   - Live preview of `<user>/<feature-name>` and `<main>.worktrees/<feature-name>`.
   - Run pre-checks (`GitEngine`): display inline errors (`refs/heads/<user>` conflict, existing path), and if `refs/heads/<branch_name>` exists, present **Use existing branch** action.
   - During fetch: show spinner `"Fetching latest from <remote>…"` + working **Cancel** button that cancels the child `git fetch`.
   - On fetch failure/timeout: show stderr inline with **Use local `<default_branch>`** and **Cancel**.
   - On create success: register worktree in `AppState`, start `HEAD` watcher, select worktree, create empty session, focus composer.
2. **Attach Existing Worktree Modal (`modals/attach_worktree.rs` — §5.4):**
   - Run `worktree list --porcelain -z`, exclude index 0 (main), `prunable`, `bare`, and already-attached worktrees (`is_same_file`).
   - Fuzzy filter via `nucleo-matcher` 0.3.1 over branch (or `(detached at <short-sha>)`) + tilde-shortened path.
   - Keyboard navigation (Up/Down/Enter/Esc), muted tilde path, `🔒` badge with lock-reason tooltip for locked worktrees.
   - On select: attach (`created_by_trlui: false, owns_branch: false`), start `HEAD` watcher, select worktree.
3. **Delete Worktree Modal (`modals/delete_worktree.rs` — §5.5):**
   - Never openable for `is_main == true`.
   - Run `inspect_worktree_for_delete`: show full path, live branch/detached state, uncommitted change count, unpushed commit count, and running sessions/terminals count.
   - Branch checkbox `"Also delete branch <branch>"` (appending `" (N unpushed commits will be lost)"` when unpushed > 0), disabled & default state per `inspect_worktree_for_delete`.
   - On confirm: stop worktree processes → run `execute_worktree_delete`. If locked, show secondary confirmation (**Unlock and Delete**, displaying lock reason) and re-run with `force_unlock: true`. Surface any residual-directory or branch-delete warnings as toasts. Stop `HEAD` watcher, delete `~/.trlui/sessions/<id>.jsonl` for this worktree, remove from `Config`.

### 4. Complete Left Sidebar Tree UI (M2.9 — §7.3)
1. Top `[ + Add Project ]` button (disabled when Git unavailable).
2. **Project rows (`project_row.rs`):** in order added, expand/collapse chevron, display name (double-click or `⋯ → Rename Project` inline edit updating config `name` only), `+` menu (**New Worktree…**, **Attach Existing Worktree…**), `⋯` menu (**Rename Project**, **Remove Project from Trlui**). Missing project styling & restricted menu.
3. **Worktree rows (`worktree_row.rs`):** main first, then linked in attach order.
   - Two lines: Line 1 medium-weight live branch (or `(detached) <short-sha>`), Line 2 muted tilde-shortened path with full-path tooltip.
   - Hover / selected / keyboard-focused action icons: `+✦` (new session), `+>_` (new terminal), `🗑` (delete — hidden on `is_main`).
   - Missing worktree styling + **Remove from Trlui** and **Prune** hover actions.
4. **Child items (`item_row.rs`) in strict §7.3 order:**
   1. Active sessions (`archived == false`), sorted by `created_at` ascending: `✦`, title, status indicator slot, hover archive icon.
   2. Live terminals, sorted by creation time ascending: `>_`, title, greyed if exited, hover `×`.
   3. Collapsible `▸ Archived (N)` row (shown only when `N >= 1`, persisted in `worktree.show_archived`), showing archived sessions with **Unarchive** and **Delete Permanently** (with confirm modal).
5. **Selection semantics (§7.3):**
   - Clicking a session/terminal selects it as active main-panel view AND sets its parent worktree as target worktree.
   - Clicking a worktree node updates target worktree (for `+✦`/`+>_` and `Cmd+N`/`Cmd+T`) **without** changing the currently displayed main panel.

---

## Testing & Verification

1. **Build:** `cargo build -p trlui-app`.
2. **End-to-end manual verification against real local Git repos:**
   - Add Project via folder picker; rename project inline; verify `config.json` persists display name without touching disk.
   - Run `trlui /path/to/repo/subdir` and `trlui /path/to/linked-worktree` from terminal → registers/attaches project & worktree, selects it, creates/reuses empty session.
   - Run `git checkout -b live-test` in an external terminal inside the worktree → sidebar branch updates within ~200 ms.
   - Create New Worktree (verify live preview, `--no-track`, cancel during fetch, existing-branch option), Attach Existing Worktree (fuzzy search + locked `🔒` badge), and Delete Worktree (dirty/unpushed counts, branch checkbox rules, locked double-confirm).
   - Delete a linked worktree externally via `rm -rf` → focus app → verify **Missing** styling, **Prune**, and **Remove from Trlui**.
   - Remove Project from Trlui → verify transcripts & config removed while repo files remain untouched.

---

## Definition of Done

- [ ] `trlui <path>` CLI end-to-end registers/focuses project & worktree.
- [ ] Live `HEAD` watcher updates sidebar branches within ~200 ms on external `git checkout`.
- [ ] All worktree modals (New, Attach, Delete) and on-disk validation (`Missing` / `Prune`) work cleanly.
- [ ] Complete Left Sidebar Tree matches §7.3 ordering, actions, and selection semantics.
- [x] Update status to `Done` in [`INDEX.md`](./INDEX.md).
