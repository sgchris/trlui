# Task 02: Git Engine (`trlui-core::git`)

- **Wave:** 2 (Can run in parallel with Tasks 03 and 04)
- **Depends On:** Task 01
- **Spec Coverage:** §4.1, §5.1, §5.2, §5.3 (core), §5.5 (core), §5.6 (core)
- **Plan Reference:** M2.1, M2.2 (core), M2.4 (core), M2.5, M2.6 (core), M2.8 (core) ([`trlui_implementation_plan.md`](../.foundation/trlui_implementation_plan.md))
- **Status:** Done

---

## Goal

Implement the complete, headless async Git engine in `trlui-core::git`: `smol`-based process runner with timeouts & cancellation, `worktree list --porcelain -z` parser, `OpenPath` resolution, user prefix sanitization, base remote & 6-step default branch detection, live branch & `HEAD` path resolution, worktree creation, and 6-step fail-closed worktree deletion.

---

## Prerequisites & Parallel Safety

- Requires Task 01 (`trlui-core` base, `ResolvedEnv`, `TrluiPaths::is_strict_descendant`, `Config`/`Project`/`Worktree` structs).
- **Parallel safety:** Only touches `crates/trlui-core/src/git/*`, `crates/trlui-core/tests/git_integration_tests.rs`, and adds `pub mod git;` to `crates/trlui-core/src/lib.rs`. Does not touch `trlui-app` or `claude`/`transcript`.

---

## Files to Create / Modify

```text
crates/trlui-core/src/lib.rs                     # Export `pub mod git;`
crates/trlui-core/src/git/mod.rs                 # High-level GitEngine API
crates/trlui-core/src/git/runner.rs              # smol::process runner, GIT_TERMINAL_PROMPT=0, timeouts, cancel
crates/trlui-core/src/git/porcelain.rs           # `worktree list --porcelain -z` parser
crates/trlui-core/src/git/open_path.rs           # §4.1 OpenPath resolution with same_file::is_same_file
crates/trlui-core/src/git/branch.rs              # User prefix + deunicode, base remote, 6-step default branch, live HEAD
crates/trlui-core/src/git/worktree_create.rs     # Feature name validator, pre-checks, cancellable fetch, worktree add
crates/trlui-core/src/git/worktree_delete.rs     # Inspection (dirty/unpushed), branch guards, 6-step delete
crates/trlui-core/tests/git_integration_tests.rs # Real temp Git repo integration tests
```

---

## Detailed Tasks

### 1. Async Git Runner & `porcelain -z` Parser (M2.1)
1. `GitRunner` (`runner.rs`) using `smol::process::Command`:
   - Always uses resolved `git` binary path, resolved login env (§3.3), and sets `GIT_TERMINAL_PROMPT=0`.
   - Timeouts: **60 s** for network commands (`fetch`, `ls-remote`), **15 s** for local commands. On timeout, kill child process and return `GitError::Timeout`.
   - Accept an optional cancellation channel/token so UI modals can cancel an in-flight `git fetch` or `git ls-remote`.
   - Capture stdout and stderr; return stderr verbatim on non-zero exit.
2. `parse_worktree_porcelain_z(bytes: &[u8]) -> Result<Vec<WorktreeRecord>>` (`porcelain.rs`):
   - Records are separated by empty NUL-terminated tokens (`\0\0`); fields within a record are NUL-terminated:
     - `worktree <path>`
     - `HEAD <sha>`
     - `branch refs/heads/<name>`
     - `bare`
     - `detached`
     - `locked` or `locked <reason>`
     - `prunable` or `prunable <reason>`
   - Must safely handle paths containing spaces, quotes, unicode, and newlines.

### 2. `OpenPath` Resolution (M2.2 core)
1. `GitEngine::resolve_open_path(target: &Path) -> Result<OpenPathResolution>` (`open_path.rs`):
   - Run `git -C <target> rev-parse --path-format=absolute --show-toplevel`.
   - Run `git -C <toplevel> worktree list --porcelain -z`.
   - If the first record is `bare`, return `OpenPathError::BareRepository`.
   - Filter out `prunable` records.
   - Match `<toplevel>` against records via `same_file::is_same_file`. If none match, fall back to main worktree with `tracing::warn!`.
   - Return `OpenPathResolution { main_path, matched_path, is_main }`.

### 3. Live Branch, `HEAD` Path, User Prefix, Base Remote & Default Branch (M2.4 core, M2.5)
1. `GitEngine::read_live_branch(wt_path)`:
   - Run `git -C <wt> symbolic-ref --short -q HEAD` → `LiveBranch::Branch(name)`.
   - On non-zero exit, run `git -C <wt> rev-parse --short HEAD` → `LiveBranch::Detached(short_sha)`.
2. `GitEngine::resolve_head_file_path(wt_path)`:
   - Run `git -C <wt> rev-parse --path-format=absolute --git-path HEAD`.
3. `sanitize_user_prefix(raw: &str) -> String`:
   - `deunicode::deunicode(raw).to_ascii_lowercase()`, replace contiguous non-`[a-z0-9]` runs with single `-`, trim leading/trailing `-`.
   - `"Grégory Chris"` → `"gregory-chris"`; punctuation-only → `""`.
4. `resolve_user_prefix(defaults, repo_root)`:
   - Precedence: `defaults.branch_user_prefix` → `git -C <repo_root> config user.name` → `$USER` (`$USERNAME` on Windows) → `"user"`. First non-empty after sanitize wins.
5. `resolve_base_remote(project)`:
   - Precedence: `project.base_remote` → `"origin"` if in `git remote` → sole remote if `remotes.len() == 1` → `None` (local-only).
6. `resolve_default_branch(project, base_remote, cancel)` (6-step precedence per §5.2):
   1. `project.default_branch` override.
   2. `git symbolic-ref --short refs/remotes/<remote>/HEAD` (strip `<remote>/`).
   3. If `base_remote` exists: `git ls-remote --symref <remote> HEAD` (60 s timeout, cancellable), parse `ref: refs/heads/<name>\tHEAD`.
   4. `git config init.defaultBranch` (only if `refs/heads/<val>` exists locally).
   5. Local `refs/heads/main`, then local `refs/heads/master`.
   6. Return exact error: `"Couldn't determine the default branch. Set default_branch for this project in config.json."`

### 4. Worktree Creation Engine (M2.6 core)
1. Feature name normalization & validation (`worktree_create.rs`):
   - Replace whitespace runs with `-`.
   - Validate: length `1..=100`, first char ASCII alphanumeric, remaining chars `[A-Za-z0-9._-]`, does not end with `.lock`, does not contain `..`, no `/`.
2. Path & branch computation:
   - `worktrees_container = <parent_of_main>/<main_folder_name>.worktrees`
   - `worktree_path = <worktrees_container>/<feature-name>`
   - `branch_name = <user>/<feature-name>`
3. Pre-checks returning structured `CreateWorktreePrecheck`:
   - `git check-ref-format --branch <branch_name>`
   - `!worktree_path.exists()`
   - `git show-ref --verify --quiet refs/heads/<user>` must NOT succeed (return conflict error advising `branch_user_prefix`).
   - `git show-ref --verify --quiet refs/heads/<branch_name>` → flag `branch_exists: true` so UI can offer **Use existing branch**.
4. Fetch & create steps:
   - Remote present: cancellable `git -C <main> fetch <remote> <default_branch>` → `refs/remotes/<remote>/<default_branch>`. Return structured fetch error so UI can offer **Use local `<default_branch>`** (`refs/heads/<default_branch>`).
   - Verify `base_ref` exists (`git rev-parse --verify --quiet <base_ref>`).
   - `std::fs::create_dir_all(&worktrees_container)`.
   - New branch: `git -C <main> worktree add --no-track -b <branch_name> <worktree_path> <base_ref>` (`created_by_trlui: true, owns_branch: true`).
   - Existing branch: `git -C <main> worktree add <worktree_path> <branch_name>` (`created_by_trlui: true, owns_branch: false`).

### 5. Worktree Inspection & 6-Step Deletion Engine (M2.8 core)
1. `inspect_worktree_for_delete(main_path, wt)` (`worktree_delete.rs`):
   - Reject `wt.is_main == true`.
   - Uncommitted change count: count non-empty lines of `git -C <wt> status --porcelain`.
   - Unpushed commit count: `git -C <wt> rev-list --count @{u}..HEAD`; if no upstream, `git -C <wt> rev-list --count HEAD --not --remotes`.
   - Locked status & lock reason from `worktree list --porcelain -z`.
   - Branch deletion eligibility: disabled if detached HEAD, branch == project default branch, or branch checked out in any other worktree. Default checked = `wt.owns_branch && !disabled`.
2. `execute_worktree_delete(...)` (steps 2–5 of §5.5; caller stops processes before & cleans config/transcripts after):
   - Run `git -C <main> worktree remove --force <path>` (or `--force --force` when caller passes `force_unlock: true` after secondary confirmation).
   - Residual directory check: if `<path>` still exists on disk:
     - Only `std::fs::remove_dir_all(&path)` if `created_by_trlui == true` **AND** `is_strict_descendant(path, worktrees_container)`.
     - Otherwise leave intact and return a warning string in the result.
   - If `delete_branch`: run `git -C <main> branch -D <branch>`. On failure, record warning and **continue**.
   - Run `git -C <main> worktree prune`.

---

## Testing & Verification

Run `cargo test -p trlui-core -- git`:
1. **Unit tests:**
   - `porcelain -z` parser: normal, detached, bare, locked (with & without reason), prunable, paths with spaces/unicode/newlines.
   - `sanitize_user_prefix`: `"Grégory Chris"` → `"gregory-chris"`, empty/punctuation → `""`.
   - Feature name validator: boundary lengths, `.lock`, `..`, `/`, leading punctuation.
2. **Integration tests (`tests/git_integration_tests.rs`)** using real `git` + temporary directories + local bare `file://` remotes (no network):
   - `OpenPath` from repo root, subdirectory, linked worktree, symlinked alias, non-git dir (error), bare repo (error).
   - 6-step default branch resolution across every fallback level, including step 6 exact error string.
   - Worktree creation: `--no-track`, `refs/heads/<user>` conflict, existing branch reuse (`owns_branch: false`), fetch failure → local fallback, cancellation.
   - Worktree deletion: dirty & unpushed counts, branch-delete disabled on default/detached/checked-out-elsewhere, locked worktree (`--force` fails, `--force --force` succeeds), residual folder cleanup honoring `created_by_trlui` + strict container check (refuses to delete outside `.worktrees/`).

---

## Definition of Done

- [x] All `trlui-core::git` modules implemented with zero GPUI/tokio dependencies.
- [x] All unit tests and `git_integration_tests.rs` pass offline.
- [x] Update status to `Done` in [`INDEX.md`](./INDEX.md).
