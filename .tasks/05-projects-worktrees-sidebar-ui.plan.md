# Task 05 — Projects, Worktrees UI, `HEAD` Watcher & Sidebar Tree: Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Wire `trlui-core::git` into `trlui-app`: `AppState::open_path` (CLI/IPC + Add Project), Remove Project, on-disk validation (`Missing` / `Prune`), live branch names via a debounced `notify` `HEAD` watcher, the New / Attach / Delete Worktree modals, a reusable confirm modal, and the full §7.3 left sidebar tree.

**Architecture:** Every decision that does not need GPUI lives in pure, unit-tested functions: config mutations and selection reconciliation (`state/registry.rs`), validation (`registry::assess_project`), watcher event filtering + debounce (`state/head_watcher.rs`), sidebar row model / labels / keyboard focus (`ui/sidebar/mod.rs`), and modal view-models (preview, checkbox, fuzzy ranking). `AppState` stays the only owner of `Config`; it holds non-persisted runtime state (Git engine, live branches, health, expanded projects, watchers) and exposes thin methods the views call. Git work runs on `cx.background_spawn`; results are applied on the foreground. Modals are `gpui-component` dialogs (`window.open_dialog`) whose body is a small `Entity` view. Session/terminal process control is a hook surface (`ProcessScope`, `live_processes_in`, `stop_processes_in`, `terminals_for`, `session_status`) that returns empty/ready now and that Tasks 06/07 fill in.

**Tech Stack:** Rust 1.100 / edition 2024, `gpui =0.3.0`, `gpui-component 1.1.0` (dialogs, `input::{InputState, Input, InputEvent}`, `button`, `checkbox::Checkbox`, `menu::{DropdownMenu, PopupMenu}`, `spinner`, tooltips), `notify 9.0`, `nucleo-matcher 0.3.1`, `same-file 1.0.6`, `chrono 0.4`, `smol 2`, `trlui-core`.

**Spec:** `.foundation/trlui_technical_specification.md` (Rev 2) §3.5, §4.1–§4.4, §5.3–§5.6, §6.1 (session create/archive/delete only), §7.3, §11.1 (hook only); task file `.tasks/05-projects-worktrees-sidebar-ui.md`.

## Global Constraints

- Work only inside `crates/trlui-app/` (plus `.tasks/INDEX.md` at the end). No edits to `trlui-core`.
- No `tokio`. Async: GPUI executors + `smol` (`smol::Timer`, `smol::channel`, `smol::future::or`).
- Only `AppState` mutates `Config`; every mutation goes through `AppState::update_config` (debounced 500 ms atomic writer from Task 04).
- New crate deps are existing workspace pins only: add `same-file.workspace = true` and `chrono.workspace = true` to `crates/trlui-app/Cargo.toml`. No version changes.
- Path identity: compare directories with `registry::same_dir(a, b) = same_file::is_same_file(a, b).unwrap_or(false) || a == b` (mirrors core's private helper).
- Never remove the main worktree: no delete action/modal for `is_main == true`; `registry::remove_worktree` returns `RegistryError::MainWorktree` for it.
- Never delete outside `<main>.worktrees/`: residual-dir deletion is only via core's `execute_worktree_delete`. Remove Project / Remove from Trlui touch only `~/.trlui/sessions/<id>.jsonl` and `config.json`.
- Git commands only through `GitEngine` / `GitEngine::runner().exec(...)` (it already applies the login env and `GIT_TERMINAL_PROMPT=0`). Build the engine as `GitEngine::new(path, status.env.clone())` from `ToolCheck::Ok { path, .. }` of `status.git`.
- `HEAD` watcher: `notify` `RecommendedWatcher`, watch the **parent dir** of `resolve_head_file_path(wt)` with `RecursiveMode::NonRecursive`, filter events whose path file name `== "HEAD"` exactly, debounce **200 ms** per worktree.
- New session record (§6.1): `title = "New Session"`, `id = SessionId::new()`, `claude_session_id = ClaudeSessionId::new()`, `claude_session_started = false`, `title_is_custom = false`, `archived = false`, `created_at = updated_at = Utc::now()`, `stats = default`.
- New project (§4.1): `name = folder_name(main_path)`, `root_path = main_path`, one worktree `{ is_main: true, created_by_trlui: false, owns_branch: false }`. Attached linked worktree: `{ is_main: false, created_by_trlui: false, owns_branch: false }`. Created worktree: `created_by_trlui: true`, `owns_branch` from `CreatedWorktree`.
- Branch labels: worktree node `"(detached) <short-sha>"`; attach list `"(detached at <short-sha>)"` (short sha = first 7 chars of `WorktreeRecord::head`).
- Error copy that already exists in core `Display` is shown verbatim (`OpenPathError`, `PrecheckError`, `CreateWorktreeError`, `GitError::DefaultBranchUndetermined`, `DeleteError`).
- Canonicalize every incoming path with `std::fs::canonicalize`, then `registry::strip_verbatim` (drops a Windows `\\?\` prefix so Git and `shorten_tilde` see a normal path).
- Theme: rows use tokens from `crate::theme::tokens`; selected row `SELECTION_BG` + 2 px left `ACCENT` bar; muted text `TEXT_MUTED`; status dot color from `theme::Status::hex()`.
- One commit for the whole task at the end (`.claude/rules/commit-after-done.md`); stay on the current branch.

## Spec / Task Mismatches (follow the spec)

1. **Extra file** `crates/trlui-app/src/state/registry.rs` (pure config ops + validation) is added so the logic is unit-testable; it is inside Task 05's crate/state ownership (same precedent as Task 04's `layout.rs`).
2. **`ActiveView::Session(SessionId)`** is added now because §7.3 selection must show a session; the main panel renders a muted placeholder with the session title. Task 06 replaces the placeholder with `ChatView`. `ActiveView::Terminal` and `TerminalId` stay with Task 07; the sidebar reads terminals through `AppState::terminals_for` (empty now) using a local `TerminalRowId(u64)`.
3. **`+>_` / new terminal** is rendered and calls `AppState::new_terminal`, a documented no-op stub until Task 07. **Focus composer** after create is recorded as `pending_composer_focus: Option<SessionId>` for Task 06 to consume.
4. **Locked worktree delete:** `inspect_worktree_for_delete` already reports `locked`, so the second confirmation (**Unlock and Delete**, showing the reason) is shown *before* running `execute_worktree_delete` with `force_unlock: true`, rather than after a failed first attempt. Same user-visible guarantee, one fewer failing Git call.
5. **Remove from Trlui** on a Missing worktree goes through the confirm modal (it deletes transcripts — fail closed); spec doesn't forbid confirming.
6. **Project expand/collapse** state is in-memory only (default expanded). The spec persists only `show_archived`.
7. **New Worktree spinner:** fetch happens inside `create_worktree`, so the spinner covers fetch + `worktree add`. Label is `Fetching latest from <remote>…` when a fetch will run, else `Creating worktree…`.

## Review Focus

1. **Same repo opened through a different spelling** (symlink, `/private` alias, case change, subdir) → reuses the existing project/worktree, never duplicates it. Test: `apply_open_path_reuses_existing_project_via_identity` (Task 1).
2. **Project root folder deleted or renamed while Trlui was closed** → project shown Missing, no `git` run against it, only **Remove Project from Trlui** offered, no panic. Test: `assess_marks_project_missing_when_root_gone` (Task 2).
3. **Worktree dir still on disk but Git lists it `prunable` or not at all** (e.g. `.git/worktrees/<n>` deleted) → Missing. Test: `assess_marks_prunable_or_unlisted_worktree_missing` (Task 2).
4. **Git rewrites `HEAD` via `HEAD.lock` → rename, several times in a burst (rebase, checkout)** → exactly one branch refresh per worktree after 200 ms; `ORIG_HEAD`/`FETCH_HEAD` writes trigger nothing. Tests: `debounce_coalesces_burst_per_key`, `watcher_emits_once_after_atomic_rename_burst` (Task 3).
5. **Removing / deleting the project or worktree that holds the current selection or target** → main panel returns to `Empty` and target clears (no dangling ids). Test: `reconcile_selection_clears_removed` (Task 1).

---

### Task 1: Dependencies + pure registry (config mutations, sessions, selection)

**Files:**
- Modify: `crates/trlui-app/Cargo.toml` (add `same-file.workspace = true`, `chrono.workspace = true`)
- Create: `crates/trlui-app/src/state/registry.rs`
- Modify: `crates/trlui-app/src/state/mod.rs` (`pub mod registry;`), `crates/trlui-app/src/state/app_state.rs` (add `ActiveView::Session(SessionId)` only)

**Interfaces:**
- Consumes: `trlui_core::config::{Config, Project, Worktree, Session, SessionStats}`, `trlui_core::git::{OpenPathResolution, WorktreeRecord, CreatedWorktree}`, `trlui_core::ids::*`, `trlui_core::TrluiPaths::session_transcript_path`.
- Produces (all `pub` in `state::registry`):
  - `fn same_dir(a: &Path, b: &Path) -> bool`
  - `fn strip_verbatim(p: PathBuf) -> PathBuf` — strips leading `\\?\` (and turns `\\?\UNC\` into `\\`); identity elsewhere.
  - `fn folder_name(path: &Path) -> String` — last component lossy, else `path.display()`.
  - `fn normalize_project_name(raw: &str) -> Option<String>` — trimmed; `None` if empty.
  - `struct OpenPathOutcome { project_id: ProjectId, worktree_id: WorktreeId, project_created: bool, worktree_attached: bool }`
  - `fn apply_open_path(config: &mut Config, res: &OpenPathResolution, same: impl Fn(&Path, &Path) -> bool) -> OpenPathOutcome`
  - `fn new_empty_session(now: DateTime<Utc>) -> Session`
  - `fn reusable_empty_session(wt: &Worktree, has_transcript: impl Fn(&SessionId) -> bool) -> Option<SessionId>` — first non-archived session with `stats.turns == 0 && !has_transcript(id)`, by `created_at`.
  - `fn attach_worktree(project: &mut Project, path: PathBuf) -> WorktreeId` (appends)
  - `fn register_created_worktree(project: &mut Project, created: &CreatedWorktree) -> WorktreeId` (appends)
  - `enum RegistryError { NotFound, MainWorktree }` (`thiserror`)
  - `fn remove_project(config: &mut Config, id: &ProjectId) -> Option<Project>`
  - `fn remove_worktree(config: &mut Config, pid: &ProjectId, wid: &WorktreeId) -> Result<Worktree, RegistryError>`
  - `fn project_session_ids(p: &Project) -> Vec<SessionId>`; `fn worktree_session_ids(w: &Worktree) -> Vec<SessionId>` (active + archived)
  - `fn session_location(config: &Config, id: &SessionId) -> Option<(ProjectId, WorktreeId)>`
  - `fn find_project<'a>(config: &'a Config, id: &ProjectId) -> Option<&'a Project>` / `find_worktree(config, pid, wid) -> Option<&Worktree>` and `_mut` variants
  - `fn reconcile_selection(config: &Config, view: &ActiveView, target: Option<&(ProjectId, WorktreeId)>) -> (ActiveView, Option<(ProjectId, WorktreeId)>)`
  - `fn delete_transcripts(paths: &TrluiPaths, ids: &[SessionId]) -> Vec<String>` — `remove_file` each; `NotFound` ignored; other errors returned as warning strings.

- [ ] **Step 1: Write the failing tests** in `registry.rs` `#[cfg(test)] mod tests` (helpers: `res(main, matched, is_main)`, `proj(main)`, `eq = |a: &Path, b: &Path| a == b`):

```rust
#[test] fn apply_open_path_creates_project_with_main_worktree() {
    let mut c = Config::default();
    let o = apply_open_path(&mut c, &res("/r/hibob", "/r/hibob", true), eq);
    assert!(o.project_created && !o.worktree_attached);
    let p = &c.projects[0];
    assert_eq!(p.name, "hibob");
    assert_eq!(p.worktrees.len(), 1);
    let w = &p.worktrees[0];
    assert!(w.is_main && !w.created_by_trlui && !w.owns_branch);
    assert_eq!(o.worktree_id, w.id);
}
#[test] fn apply_open_path_attaches_linked_worktree_once() {
    let mut c = Config::default();
    let r = res("/r/hibob", "/r/hibob.worktrees/f", false);
    let a = apply_open_path(&mut c, &r, eq);
    let b = apply_open_path(&mut c, &r, eq);
    assert!(a.project_created && a.worktree_attached);
    assert!(!b.project_created && !b.worktree_attached);
    assert_eq!(a.worktree_id, b.worktree_id);
    let w = &c.projects[0].worktrees[1];
    assert!(!w.is_main && !w.created_by_trlui && !w.owns_branch);
}
#[test] fn apply_open_path_reuses_existing_project_via_identity() {
    // `same` says "/alias/hibob" and "/r/hibob" are one directory.
    let same = |a: &Path, b: &Path| a == b
        || (a.ends_with("hibob") && b.ends_with("hibob"));
    let mut c = Config::default();
    apply_open_path(&mut c, &res("/r/hibob", "/r/hibob", true), same);
    let o = apply_open_path(&mut c, &res("/alias/hibob", "/alias/hibob", true), same);
    assert!(!o.project_created);
    assert_eq!(c.projects.len(), 1);
}
#[cfg(unix)] #[test] fn same_dir_follows_symlink() { /* tempdir + std::os::unix::fs::symlink; assert same_dir(link, real) */ }
#[test] fn reusable_empty_session_skips_used_and_archived() {
    // s1 archived+empty, s2 turns=1, s3 has transcript, s4 empty → Some(s4)
}
#[test] fn new_empty_session_matches_spec() {
    let s = new_empty_session(now);
    assert_eq!(s.title, "New Session");
    assert!(!s.claude_session_started && !s.title_is_custom && !s.archived);
    assert_eq!(s.created_at, now); assert_eq!(s.updated_at, now);
}
#[test] fn remove_worktree_refuses_main() {
    assert!(matches!(remove_worktree(&mut c, &pid, &main_wid), Err(RegistryError::MainWorktree)));
}
#[test] fn reconcile_selection_clears_removed() {
    // view = Session(s in linked wt), target = (pid, linked wid); remove_worktree(linked)
    let (v, t) = reconcile_selection(&c, &view, target.as_ref());
    assert_eq!(v, ActiveView::Empty); assert_eq!(t, None);
    // unrelated selection survives unchanged
}
#[test] fn normalize_project_name_rejects_blank() {
    assert_eq!(normalize_project_name("  "), None);
    assert_eq!(normalize_project_name("  Hi Bob "), Some("Hi Bob".into()));
}
#[test] fn strip_verbatim_windows_prefix() {
    assert_eq!(strip_verbatim(r"\\?\C:\dev\x".into()), PathBuf::from(r"C:\dev\x"));
    assert_eq!(strip_verbatim(r"\\?\UNC\srv\s".into()), PathBuf::from(r"\\srv\s"));
    assert_eq!(strip_verbatim("/dev/x".into()), PathBuf::from("/dev/x"));
}
#[test] fn delete_transcripts_ignores_missing_files() {
    // TrluiPaths::from_base(tempdir); create one jsonl; delete [existing, missing] → no warnings, file gone
}
```

- [ ] **Step 2: Run** `cargo test -p trlui-app registry` — Expected: FAIL (module/functions missing).
- [ ] **Step 3: Implement** the Interfaces above. `apply_open_path` finds the project by `same(&p.root_path, &res.main_path)`; if absent pushes a new project (Global Constraints values). If `!res.is_main` and no worktree satisfies `same(&w.path, &res.matched_path)`, `attach_worktree`. If `res.is_main`, the worktree is the `is_main` entry (create it if a hand-edited config lost it). `reconcile_selection` keeps `ActiveView::Session(id)` only if `session_location` is `Some`, and keeps the target only if `find_worktree` is `Some`.
- [ ] **Step 4: Run** `cargo test -p trlui-app registry` — Expected: PASS.

---

### Task 2: Pure on-disk validation (§4.4)

**Files:**
- Modify: `crates/trlui-app/src/state/registry.rs`

**Interfaces:**
- Produces:
  - `#[derive(Debug, Clone, Default, PartialEq, Eq)] pub struct ProjectHealth { pub missing: bool, pub missing_worktrees: HashSet<WorktreeId> }`
  - `pub fn assess_project(project: &Project, root_exists: bool, listing: Option<&[WorktreeRecord]>, path_exists: impl Fn(&Path) -> bool, same: impl Fn(&Path, &Path) -> bool) -> ProjectHealth`
    - `!root_exists` → `missing = true`, `missing_worktrees` empty (caller must not run Git).
    - Else a worktree is missing if `!path_exists(&w.path)`, or (when `listing` is `Some`) no record with `!prunable` satisfies `same(&r.path, &w.path)`.
    - `listing == None` (git failed) → only the `path_exists` rule applies.

- [ ] **Step 1: Write the failing tests:**

```rust
#[test] fn assess_marks_project_missing_when_root_gone() {
    let h = assess_project(&p, false, None, |_| false, eq);
    assert!(h.missing); assert!(h.missing_worktrees.is_empty());
}
#[test] fn assess_marks_prunable_or_unlisted_worktree_missing() {
    // p: main + linked A + linked B; listing: main ok, A prunable, B absent; all paths exist
    let h = assess_project(&p, true, Some(&listing), |_| true, eq);
    assert!(!h.missing);
    assert_eq!(h.missing_worktrees, HashSet::from([a_id.clone(), b_id.clone()]));
}
#[test] fn assess_marks_deleted_dir_missing_even_if_listed() { /* path_exists false for A → A missing */ }
#[test] fn assess_without_listing_uses_existence_only() { /* listing None, all exist → healthy */ }
```

- [ ] **Step 2: Run** `cargo test -p trlui-app assess_` — Expected: FAIL.
- [ ] **Step 3: Implement** `ProjectHealth` and `assess_project`.
- [ ] **Step 4: Run** `cargo test -p trlui-app assess_` — Expected: PASS.

---

### Task 3: `HeadWatcherManager` + 200 ms debounce (§5.6)

**Files:**
- Create: `crates/trlui-app/src/state/head_watcher.rs`
- Modify: `crates/trlui-app/src/state/mod.rs` (`pub mod head_watcher;`)

**Interfaces:**
- Produces:
  - `pub type WatchKey = (ProjectId, WorktreeId);`
  - `pub const HEAD_DEBOUNCE: Duration = Duration::from_millis(200);`
  - `pub fn is_head_event(event: &notify::Event) -> bool` — true iff any `event.paths` has `file_name() == Some("HEAD")`. Ignore `EventKind::Access(_)`.
  - `pub struct HeadWatcherManager` with
    - `pub fn new() -> (Self, smol::channel::Receiver<WatchKey>)` — the receiver yields **raw** (undebounced) keys.
    - `pub fn watch(&mut self, key: WatchKey, head_file: &Path) -> notify::Result<()>` — one `RecommendedWatcher` per key, watching `head_file.parent()` `NonRecursive`; the callback does `if is_head_event(&ev) { tx.try_send(key.clone()) }`. Re-watching a key replaces its watcher.
    - `pub fn unwatch(&mut self, key: &WatchKey)`, `pub fn unwatch_project(&mut self, pid: &ProjectId)`, `pub fn is_watching(&self, key: &WatchKey) -> bool`
  - `pub async fn debounce_keys(raw: Receiver<WatchKey>, out: Sender<WatchKey>, window: Duration)` — per-key deadline `HashMap<WatchKey, Instant>`; each raw key resets its deadline to `now + window`; when the earliest deadline passes, send that key once. Wait with `smol::future::or(raw.recv(), Timer::at(earliest))`. Returns when `raw` closes and the map is drained.

- [ ] **Step 1: Write the failing tests:**

```rust
#[test] fn debounce_coalesces_burst_per_key() {
    smol::block_on(async {
        let (rtx, rrx) = smol::channel::unbounded();
        let (otx, orx) = smol::channel::unbounded();
        let task = smol::spawn(debounce_keys(rrx, otx, Duration::from_millis(200)));
        let t0 = Instant::now();
        for _ in 0..5 { rtx.send(key_a()).await.unwrap(); Timer::after(Duration::from_millis(30)).await; }
        rtx.send(key_b()).await.unwrap();
        let first = orx.recv().await.unwrap();
        let second = orx.recv().await.unwrap();
        assert!(t0.elapsed() >= Duration::from_millis(320)); // last A + 200 ms
        assert_eq!(HashSet::from([first, second]), HashSet::from([key_a(), key_b()]));
        drop(rtx); task.await;
        assert!(orx.try_recv().is_err());
    });
}
#[test] fn is_head_event_matches_exact_name_only() {
    // paths [".../HEAD"] → true; [".../ORIG_HEAD"], [".../HEAD.lock"], [".../FETCH_HEAD"] → false
}
#[test] fn watcher_emits_once_after_atomic_rename_burst() {
    // tempdir/HEAD exists; mgr.watch(key, dir/HEAD); spawn debounce_keys(raw, out, HEAD_DEBOUNCE)
    // 3× { write dir/HEAD.lock; fs::rename(HEAD.lock, HEAD) } with 20 ms gaps
    // assert out.recv() within 2 s == key; then no second key within 500 ms
    // then write dir/ORIG_HEAD → no key within 500 ms
}
```

- [ ] **Step 2: Run** `cargo test -p trlui-app head_watcher` — Expected: FAIL.
- [ ] **Step 3: Implement** the Interfaces above (`notify::recommended_watcher`, `Watcher::watch`).
- [ ] **Step 4: Run** `cargo test -p trlui-app head_watcher` — Expected: PASS (on macOS FSEvents and Windows both).

---

### Task 4: `AppState` wiring — engine, open_path/IPC, projects, worktrees, sessions, validation, branches, hooks

**Files:**
- Modify: `crates/trlui-app/src/state/app_state.rs`
- Modify: `crates/trlui-app/src/state/mod.rs` (re-export `ProcessScope`, `LiveProcess`, `TerminalSummary`, `TerminalRowId`)

**Interfaces:**
- Consumes: Task 1 `registry::*`, Task 2 `ProjectHealth`/`assess_project`, Task 3 `HeadWatcherManager`/`debounce_keys`/`HEAD_DEBOUNCE`, core `GitEngine` methods (`resolve_open_path`, `list_worktrees`, `read_live_branch`, `resolve_head_file_path`, `inspect_worktree_for_delete`, `execute_worktree_delete`, `resolve_base_remote`, `resolve_default_branch`, `runner().exec`).
- New runtime fields on `AppState`: `git: Option<GitEngine>`, `branches: HashMap<WorktreeId, LiveBranch>`, `health: HashMap<ProjectId, ProjectHealth>`, `expanded: HashSet<ProjectId>` (collapsed set stored inverted: `collapsed`), `watchers: HeadWatcherManager`, `pending_composer_focus: Option<SessionId>`, `_head_task: Task<()>`.
- Produces (hook types):
  - `pub enum ProcessScope { Project(ProjectId), Worktree(ProjectId, WorktreeId) }`
  - `pub enum LiveKind { Session, Terminal }`; `pub struct LiveProcess { pub kind: LiveKind, pub title: SharedString }`
  - `#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)] pub struct TerminalRowId(pub u64)`; `pub struct TerminalSummary { pub id: TerminalRowId, pub title: SharedString, pub exited: bool }`
- Produces (methods on `AppState`; views call only these):
  - `fn git(&self) -> Option<GitEngine>`
  - `fn open_path(&mut self, target: PathBuf, create_session: bool, cx) -> Task<Result<(), String>>`
  - `fn handle_open_path(&mut self, path: String, cx) -> Task<IpcResponse>` (replaces the Task 04 stub; `Ok` → `IpcResponse::ok()`, `Err(m)` → `IpcResponse::error(m)`; `main.rs` already focuses the window afterwards)
  - `fn add_project_via_picker(&mut self, cx)`
  - `fn rename_project(&mut self, id: &ProjectId, raw: &str, cx) -> bool`
  - `fn remove_project(&mut self, id: &ProjectId, cx) -> Task<()>`
  - `fn live_processes_in(&self, scope: &ProcessScope) -> Vec<LiveProcess>` — returns `vec![]` (Tasks 06/07)
  - `fn stop_processes_in(&mut self, scope: &ProcessScope, cx) -> Task<()>` — `Task::ready(())` (Tasks 06/07)
  - `fn terminals_for(&self, wid: &WorktreeId) -> Vec<TerminalSummary>` — `vec![]` (Task 07)
  - `fn session_status(&self, id: &SessionId) -> theme::Status` — `Status::Idle` (Task 06)
  - `fn new_terminal(&mut self, pid: &ProjectId, wid: &WorktreeId, cx)` — sets target only (Task 07)
  - `fn take_composer_focus_request(&mut self) -> Option<SessionId>`
  - `fn validate_all(&mut self, cx)`, `fn on_app_activated(&mut self, cx)`
  - `fn refresh_branch(&mut self, pid: &ProjectId, wid: &WorktreeId, cx)`; `fn branch(&self, wid: &WorktreeId) -> Option<&LiveBranch>`
  - `fn is_project_missing(&self, pid) -> bool`; `fn is_worktree_missing(&self, pid, wid) -> bool`
  - `fn is_expanded(&self, pid) -> bool`; `fn set_expanded(&mut self, pid, bool, cx)`
  - `fn new_session(&mut self, pid, wid, cx) -> Option<SessionId>` (refuses Missing worktree/project → `None`)
  - `fn select_session(&mut self, id: SessionId, cx)` (view = `Session(id)`, target = its worktree)
  - `fn archive_session`, `fn unarchive_session`, `fn delete_session_permanently(&mut self, id: &SessionId, cx)` (archive calls `stop_processes_in` hook first conceptually — Task 06 adds per-session stop; here just flags; delete removes transcript + entry, archived only)
  - `fn toggle_show_archived(&mut self, pid, wid, cx)`
  - `fn attach_worktree(&mut self, pid: &ProjectId, path: PathBuf, cx) -> Option<WorktreeId>` (selects as target, starts watcher, refreshes branch)
  - `fn register_created_worktree(&mut self, pid: &ProjectId, created: &CreatedWorktree, cx) -> WorktreeId` (+ watcher, branch, new session, select, `pending_composer_focus`)
  - `fn remove_worktree_from_trlui(&mut self, pid, wid, cx)` (Missing only; transcripts + entry)
  - `fn prune_and_remove(&mut self, pid, wid, cx) -> Task<()>` (`git -C <root> worktree prune` via `runner().exec(vec!["-C".into(), root.into(), "worktree".into(), "prune".into()], CmdKind::Local, None)`; error → toast, keep entry; ok → `remove_worktree_from_trlui`)
  - `fn delete_worktree(&mut self, pid, wid, delete_branch: Option<String>, force_unlock: bool, cx) -> Task<Result<(), String>>`
  - `fn resolve_delete_context(&self, pid) -> Option<(GitEngine, Project)>` helper used by modals

Behavior the implementer cannot infer:
- **Startup:** in the existing toolchain callback, after `toolchain.resolve`, call `self.on_toolchain_ready(cx)`: build `git` if `status.git` is `Ok`, then `validate_all` (which also refreshes branches and (re)registers watchers for every non-missing worktree). Spawn the head pipeline once in `new`: `cx.background_spawn(debounce_keys(raw_rx, out_tx, HEAD_DEBOUNCE))` + a foreground `cx.spawn` loop reading `out_rx` → `refresh_branch(pid, wid)`.
- **`open_path`:** `await wait_for_toolchain()`; no Git → error `"Git isn't available, so Trlui can't open <target>"`. Canonicalize (+ `strip_verbatim`); failure → `"<target>: <io error>"`. `resolve_open_path` on background; error → its `Display`. Foreground: `apply_open_path(&mut config, &res, registry::same_dir)` inside `update_config`; `set_expanded(pid, true)`; `set_target_worktree(Some((pid, wid)))`; `refresh_branch`; ensure watcher (async `resolve_head_file_path` → `watchers.watch`); clear Missing for that worktree only after the next `validate_all` (call it for that project). If `create_session`: `reusable_empty_session(wt, |id| paths.session_transcript_path(id).metadata().map(|m| m.len() > 0).unwrap_or(false))` → `select_session`, else `new_session` + `select_session`; set `pending_composer_focus`. Every error is also pushed as an `Error` toast. Concurrent callers are safe because the match/insert happens synchronously on the foreground after resolution.
- **`add_project_via_picker`:** `cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: None })`; first path → `open_path(path, false)`; cancel → nothing.
- **`remove_project`:** (confirmation is the view's job) `stop_processes_in(Project)` → `watchers.unwatch_project` → `delete_transcripts(project_session_ids)` (warnings → one `Info` toast) → `remove_project` in `update_config` → drop `health`/`branches` entries → `reconcile_selection`.
- **`delete_worktree`:** refuse `is_main` (`Err("The main worktree can't be deleted")`); `stop_processes_in(Worktree)`; resolve `base_remote`/`default_branch` (errors → `None`); `execute_worktree_delete(&DeleteRequest { main_path: &project.root_path, worktree_path: &wt.path, created_by_trlui: wt.created_by_trlui, delete_branch: delete_branch.as_deref(), default_branch, force_unlock })` on background. `Err(e)` → toast `e`, return `Err(e.to_string())`, config untouched. `Ok(outcome)` → each warning as `Info` toast; unwatch; `delete_transcripts(worktree_session_ids)`; `remove_worktree`; `reconcile_selection`.
- **`validate_all`:** for each project (background): `root_exists = root_path.exists()`; listing = `list_worktrees(root)` only if root exists (error → `None`, log warn). Foreground: store `assess_project(...)` result; `unwatch` keys now missing; for healthy worktrees ensure watcher + `refresh_branch`. `on_app_activated` = `validate_all`.
- **`refresh_branch`:** skip if no engine or worktree missing; background `read_live_branch`; on `Ok(b)` store and `cx.notify()` only if it differs; on error keep the old value.
- After every removal call `reconcile_selection` and apply both results.

- [ ] **Step 1:** Implement the fields, hook types and methods above; replace the `handle_open_path` stub.
- [ ] **Step 2: Run** `cargo check -p trlui-app` — Expected: no errors (new methods unused by UI yet may warn; add no `allow`s, they get used in Tasks 5–8).
- [ ] **Step 3: Run** `cargo test -p trlui-app` — Expected: all Task 1–3 and existing Task 04 tests PASS.

---

### Task 5: Sidebar tree — row model, rendering, keyboard, mount

**Files:**
- Create: `crates/trlui-app/src/ui/sidebar/mod.rs`, `ui/sidebar/project_row.rs`, `ui/sidebar/worktree_row.rs`, `ui/sidebar/item_row.rs`
- Modify: `crates/trlui-app/src/ui/mod.rs` (`pub mod sidebar; pub mod modals;`), `crates/trlui-app/src/ui/workspace.rs`

**Interfaces:**
- Consumes: Task 4 `AppState` methods; `theme::{tokens, color, Status}`; `TrluiPaths::shorten_tilde`.
- Produces (pure, in `sidebar/mod.rs`):
  - `#[derive(Clone, Debug, PartialEq, Eq, Hash)] pub enum RowKey { Project(ProjectId), Worktree(ProjectId, WorktreeId), Session(SessionId), Terminal(WorktreeId, TerminalRowId), Archived(ProjectId, WorktreeId), ArchivedSession(SessionId) }`
  - `pub fn ordered_worktrees(p: &Project) -> Vec<&Worktree>` — `is_main` first, then config order.
  - `pub fn active_sessions(w: &Worktree) -> Vec<&Session>` / `archived_sessions(w)` — by `created_at` ascending (stable).
  - `pub fn branch_label(b: Option<&LiveBranch>) -> String` — `Branch(n)` → `n`; `Detached(s)` → `"(detached) {s}"`; `None` → `"…"`.
  - `pub fn archived_label(n: usize) -> Option<String>` — `None` for 0, else `"Archived ({n})"`.
  - `pub fn visible_rows(config: &Config, is_expanded: impl Fn(&ProjectId) -> bool, project_missing: impl Fn(&ProjectId) -> bool, terminals: impl Fn(&WorktreeId) -> Vec<TerminalSummary>) -> Vec<RowKey>` — §7.3 order: project → (if expanded and not missing) worktrees → per worktree: active sessions, terminals, `Archived` row (if N ≥ 1) → archived sessions (if `show_archived`).
  - `pub fn move_focus(rows: &[RowKey], current: Option<&RowKey>, delta: isize) -> Option<RowKey>` — clamps at ends; `None` current → first row (delta > 0) or last (delta < 0); empty rows → `None`.
- Produces (views):
  - `pub struct SidebarView { app_state: Entity<AppState>, focus: FocusHandle, focused_row: Option<RowKey>, renaming: Option<(ProjectId, Entity<InputState>)> }` with `pub fn new(app_state, window, cx) -> Self`.
  - Actions `actions!(sidebar, [FocusPrev, FocusNext, ExpandRow, CollapseRow, ActivateRow])` bound in key context `"Sidebar"` to `up`/`down`/`right`/`left`/`enter`.

Behavior:
- Header `[ + Add Project ]` button → `add_project_via_picker`; disabled when `!git_available()`.
- **Project row:** chevron toggles `set_expanded`; name double-click or `⋯ → Rename Project` → inline `Input` (Enter/blur commits via `rename_project`, Esc cancels; blank keeps old name). `+` dropdown: **New Worktree…** (`modals::new_worktree::open`), **Attach Existing Worktree…** (`modals::attach_worktree::open`). `⋯` dropdown: **Rename Project**, **Remove Project from Trlui** (`modals::confirm::open_remove_project`). Missing project: muted name + `Missing` label, not expandable, `+` hidden, `⋯` has only **Remove Project from Trlui**.
- **Worktree row:** line 1 `branch_label` medium weight; line 2 `shorten_tilde(path)` muted with full-path tooltip. Icons `+✦` (`new_session` + `select_session`), `+>_` (`new_terminal`), `🗑` (`modals::delete_worktree::open`; never rendered when `is_main`) visible on hover (gpui `group` / `group_hover`), when it is the target worktree, or when `focused_row` is this row. Click → `set_target_worktree` only (main panel unchanged). Missing worktree: whole row muted + `Missing` label; icons replaced by **Remove from Trlui** (`modals::confirm::open_remove_missing_worktree`) and **Prune** (`prune_and_remove`); `+✦`/`+>_` absent.
- **Item rows:** session `✦ title` + status dot (`session_status(id).hex()`, glyphs `●`/`◉`/`◐`/`✕` per §6.2) + hover archive icon (`archive_session`); terminal `>_ title` (muted if `exited`) + hover `×` (no-op hook until Task 07); `▸/▾ Archived (N)` muted, click `toggle_show_archived`; archived session rows with **Unarchive** and **Delete Permanently** (`modals::confirm::open_delete_session`). Clicking a session → `select_session`. Selected row (active view / target worktree): `SELECTION_BG` + 2 px `ACCENT` left bar.
- Keyboard: `FocusNext/Prev` → `move_focus(&visible_rows(..), ..)`; `ExpandRow`/`CollapseRow` on a project row; `ActivateRow` = click semantics of that row.
- **Workspace:** replace `render_sidebar_placeholder` with the `SidebarView` entity created in `WorkspaceView::new`; add `cx.observe_window_activation(window, |this, window, cx| if window.is_window_active() { state.on_app_activated(cx) })`; main panel `ActiveView::Session(id)` → centered muted session title (Task 06 placeholder).

- [ ] **Step 1: Write the failing tests** in `sidebar/mod.rs`:

```rust
#[test] fn visible_rows_follow_spec_order() {
    // project P (expanded): main M (sessions s2 created later than s1, archived a1, show_archived=false),
    // linked L attached before... config order [L, M] on disk to prove main-first
    let rows = visible_rows(&c, |_| true, |_| false, |_| vec![]);
    assert_eq!(rows, vec![
        RowKey::Project(p), RowKey::Worktree(p, m), RowKey::Session(s1), RowKey::Session(s2),
        RowKey::Archived(p, m), RowKey::Worktree(p, l),
    ]);
}
#[test] fn visible_rows_terminals_after_sessions_and_archived_expanded() { /* terminals_for returns t1 → after sessions, before Archived; show_archived=true → ArchivedSession(a1) after Archived */ }
#[test] fn visible_rows_hide_children_of_collapsed_or_missing_project() { /* only RowKey::Project */ }
#[test] fn branch_label_formats() {
    assert_eq!(branch_label(Some(&LiveBranch::Detached("abc1234".into()))), "(detached) abc1234");
    assert_eq!(branch_label(Some(&LiveBranch::Branch("gregory-chris/x".into()))), "gregory-chris/x");
    assert_eq!(branch_label(None), "…");
}
#[test] fn archived_label_hidden_when_zero() { assert_eq!(archived_label(0), None); assert_eq!(archived_label(2).as_deref(), Some("Archived (2)")); }
#[test] fn move_focus_clamps_and_starts() {
    assert_eq!(move_focus(&rows, None, 1), Some(rows[0].clone()));
    assert_eq!(move_focus(&rows, Some(&rows[0]), -1), Some(rows[0].clone()));
    assert_eq!(move_focus(&rows, Some(rows.last().unwrap()), 1), rows.last().cloned());
    assert_eq!(move_focus(&[], None, 1), None);
}
```

- [ ] **Step 2: Run** `cargo test -p trlui-app sidebar` — Expected: FAIL.
- [ ] **Step 3: Implement** the pure functions, then the views and workspace mount (modal `open` functions referenced here are created in Tasks 6–8; stub their module files with empty `pub fn open(...)` bodies first so this task compiles).
- [ ] **Step 4: Run** `cargo test -p trlui-app sidebar` then `cargo check -p trlui-app` — Expected: PASS / no errors.

---

### Task 6: Confirm modal + Delete Worktree modal (§4.3, §5.5, §6.1 delete)

**Files:**
- Create: `crates/trlui-app/src/ui/modals/mod.rs`, `ui/modals/confirm.rs`, `ui/modals/delete_worktree.rs`

**Interfaces:**
- Consumes: Task 4 `live_processes_in`, `remove_project`, `delete_session_permanently`, `remove_worktree_from_trlui`, `delete_worktree`, `resolve_delete_context`; core `DeleteInspection`, `BranchDeleteState`, `LiveBranch`.
- Produces:
  - `confirm.rs`: `pub struct ConfirmSpec { pub title: SharedString, pub body: SharedString, pub items: Vec<SharedString>, pub confirm_label: SharedString, pub destructive: bool }`; `pub fn open_confirm(spec: ConfirmSpec, on_confirm: impl Fn(&mut Window, &mut App) + 'static, window: &mut Window, cx: &mut App)` (dialog via `WindowExt::open_dialog`; Cancel + danger-styled confirm button; confirm closes the dialog then runs `on_confirm`).
  - Wrappers: `open_remove_project(state, pid, window, cx)`, `open_remove_missing_worktree(state, pid, wid, window, cx)`, `open_delete_session(state, sid, window, cx)`, `open_unlock_and_delete(reason: Option<String>, on_confirm, window, cx)`.
  - `delete_worktree.rs`: `pub struct BranchCheckbox { pub label: String, pub enabled: bool, pub checked: bool }`; `pub fn branch_checkbox(insp: &DeleteInspection) -> BranchCheckbox`; `pub fn open(state, pid, wid, window, cx)` (returns early if the worktree `is_main`).

Copy (exact):
- Remove Project: title `Remove <name> from Trlui?`; body `Trlui will stop everything running in this project, delete its session transcripts, and forget it. Files in the repository are not touched.`; when `live_processes_in(Project)` non-empty, items heading `These will be stopped:` + one item per process title; confirm `Remove Project`.
- Remove missing worktree: title `Remove this worktree from Trlui?`; body `Its sessions and their transcripts will be deleted. Nothing on disk outside ~/.trlui is changed.`; confirm `Remove from Trlui`.
- Delete Permanently: title `Delete “<title>” permanently?`; body `The Trlui transcript is deleted. Claude Code's own history in ~/.claude is kept.`; confirm `Delete Permanently`.
- Unlock: title `This worktree is locked`; body `Lock reason: <reason>` or `No lock reason was given.`; confirm `Unlock and Delete`.
- Delete Worktree modal: title `Delete worktree?`; lines: full path; `Branch: <branch_label>`; `<n> uncommitted changes`; `<n> unpushed commits`; `<n> running sessions and terminals`; warning `The folder, its uncommitted changes, and the sessions and terminals under it will be removed.`; checkbox per `branch_checkbox`; confirm `Delete Worktree`.

`branch_checkbox` rules: label `Also delete branch <b>` + ` (N unpushed commits will be lost)` when `unpushed_commits > 0`; detached → label `Also delete branch`, disabled, unchecked; `Enabled { default_checked }` → enabled, `checked = default_checked`; `DisabledDefaultBranch` / `DisabledCheckedOutElsewhere` → disabled, unchecked.

Flow: `open` shows a dialog with a spinner (`Checking worktree…`) while `inspect_worktree_for_delete(&project.root_path, &wt, default_branch)` runs on background (`default_branch` from `resolve_base_remote` + `resolve_default_branch(.., None)`, errors → `None`); inspection error → inline error text + Close. Confirm → if `insp.locked.is_some()` → `open_unlock_and_delete(reason, ...)` → `delete_worktree(pid, wid, branch_if_checked, true, cx)`; else `delete_worktree(.., false, cx)`. While running, buttons disabled; on `Err` show it inline (toast already pushed) and keep the dialog; on `Ok` close.

- [ ] **Step 1: Write the failing tests** in `delete_worktree.rs`:

```rust
#[test] fn checkbox_owned_branch_with_unpushed() {
    let c = branch_checkbox(&insp(LiveBranch::Branch("u/f".into()), 3, BranchDeleteState::Enabled { default_checked: true }));
    assert_eq!(c.label, "Also delete branch u/f (3 unpushed commits will be lost)");
    assert!(c.enabled && c.checked);
}
#[test] fn checkbox_not_owned_unchecked() { /* Enabled{default_checked:false}, 0 unpushed → "Also delete branch u/f", enabled, !checked */ }
#[test] fn checkbox_default_branch_disabled() { /* DisabledDefaultBranch → !enabled && !checked */ }
#[test] fn checkbox_detached_disabled() { /* Detached("abc1234"), DisabledDetached → label "Also delete branch", !enabled */ }
```

- [ ] **Step 2: Run** `cargo test -p trlui-app delete_worktree` — Expected: FAIL.
- [ ] **Step 3: Implement** `confirm.rs`, `delete_worktree.rs`, `modals/mod.rs` (`pub mod confirm; pub mod delete_worktree; pub mod new_worktree; pub mod attach_worktree;`).
- [ ] **Step 4: Run** `cargo test -p trlui-app delete_worktree` and `cargo check -p trlui-app` — Expected: PASS / no errors.

---

### Task 7: New Worktree modal (§5.3)

**Files:**
- Create: `crates/trlui-app/src/ui/modals/new_worktree.rs`

**Interfaces:**
- Consumes: core `normalize_feature_name`, `worktree_create::plan_worktree` (pub fn in `trlui_core::git::worktree_create`), `GitEngine::{resolve_user_prefix, resolve_base_remote, resolve_default_branch, precheck_create_worktree, create_worktree}`, `CreateWorktreeRequest`, `CreateWorktreeError`, `cancel_pair`; Task 4 `register_created_worktree`, `config().defaults`.
- Produces:
  - `pub fn preview(main: &Path, user: &str, raw: &str, shorten: impl Fn(&Path) -> String) -> Result<(String, String), String>` — `(branch_name, tilde worktree_path)` from `plan_worktree`; `Err(e.to_string())` for invalid names; empty `raw` → `Err(String::new())` (no error shown).
  - `pub fn progress_label(remote: Option<&str>, use_existing: bool, use_local: bool) -> String` — `"Fetching latest from {remote}…"` when `remote.is_some() && !use_existing && !use_local`, else `"Creating worktree…"`.
  - `enum Phase { Loading, Editing, Working { label: String, cancel: CancelHandle }, FetchFailed { remote: String, stderr: String } }` and `enum Check { Idle, Invalid(String), Checking, Ready { branch_exists: bool }, Failed(String) }`
  - `pub struct NewWorktreeModal { app_state, project_id, main_path: PathBuf, input: Entity<InputState>, user: Option<String>, base_remote: Option<String>, default_branch: Option<Result<String, String>>, phase: Phase, check: Check, inline_error: Option<String>, _check_task: Option<Task<()>>, _work_task: Option<Task<()>> }`
  - `pub fn open(state: Entity<AppState>, pid: ProjectId, window, cx)`

Behavior:
- On open (`Phase::Loading`, spinner `Preparing…`): background `resolve_user_prefix(&defaults, root)`, `resolve_base_remote(&project)`, `resolve_default_branch(&project, remote, Some(&token))` (cancel token tied to the modal). Default-branch error → inline error (verbatim `Display`), Create disabled.
- On `InputEvent::Change`: `normalize_feature_name(value)`; if it differs, `input.set_value(normalized)`. Show `preview` result live (`<user>/<feature>` and `<main>.worktrees/<feature>` lines, or the validation error). If valid, replace `_check_task` with a 150 ms-delayed background `precheck_create_worktree(main, user, feature)`; ignore results for stale input text. `PrecheckError` → `Check::Failed(e.to_string())`.
- Buttons: `Create Worktree` enabled iff `Check::Ready { branch_exists: false }` and default branch `Ok`; when `branch_exists`, show inline `Branch <b> already exists.` + **Use existing branch** (create with `use_existing_branch: true`). Enter in the input = primary enabled action.
- Create: `Phase::Working { label: progress_label(..), cancel }`; background `create_worktree(&req, Some(&token))`. Results: `Ok(created)` → `register_created_worktree(pid, &created, cx)` then close dialog. `FetchFailed { remote, stderr }` → `Phase::FetchFailed` showing `stderr` (mono, muted) with **Use local `<default_branch>`** (re-run with `use_local_base: true`) and **Cancel** (close). `Cancelled` → back to `Editing`. Other errors → `Editing` + `inline_error = e.to_string()`.
- **Cancel** while working → `cancel.cancel()` (stays open, returns to `Editing` when the task reports `Cancelled`). `impl Drop for NewWorktreeModal` cancels any live handle so closing the dialog (Esc) kills the child `git fetch`.

- [ ] **Step 1: Write the failing tests:**

```rust
#[test] fn preview_shows_branch_and_tilde_path() {
    let (b, p) = preview(Path::new("/home/g/dev/hibob"), "gregory-chris", "my feature", |p| p.display().to_string().replace("/home/g", "~")).unwrap();
    assert_eq!(b, "gregory-chris/my-feature");
    assert_eq!(p, "~/dev/hibob.worktrees/my-feature");
}
#[test] fn preview_rejects_invalid_names() {
    assert!(preview(main, "u", "a/b", id).is_err());
    assert!(preview(main, "u", "x.lock", id).is_err());
    assert_eq!(preview(main, "u", "", id), Err(String::new()));
}
#[test] fn progress_label_cases() {
    assert_eq!(progress_label(Some("origin"), false, false), "Fetching latest from origin…");
    assert_eq!(progress_label(Some("origin"), true, false), "Creating worktree…");
    assert_eq!(progress_label(Some("origin"), false, true), "Creating worktree…");
    assert_eq!(progress_label(None, false, false), "Creating worktree…");
}
```

- [ ] **Step 2: Run** `cargo test -p trlui-app new_worktree` — Expected: FAIL.
- [ ] **Step 3: Implement** the modal.
- [ ] **Step 4: Run** `cargo test -p trlui-app new_worktree` and `cargo check -p trlui-app` — Expected: PASS / no errors.

---

### Task 8: Attach Existing Worktree modal (§5.4)

**Files:**
- Create: `crates/trlui-app/src/ui/modals/attach_worktree.rs`

**Interfaces:**
- Consumes: `GitEngine::list_worktrees`, `WorktreeRecord`, `registry::same_dir`, Task 4 `attach_worktree`, `TrluiPaths::shorten_tilde`.
- Produces:
  - `#[derive(Debug, Clone, PartialEq)] pub struct AttachCandidate { pub path: PathBuf, pub label: String, pub tilde: String, pub locked: Option<Option<String>> }` (`locked = Some(reason)` when `record.locked`)
  - `pub fn candidates(records: &[WorktreeRecord], project: &Project, same: impl Fn(&Path, &Path) -> bool, shorten: impl Fn(&Path) -> String) -> Vec<AttachCandidate>` — skip index 0, `prunable`, `bare`, and records already in `project.worktrees`; label = `branch_short()` or `"(detached at <first 7 of head>)"`.
  - `pub fn rank(query: &str, cands: &[AttachCandidate]) -> Vec<usize>` — empty/whitespace query → `0..n` in order; else `nucleo_matcher::pattern::Pattern::parse(query, CaseMatching::Smart, Normalization::Smart)` scored against haystack `"{label} {tilde}"` with `Matcher::new(Config::DEFAULT.match_paths())`, drop non-matches, sort by score desc (stable on ties).
  - `pub struct AttachWorktreeModal { app_state, project_id, input: Entity<InputState>, all: Vec<AttachCandidate>, shown: Vec<usize>, cursor: usize, error: Option<String> }`; `pub fn open(state, pid, window, cx)`.

Behavior: load on background (spinner `Loading worktrees…`; error → inline verbatim). Empty → `No other worktrees to attach.` Each row: label (medium), muted tilde path, `🔒` with tooltip = lock reason (or `Locked`). Input `Change` → `shown = rank(..)`, `cursor = 0`. Up/Down move `cursor` (clamped), Enter or click → `attach_worktree(pid, cand.path.clone(), cx)` then close; Esc closes (dialog default).

- [ ] **Step 1: Write the failing tests:**

```rust
#[test] fn candidates_exclude_main_prunable_bare_attached() {
    // records: [main, A(branch u/a), B(prunable), C(bare), D(already attached), E(detached head "abcdef123..."), F(locked "usb")]
    let c = candidates(&recs, &project, eq, |p| p.display().to_string());
    assert_eq!(c.iter().map(|c| c.label.as_str()).collect::<Vec<_>>(), ["u/a", "(detached at abcdef1)", "u/f"]);
    assert_eq!(c[2].locked, Some(Some("usb".into())));
}
#[test] fn rank_empty_query_keeps_order() { assert_eq!(rank("  ", &c), vec![0, 1, 2]); }
#[test] fn rank_filters_and_orders() {
    // labels ["gregory/login-page", "gregory/logout", "fix-billing"]
    assert_eq!(rank("bill", &c), vec![2]);
    assert_eq!(rank("logout", &c)[0], 1);
}
```

- [ ] **Step 2: Run** `cargo test -p trlui-app attach_worktree` — Expected: FAIL.
- [ ] **Step 3: Implement** the modal.
- [ ] **Step 4: Run** `cargo test -p trlui-app attach_worktree` and `cargo build -p trlui-app` — Expected: PASS / build succeeds with no warnings from new code.

---

### Task 9: End-to-end verification, index update, commit

**Files:**
- Modify: `.tasks/INDEX.md` (row 05 → `[x]`, `Done`), `.tasks/05-projects-worktrees-sidebar-ui.md` (status `Done`, check DoD boxes)

- [ ] **Step 1:** Set row 05 to `In Progress` in `.tasks/INDEX.md` (do this at the very start of execution; listed here for completeness).
- [ ] **Step 2: Run** `cargo test -p trlui-app` and `cargo build -p trlui-app` — Expected: all PASS; build OK. Also `cargo check -p trlui-core -p trlui-cli` to confirm nothing outside the app changed.
- [ ] **Step 3: Manual E2E** against a scratch repo (`git init /tmp/t5 && cd /tmp/t5 && git commit --allow-empty -m init`, plus `git worktree add ../t5.worktrees/ext -b u/ext` and a locked one `git worktree add ../t5.worktrees/lk -b u/lk && git worktree lock --reason usb ../t5.worktrees/lk`). Each line must hold:
  1. Add Project via picker → project `t5` with main worktree, branch shown. Re-adding the same folder (or via a symlink) selects it, no duplicate.
  2. Rename inline → `config.json` `name` changes after ~500 ms; folder untouched; blank name reverts.
  3. `trlui /tmp/t5/subdir` → project selected, empty session created and shown; repeat → same session reused. `trlui /tmp/t5.worktrees/ext` → linked worktree attached and selected. `trlui /not-a-repo` → CLI prints error, toast shows `"… is not inside a Git working tree"`.
  4. External `git checkout -b live-test` in the worktree → sidebar line 1 updates within ~200 ms; `git checkout --detach` → `(detached) <sha>`.
  5. New Worktree: typing `my feature` → `my-feature`, live preview correct; existing branch name → **Use existing branch**; with a slow/unreachable remote (`git remote add origin https://10.255.255.1/x.git`) → spinner + Cancel works, then failure shows stderr + **Use local `main`**; created worktree selected with a new session; branch has no upstream (`git -C <wt> rev-parse @{u}` fails).
  6. Attach: list excludes main/attached, fuzzy filter works with keyboard, `lk` shows 🔒 with `usb` tooltip.
  7. Delete: counts reflect a dirty file + unpushed commit; checkbox rules per §5.5; `lk` requires **Unlock and Delete**; main worktree has no 🗑.
  8. `rm -rf /tmp/t5.worktrees/ext` → focus app → `Missing`; **Prune** removes it; repeat with **Remove from Trlui**. Rename `/tmp/t5` away → project `Missing` with only **Remove Project from Trlui**.
  9. Remove Project → transcripts in `~/.trlui/sessions/` for its sessions gone, config entry gone, repo files intact (`git -C /tmp/t5 status` clean as before).
- [ ] **Step 4:** Update `.tasks/INDEX.md` and the task file DoD checkboxes.
- [ ] **Step 5: Commit**

```bash
git add crates/trlui-app .tasks/INDEX.md .tasks/05-projects-worktrees-sidebar-ui.md .tasks/05-projects-worktrees-sidebar-ui.plan.md
git commit -m "feat: projects, worktree modals, HEAD watcher and sidebar tree (task 05)

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```
