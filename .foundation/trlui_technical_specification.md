# Technical Specification: Trlui

Spec revision 2 · 2026-12-22

## 1. Overview & Design Philosophy
**Trlui** is a minimal, native, GPU-accelerated desktop wrapper for managing **Git worktrees**, **Claude Code sessions**, and **local terminals**. A **Database** tab adds a small SQL client for SQLite and PostgreSQL ([database specification](./trlui_database_client_specification.md)). A **Code** tab adds a file tree and an editor for the worktrees ([tasks](../.tasks/code_editor/INDEX.md)).

- **Minimal Wrapper Principle:** Trlui owns the layout, Git worktree orchestration, process lifecycle, and session metadata. All AI agent logic, subscription authentication, `CLAUDE.md` memory, MCP servers, hooks, and tool execution are delegated to the local `claude` CLI. All shell sessions are delegated to the user's login shell via a PTY.
- **Zero Proprietary Workspace:** Trlui never moves repositories. Users register existing local Git repositories. Trlui's own configuration and display transcripts live only in `~/.trlui/`. The only things Trlui creates outside `~/.trlui/` are worktrees and branches the user explicitly asks for (§5.3).
- **Platform Strategy:** **macOS-first** (`Trlui.app` launchable from Spotlight, plus a `trlui` CLI). All dependencies are cross-platform, so Linux and Windows builds are best-effort: they must compile and run, but platform polish (bundling, reveal-in-file-manager, shell command installer) is macOS-only in the MVP.
- **Visual Style:** Light theme only. High-contrast typography, clean borders, low visual noise, resizable sidebar and composer.

---

## 2. Architecture & Tech Stack

### 2.1 Toolchain & External Requirements
| Requirement | Version | Notes |
| :--- | :--- | :--- |
| Rust | stable **1.100**, edition **2024** | `File::try_lock` (stable since 1.89) is used for the single-instance lock. |
| Git | **≥ 2.36** | Needed for `rev-parse --path-format=absolute` (2.31) and `worktree list --porcelain -z` (2.36). Checked at startup. |
| Claude Code CLI | **≥ 2.1.352** | Needed for `--input-format stream-json`, `--session-id`, `--permission-mode`, `--permission-prompts host`. Checked at startup via `claude --version`. |

If Git or `claude` is missing or too old, Trlui shows a persistent banner naming the binary, the version found, and the minimum. Git missing disables all project features; `claude` missing disables only Claude sessions (terminals still work).

### 2.2 Crates
| Layer | Crate (version) | Purpose |
| :--- | :--- | :--- |
| UI & Rendering | `gpui` **0.3.0** | GPU-accelerated native windowing, layout, input, executors. |
| UI Components | `gpui-component` **1.1.0** (pins `gpui =0.3.0`) | Resizable panels, modals, inputs, lists, menus, tooltips, icons, markdown `TextView`. |
| Editor Style | `gpui-base` **1.1.0** (the input core of `gpui-component`) | `InputEditorStyle`, to colour the Code editor apart from the app theme. |
| Icons | `gpui-kit-assets` **1.1.0** | Lucide SVG assets and `IconName`. |
| Async | `smol` **2.0** (GPUI's executor family) | All async work runs on GPUI's `BackgroundExecutor`; subprocesses use `smol::process`. No `tokio`. |
| Database Drivers | `sqlx` **0.9.1** (`runtime-smol`, `tls-rustls-ring-native-roots`, `sqlite`, `postgres`) | `trlui-db` only. SQLite is bundled. |
| Database Helpers | `futures-util` **0.3**, `url` **2** | Row streams; pasted `postgres://` URLs. |
| Code Tab | `ignore` **0.4.35**, `globset` **0.4.22**, `trash` **5.4.2** | `trlui-code` only: walking and searching a worktree; the recycle bin. `gpui-component` is built with its `tree-sitter-*` grammars. |
| Search | `regex` **1.13.2** | `trlui-core` and `trlui-code`: the patterns of thread search and find in files. |
| Terminal Engine | `alacritty_terminal` **0.26.0** | PTY spawn (`alacritty_terminal::tty`), PTY I/O event loop, VT parser, and cell grid. Same approach as Zed. |
| Single-Instance IPC | `interprocess` **2.4** | Local socket: Unix domain socket on macOS/Linux, named pipe on Windows. |
| Fuzzy Matching | `nucleo-matcher` **0.3.1** | Fuzzy filter in the "Attach Existing Worktree" modal. |
| File Watching | `notify` **9.0** | Watches each worktree's `HEAD` file to keep branch names live. |
| Persistence | `serde` **1.0**, `serde_json` **1.0** | `config.json` and transcript JSONL; the Code editor's theme files. |
| IDs & Time | `ulid` **3.0**, `uuid` **1.29** (`v4`), `chrono` **0.4** | Trlui IDs, Claude session UUIDs, RFC 3339 timestamps. |
| Paths | `dirs` **7.0**, `same-file` **1.0.6**, `which` **8.0** | Home dir; identity-based path comparison; binary lookup on the resolved `PATH`. |
| Text | `deunicode` **1.6** | ASCII-folding for the branch user prefix (§5.1). |
| Process Inspection | `sysinfo` **0.31.4** | Shell working directories, and which processes use a folder (§5.5). |
| Unix Processes | `nix` **0.32** (`signal`, `process`) | `killpg` for process-group signalling. |
| Errors & Logs | `anyhow` **1.0**, `thiserror` **2.0**, `tracing` **0.1** | Logs to `~/.trlui/logs/trlui.log` (rotated at 5 MB, 3 files kept). |
| Bundling | `cargo-bundle` **0.12** (dev tool) | Produces `Trlui.app`. |

### 2.3 Cargo Workspace
```text
trlui/
├── crates/
│   ├── trlui-core/   # config model, git ops, path resolution, IPC protocol (no gpui)
│   ├── trlui-app/    # GUI binary (gpui), depends on trlui-core
│   ├── trlui-db/     # headless database client, depends on trlui-core (no gpui, no tokio)
│   ├── trlui-code/   # headless core of the Code tab, depends on trlui-core (no gpui, no tokio)
│   └── trlui-cli/    # `trlui` CLI binary, depends on trlui-core only (fast startup, no gpui)
└── scripts/bundle-macos.sh
```

### 2.4 Threading Model
- The GPUI main thread owns all UI state: one `AppState` entity holding the config model, plus one entity per session and per terminal.
- Each Claude process has one background task reading stdout (NDJSON), one reading stderr (kept in a 64 KB ring buffer), and one writer for stdin. Parsed events go to the owning session entity over an async channel.
- Each terminal uses `alacritty_terminal`'s own PTY event loop thread. Wakeups notify the terminal entity to repaint.
- `config.json` has a single writer (§10.3). No other code writes the file.

---

## 3. Startup, Environment & CLI

### 3.1 Binaries
- **GUI:** `Trlui.app/Contents/MacOS/Trlui` (crate `trlui-app`). Launched by Spotlight, Finder, Dock, or `open`.
- **CLI:** `Trlui.app/Contents/Resources/bin/trlui` (crate `trlui-cli`), symlinked onto the user's `PATH` (§12.2). It never opens a window itself.

### 3.2 GUI Startup Sequence
1. **Single-instance lock:** open `~/.trlui/trlui.lock` and call `File::try_lock()`. If the lock is held, another GUI is running: connect to the socket, send `focus`, and exit `0`. (On macOS, LaunchServices normally activates the existing app instead; Trlui also handles the reopen event by focusing its window.)
2. **IPC listener:** while holding the lock, delete any leftover `~/.trlui/trlui.sock` (it is stale by definition) and bind a new listener. If the socket path exceeds the OS limit (104 bytes on macOS), use `$TMPDIR/trlui-<uid>.sock` instead and write that path to `~/.trlui/trlui.sockpath`.
3. **Window:** open the window with persisted bounds. If the bounds don't fit a connected display, use the default (1280×820, centered). Minimum window size is 900×600.
4. **Config:** load `~/.trlui/config.json` (§10). The sidebar renders immediately from config.
5. **Environment resolution (background):** resolve the user's login environment (§3.3), then check Git and `claude` versions (§2.1). Git and Claude operations queue until this finishes. Terminals can start immediately and get the resolved environment once it is available.
6. **Validation:** for each project and worktree, check it on disk (§4.4) and start `HEAD` watchers (§5.6).
7. **Restore:** blank sessions (§6.1) are removed. Non-archived sessions appear in `Idle` with their cached transcripts available. No Claude processes start until the user sends a prompt. The selected view, target worktree, collapsed projects, unsent composer drafts and terminal rows come back as they were. Each terminal gets a new shell in the directory the old one was last in, or in the worktree if that directory is gone; scrollback and running commands are not restored. Terminals reopen once the login environment is resolved.

### 3.3 Login Environment Resolution
Apps launched by LaunchServices don't inherit the user's shell `PATH`, so `claude` (often in `~/.local/bin` or under a Node version manager), `git`, and the environment MCP servers need would be missing.
- Run `$SHELL -l -i -c 'printf "\0__TRLUI_ENV__\0"; env -0'` with stdin set to `/dev/null` and a 10 s timeout. Parse the NUL-separated pairs after the marker. `$SHELL` comes from the process environment, then from the passwd entry, then defaults to `/bin/zsh` on macOS and `/bin/sh` on Linux.
- If that fails or times out, use the process environment with `/opt/homebrew/bin:/usr/local/bin:~/.local/bin` added to the front of `PATH`, and log a warning.
- On Windows, skip this and use the process environment.
- Every Git, Claude, and terminal subprocess uses this environment. `git` and `claude` are looked up on its `PATH` with `which`, unless `defaults.git_path` or `defaults.claude_path` is set.

### 3.4 CLI Behaviour (`trlui [path]`)
1. **Argument:** with no path, the request is `focus`. With a path, canonicalize it (`std::fs::canonicalize`). If the path doesn't exist, print `trlui: <path>: no such file or directory` to stderr and exit `1`.
2. **Pre-check:** run `git -C <path> rev-parse --show-toplevel`. If it fails, print `trlui: <path> is not inside a Git working tree` and exit `1`. (Bare repositories are not supported; §14.)
3. **Connect:** connect to the socket (path from §3.2 step 2).
   - **Connected:** send the request (§3.5), wait up to 10 s for the response, print `error` to stderr if `ok` is false, and exit `0` or `1` accordingly.
   - **Not connected:** launch the GUI detached:
     - macOS: `open -a <bundle>`, where `<bundle>` is three levels up from the canonicalized `current_exe()`.
     - Unbundled dev build, Linux, Windows: spawn the sibling `trlui-app` binary detached (`setsid` on Unix, `DETACHED_PROCESS` on Windows).
     
     Then poll the socket every 100 ms for up to 15 s and continue as above. On timeout, print `trlui: timed out waiting for Trlui to start` and exit `1`.

### 3.5 IPC Protocol
Newline-delimited JSON with one request and one response per connection.
```json
{"v":1,"type":"focus"}
{"v":1,"type":"open_path","path":"/Users/gregory/dev/hibob.worktrees/my-feature"}
```
Response: `{"ok":true}` or `{"ok":false,"error":"<human-readable message>"}`. For `open_path`, the GUI responds after §4.1 succeeds or fails, then brings its window to the front. A message with an unknown `v` or `type` gets `ok:false`.

---

## 4. Projects & Path Resolution

### 4.1 `OpenPath` Resolution
Input: a canonical `<target>` and a flag `create_session` (true for CLI `open_path`, false for Add Project).
1. **Git context:** run `git -C <target> rev-parse --path-format=absolute --show-toplevel`. If it fails, show the error toast `"<target> is not inside a Git working tree"` and stop.
2. **Worktree list:** run `git -C <toplevel> worktree list --porcelain -z` and parse the records. The **first record is always the main worktree**. Skip records marked `prunable`. If the first record is `bare`, show `"Bare repositories are not supported"` and stop.
3. **Match:** find the record whose path is the same directory as `<toplevel>`. Compare with `same_file::is_same_file`, which uses device and inode identity and so handles symlinks, `/private` aliases, and case-insensitive file systems. If nothing matches (shouldn't happen), use the main worktree and log a warning.
4. **Project:** find the project whose `root_path` is the same directory as the main worktree path (`is_same_file`). If there isn't one, register a new project: `name = folder_name(main_path)`, `root_path = main_path`, one worktree entry with `is_main: true`, `created_by_trlui: false`.
5. **Worktree:** if the matched record is a linked worktree not yet in the project, attach it (`created_by_trlui: false`). Select it in the sidebar and expand the project.
6. **Session (only if `create_session`):** if the worktree has a blank session (§6.1), focus it. Otherwise create a new empty session (§6.1) and focus its composer.

Nested repositories and submodules work without special handling: `--show-toplevel` returns the innermost repository, and its worktree list begins with its own main worktree.

### 4.2 Add Project
`[ + Add Project ]` opens the native folder picker (`cx.prompt_for_paths`, directories only), then runs §4.1 with `create_session = false`. If the project already exists, Trlui selects it.

### 4.3 Remove Project
`⋯ → Remove Project from Trlui` opens a confirmation modal. If anything is running under the project, the modal lists the running sessions and terminals. On confirm, Trlui stops every process in the project (§11.1), deletes the project's transcript files in `~/.trlui/sessions/`, and removes the project from config. Nothing in the repository is touched.

### 4.4 On-Disk Validation
At startup and on app activation, check each worktree path:
- **Path missing, or no longer listed** by `git worktree list` for its project: show the node greyed out with a **Missing** label. Its sessions keep their transcripts but can't send prompts and can't start terminals. Hover actions are **Remove from Trlui** (drops the config entry and its transcripts) and **Prune** (`git worktree prune`, then remove from Trlui).
- **Main worktree missing:** the whole project is shown as Missing, and the only action is **Remove Project from Trlui**.

---

## 5. Git & Worktree Mechanics
All commands run with the resolved environment (§3.3), `GIT_TERMINAL_PROMPT=0`, and a timeout: 60 s for network commands, 15 s for everything else. stderr is captured and shown on failure.

### 5.1 Branch User Prefix (`<user>/<feature>`)
`<user>` comes from the first of these that is non-empty after sanitizing:
1. `defaults.branch_user_prefix` in config.
2. `git -C <repo_root> config user.name`.
3. `$USER` (`$USERNAME` on Windows).
4. The literal `user`.

**Sanitize:** ASCII-fold with `deunicode`, lowercase, replace every run of characters outside `[a-z0-9]` with one `-`, and trim leading and trailing `-`. For example, `"Grégory Chris"` becomes `"gregory-chris"`.

### 5.2 Base Remote & Default Branch
**Base remote:** the project's `base_remote` if set. Otherwise `origin` if it exists (`git remote`), or the single remote if there is exactly one. Otherwise there is no remote and the project is treated as local-only.

**Default branch** (`<default_branch>`), first match wins:
1. The project's `default_branch` override.
2. `git symbolic-ref --short refs/remotes/<remote>/HEAD`, with the `<remote>/` prefix stripped.
3. If a remote exists: `git ls-remote --symref <remote> HEAD`, parsing `ref: refs/heads/<name>`. This is read-only and runs inside the creation modal.
4. `git config init.defaultBranch`, if that local branch exists.
5. The local branch `main`, then `master`.
6. Otherwise, fail with: *"Couldn't determine the default branch. Set `default_branch` for this project in config.json."*

### 5.3 Creating a New Worktree (`+` → New Worktree…)
**Input:** `<feature-name>`. As the user types, whitespace becomes `-`. Valid names match `^[A-Za-z0-9][A-Za-z0-9._-]{0,99}$`, don't end in `.lock`, and don't contain `..`. Slashes aren't allowed, so worktree folders stay flat.

1. **Compute:**
   - `worktrees_container = <parent_of_main>/<main_folder_name>.worktrees`
   - `worktree_path = <worktrees_container>/<feature-name>`, e.g. `~/dev/hibob` gives `~/dev/hibob.worktrees/my-feature`
   - `branch_name = <user>/<feature-name>`, e.g. `gregory-chris/my-feature`
2. **Pre-checks.** Each failure is shown inline in the modal:
   - `git check-ref-format --branch <branch_name>` must succeed.
   - `worktree_path` must not exist.
   - `refs/heads/<user>` must not exist (`git show-ref --verify --quiet`). If it does, Git can't create `<user>/…` because the name is already a branch. The error suggests setting `branch_user_prefix`.
   - If `refs/heads/<branch_name>` already exists, offer **Use existing branch**, which checks out that branch in the new worktree (`git worktree add <worktree_path> <branch_name>`, no `-b`). The worktree still gets `created_by_trlui: true`, but the branch is recorded as not owned (§5.5).
3. **Fetch.** The modal shows a spinner with "Fetching latest from `<remote>`…" and a Cancel button.
   - With a remote: `git -C <main> fetch <remote> <default_branch>`. On success, `base_ref = refs/remotes/<remote>/<default_branch>`. On failure or timeout, show the stderr with **Use local `<default_branch>`** and **Cancel**.
   - Local-only: `base_ref = refs/heads/<default_branch>`, no prompt.
   - If the chosen `base_ref` doesn't exist, show an error.
4. **Create:**
   - `std::fs::create_dir_all(worktrees_container)`
   - `git -C <main> worktree add --no-track -b <branch_name> <worktree_path> <base_ref>`

   `--no-track` stops the new branch from tracking the default branch. The upstream is set when the user first pushes.
5. **Register:** add the worktree with `created_by_trlui: true` and `owns_branch: true` (`false` if **Use existing branch** was chosen). Select it, create an empty session (§6.1), and focus the composer.

### 5.4 Attaching Existing Worktrees (`+` → Attach Existing Worktree…)
1. Run `git -C <main> worktree list --porcelain -z`.
2. Exclude the main worktree, `prunable` and `bare` records, and worktrees already in the project.
3. Show a search input with a dropdown of at most 5 worktrees, most recently active (HEAD last moved) first. Typing fuzzy-searches all of them (`nucleo-matcher` over branch and path). Each row shows the branch, or `(detached at <short-sha>)`, the tilde-shortened path, and a 🔒 for locked worktrees.
4. Selecting a row attaches the worktree with `created_by_trlui: false` and `owns_branch: false`.

### 5.5 Deleting a Worktree
- **Constraint:** the main worktree has no delete action.
- **Confirmation modal** shows:
  - the full path and the current branch;
  - the uncommitted change count (`git -C <wt> status --porcelain | wc -l`);
  - the unpushed commit count: `git rev-list --count @{u}..HEAD` if an upstream exists, otherwise `git rev-list --count HEAD --not --remotes`;
  - the number of running sessions and terminals.

  It warns that the folder, uncommitted changes, and the sessions and terminals under it will be removed.
- **Checkbox "Also delete branch `<branch>`":**
  - Checked by default only when `owns_branch` is true.
  - Disabled when HEAD is detached, when the branch is the project's default branch, or when the branch is checked out in another worktree.
  - If the branch has unpushed commits, the label adds "(N unpushed commits will be lost)".
- **Execution order.** Any step that fails aborts the rest, shows stderr, and leaves the config entry in place, except where noted:
  1. Stop every Claude process and terminal under the worktree (§11.1).
  2. `git -C <main> worktree remove --force <path>`. If the worktree is locked, show its lock reason and require a second confirmation (**Unlock and Delete**), then run `worktree remove --force --force <path>`.
  3. If `<path>` still exists after step 2, delete it only when it lies strictly inside this project's `<main>.worktrees/` container **and** `created_by_trlui` is true. Otherwise leave it, and say so in a warning toast.
  4. If the checkbox is checked, run `git -C <main> branch -D <branch>`. A failure here only shows a warning toast and the remaining steps still run.
  5. `git -C <main> worktree prune`.
  6. Delete the worktree's transcript files and remove its config entry.
- **Folder in use.** When step 2 or 3 is refused (permission denied, access denied, resource busy), the error names every process found using the folder, as `name (PID n)`: its working directory or executable is inside it, or it holds an open handle there (`ntdll` on Windows, `/proc` on Linux, `lsof` on macOS). If none is found, it says so.
- **Retry.** Git unregisters a worktree even when it can't delete the folder. A folder Git no longer lists and that isn't a repository of its own is a leftover: the modal says only the folder remains, and deletion skips step 2. The step 3 limits still apply. Its **Missing** row offers `🗑` in place of **Prune**.

### 5.6 Live Branch Names
Branch names are not stored in config; they are read from Git:
- **Read:** `git -C <wt> symbolic-ref --short -q HEAD`. For a detached HEAD, show `(detached) <short-sha>` instead.
- **Refresh triggers:**
  - at startup;
  - when the file at `git -C <wt> rev-parse --path-format=absolute --git-path HEAD` changes (`notify` watcher, debounced 200 ms);
  - on app activation;
  - after every Claude turn.

---

## 6. Sessions & Terminals (Domain Model)

### 6.1 Claude Session Lifecycle
- **Create:** a UI-only record with `title = "New Session"`, a new `id` (`sess_` + ULID), a new `claude_session_id` (UUID v4), and `claude_session_started: false`. No process starts.
- **Blank:** a session is blank while it is not archived or renamed and has no turn, transcript, started Claude session or draft. **New Session** reuses the worktree's blank session instead of creating another. Blank sessions are removed when the app starts.
- **First prompt:** start the session's Claude process (§8.1). When the first prompt is sent, if `title_is_custom` is false, set the title from it: first non-empty line, markdown markers removed, whitespace collapsed, cut to 45 characters on a word boundary, with `…` added if cut.
- **Process lifetime:** the process stays alive between turns. After `defaults.claude_idle_timeout_minutes` (default 30) with no turn running, Trlui closes its stdin so it exits cleanly. The next prompt starts a new process with `--resume`.
- **Rename:** double-click or context menu **Rename**. Sets `title_is_custom: true`.
- **Archive:** context menu or the hover archive icon. Stops the process (§11.1) and sets `archived: true`.
- **Automatic archive:** each worktree keeps its 8 most recently used sessions (by `updated_at`) in the list; the rest are archived in the same way, at startup and whenever this changes. A session that is `Running`, `Waiting` or in the main panel is not archived automatically until it no longer is.
- **Unarchive:** sets `archived: false` and `updated_at` to now, so it counts as the most recently used. The session goes back into the active list in `created_at` order. Sending a prompt in an archived session does the same.
- **Delete Permanently:** only for archived sessions, after confirmation. Removes the config entry and `~/.trlui/sessions/<id>.jsonl`. Claude Code's own transcript under `~/.claude/` is left alone.

### 6.2 Claude Session Status
| Status | Indicator | Meaning | Entered when | Left when |
| :--- | :--- | :--- | :--- | :--- |
| `Idle` | `●` muted grey `#A1A1AA` | Ready for a prompt | Turn ended successfully or was interrupted; app start | Prompt sent |
| `Running` | `◉` accent `#4F46E5`, pulsing | Turn in progress | Prompt sent; a pending question or permission request answered | `result` event, interrupt finished, process exit, or a question or permission request arrives |
| `Waiting` | `◐` amber `#D97706` | Claude needs the user | `control_request` with `subtype: can_use_tool` arrives (§8.4) | User answers, or Stop |
| `Error` | `✕` red `#DC2626` | Last turn failed | `result.is_error == true`, process exited unexpectedly, or spawn failed | Next prompt sent |

Status isn't persisted; every session restores as `Idle`. A session restored after a crash during a turn (its transcript ends without `turn_end`) gets an "Interrupted" divider added when it loads.

### 6.3 Terminal Lifecycle
- **Create:** `+>_` or `Cmd+T`. The title is `<shell_name> (N)`, where N is the smallest positive integer not used by a live terminal in that worktree.
- **Rename:** double-click or context menu.
- **Shell exits:** the item stays, greyed out, and the view shows `[Process exited with code X]` with a **Restart** button.
- **Close:** the hover `×`. If the shell is still running, Trlui asks for confirmation, then terminates it (§11.1).
- Terminal rows (worktree, title, number, last directory) are saved in `config.workspace`; their processes and scrollback don't survive an app restart. The directory is read from the shell process every 5 s and at quit, so a shell started inside the shell (for example PowerShell inside `cmd`) isn't followed.

### 6.4 Concurrency
Any number of sessions and terminals can run at the same time, including several sessions in one worktree. Trlui does no file-level coordination between them (§14).

---

## 7. UI Layout & Interaction Design

### 7.1 Theme Tokens
| Token | Value |
| :--- | :--- |
| Main surface | `#FFFFFF` |
| Sidebar / chrome surface | `#F5F5F9` |
| Borders / dividers | `#E3E3EC` |
| Primary text / muted text | `#1B1A24` / `#6A6878` |
| Selection background / accent | `#ECEBFD` / `#4F46E5` |
| Hover background | `#EBEBF2` |
| Stripe (every second row of the results table) | `#F8F8FB` |
| Code editor: other places of a selected word | `ACCENT_SOFT` `#B6B2F4` at 35 % |
| Status: idle / running / waiting / error | `#A1A1AA` / `#4F46E5` / `#D97706` / `#DC2626` |
| UI font | System UI font (Segoe UI Variable on Windows); 14 px, chat 15 px, sidebar project names 17 px bold, nothing below 12 px |
| Monospace font | SF Mono → JetBrains Mono → Menlo → Cascadia Mono → Consolas, 13 px; terminal 15 px with 14 px padding; in the Code editor 13 px, adjustable from 12 to 24 px |
| Shape | 4 px spacing grid, 32 px rows, 28 px click targets, 6 px control radius, 12 px composer radius |
| Code editor right padding | 12 px around the editor and its scrollbar |
| Code editor themes | Light only, the editor area only ([Code tab specification](./trlui_code_editor_specification.md) §4) |
| Icons | Lucide, 16 px; no emoji or text glyphs as icons |

The window draws its own title bar (app mark, name, tabs) in the chrome color.

**Cut-off text.** Wherever a name, path or value is cut with "…" for lack of room, resting the pointer on it shows all of it (at most 500 characters, wrapped at 480 px). Text that fits has no tooltip.

**Screens and tabs.** Each tab, **AI Sessions**, **Database** and **Code**, is an independent screen with its own state, files, shortcuts, notifications and shutdown; the window frame knows them only through one interface. The active tab has the selection background and accent text, and its id is saved as `ui.active_tab`. A hidden screen keeps running, and focus returns to where it was. The sidebar, its shortcut, the tool banners and the session shortcuts belong to AI Sessions. Opening a path from outside switches to AI Sessions. The Database screen is specified in the [database specification](./trlui_database_client_specification.md). The Code screen works on one worktree at a time, chosen in its top bar from those AI Sessions shows ([Code tab specification](./trlui_code_editor_specification.md)).

**Query tabs.** Under the Database screen's top bar is a 36 px row (`SURFACE`, 1 px `BORDER` below, 12 px sides, 4 px gaps). Its tabs look like the window tabs: 28 px high, 6 px radius, at most 180 px wide; the active one has `SELECTION_BG` and `ACCENT` text, the others `TEXT_MUTED` with `HOVER`. An 8 px activity dot sits before the name. `×` shows on the active tab and on hover, with its space reserved. **+** follows the last tab and stays at the right edge when the tabs scroll.

### 7.2 Resizable Panels
On AI Sessions there is one resizable panel, the sidebar; its size persists in `config.ui` (the Database panels are in database spec §10):
- **Sidebar:** between the left sidebar and the main panel. The drag handle has a 4 px hit target and a 1 px visible border. Width is min 220, default 280, max 520 px. The main panel keeps at least 480 px. `Cmd+B` toggles the sidebar (`ui.sidebar_visible`).

The composer is not resizable by hand; it sizes itself to its text (§7.4). `ui.composer_height` is kept in the schema and unused.

### 7.3 Left Sidebar
```text
[ + Add Project ]
▼ hibob                                        [+] [⋯]
  ▼ main                                       [+✦] [+>_]
    ~/dev/hibob
      ✦ Fix flaky webhook test                 ● Idle
      >_ zsh (1)
  ▼ gregory-chris/my-feature                   [+✦] [+>_] [🗑]
    ~/dev/hibob.worktrees/my-feature
      ✦ Design auth middleware                 ◉ Running
      ✦ Update API schema                      ◐ Waiting
      >_ zsh (1)
      ▸ Archived (2)
```
- **Project header:**
  - Shows the display name. Double-click or `⋯ → Rename Project` changes only `name` in config, never the folder.
  - `+` opens **New Worktree…** and **Attach Existing Worktree…**.
  - `⋯` opens **Rename Project** and **Remove Project from Trlui**.
  - New projects are added at the end. Dragging a project's header moves the project: a 2 px accent line shows the gap it will land in, above or below the project under the pointer. The order is that of `projects` in config. Nothing moves if the header is released outside the list. Each project is separated from the one above by a 1 px rule. Worktrees and items are inset 12 px from the project name.
- **Worktree node.** Each worktree takes two lines:
  - Line 1: the live branch name (§5.6), medium weight.
  - Line 2: the tilde-shortened path, muted, with the full path in a tooltip.

  A chevron in front of the branch name folds the worktree, hiding its sessions, terminals and archived row; the state persists as `collapsed`. Clicking it doesn't change the target worktree. `Left` / `Right` fold and unfold the focused project or worktree. Creating a session or terminal unfolds its worktree. A folded worktree is highlighted when it holds the item in the main panel.

  The action icons (`+✦` new session, `+>_` new terminal, `</>` open in Code, `🗑` delete) appear on hover, when the node is selected, or when it has keyboard focus. `</>` shows the Code tab on that worktree, the main one included; missing worktrees don't offer it. `🗑` is never shown on the main worktree. The main worktree is listed first, then linked worktrees in the order they were attached.
- **Items** under a worktree, in order:
  1. The 8 most recently used sessions (§6.1), by `created_at`
  2. Terminals (by creation time)
  3. The archived row

  Each item shows its icon (`✦` session, `>_` terminal), its title, and for sessions the status indicator (§6.2). The hover `×` closes terminals; the hover archive icon archives sessions.
- **Archived row:** `▸ Archived (N)` appears only when N ≥ 1. It is muted and collapsible, and its expanded state persists as `show_archived`. Expanded rows have **Unarchive** and **Delete Permanently** actions.
- **Visual structure:** a branch rail runs from each worktree down through its items. A session's node on the rail is its status (§6.2); a `Waiting` session also shows an amber **Reply** label. Rows have rounded hover and selection backgrounds. "Add Project" is a `+` button in the sidebar header.
- **Selection:** clicking a session or terminal shows it in the main panel. Clicking a worktree node selects that worktree as the target for `Cmd+N` and `Cmd+T`, without changing the main panel.
- **Thread search:** a search button left of **Add project** (or `Cmd+Shift+F`) replaces the tree with a search of every session of every project, archived ones included. It looks through titles, the user's prompts and Claude's top-level replies, not tool calls or their output.
  - The input has **Match case**, **Whole word** and **Regex** switches. Without Regex, the text as typed matches first; then every word, in any order, in the same message; then the same with one typo (a letter added, left out, changed or swapped) in words of 4 or more letters. A typo at the start of a longer word counts from 6 letters. Whole word and Match case ask for the words as typed. Newest threads first within each group.
  - A thread is a row with its title, project, branch and date, followed by at most 20 matching lines, matches marked. `Up`, `Down` and `Enter` choose and open; `Escape` or the search button returns to the tree.
  - Opening a line shows the thread with the match marked and in the middle of the transcript. The mark stays until the query changes or the search closes. A thread's own row just opens it.
  - Transcripts are read in the background when the search opens, and again only when a file has changed.

### 7.4 Main Panel: Claude Chat View
The panel has a header with the session title, the session state and the live branch. The state reads **Not working** (no turn yet), **Working…**, **Waiting for you**, **Done** (the last turn finished), **Stopped** (interrupted) or **Failed**. Transcript and composer sit in a centered column at most 760 px wide. With nothing selected, the panel offers **Add project** and, when there is a target worktree, **New session**.

1. **Transcript (virtualized list):**
   - **User messages:** full-width blocks on a `#F5F5F9` background.
   - **Assistant messages:** markdown via `gpui-component`'s `TextView`. Fenced code blocks have a copy button.
   - **Tool call cards:** a single collapsible line per tool call, expanding inline to show raw input and output. Output in the card is truncated to 64 KB with a "truncated" note. The collapsed line depends on the tool:

     | Tool | Collapsed line |
     | :--- | :--- |
     | `Read`, `Write` | `▸ <Tool> <relative path>` |
     | `Edit` | `▸ Edit <path> (+A −R)`, with line counts from `new_string` and `old_string` |
     | `Bash` | `▸ Bash: <first line of command>` |
     | `Grep`, `Glob` | `▸ <Tool> <pattern>` |
     | Anything else | `▸ <tool name>` |

     Each line has an icon for the tool type and a result mark. Two or more consecutive `Read` calls collapse into one "Read N files" line that expands to the individual cards. A failed tool result shows the card's mark in red. Messages from subagents (`parent_tool_use_id` set) appear inside the parent `Task` card, not in the main transcript.
   - **Question / permission cards** are interactive (§8.4).
   - **Plans:** an `ExitPlanMode` call is shown open, as a bordered markdown block labelled "Plan". While it waits, a card below offers **Approve plan** and **Keep planning**.
   - **Error cards:** the error text, the last 4 KB of stderr, and hints for known cases: not logged in, bypass mode disabled by policy (§8.6).
   - **Dividers:** "Interrupted" and "Session resumed".
   - **Scrolling:** the view auto-scrolls while it is at the bottom; scrolling up pauses auto-scroll.
2. **Composer:**
   - **Session settings:** under the text, three menus: model, effort and mode. They are disabled while a turn runs or waits. A change applies from the next prompt, which restarts the process with `--resume`.
     - The models and their effort levels come from the CLI's `initialize` answer, read once per app run by a process that sends no prompt (`--no-session-persistence --strict-mcp-config`). Earlier models sit in an **Older models** submenu. The effort menu is hidden for a model without effort levels.
     - Mode is **Auto** (`defaults.permission_mode`, or `bypassPermissions` if that is `plan`) or **Plan** (`plan`).
     - A pick is saved on the session and as `projects[].last_settings`, which every new session of the project copies. With no pick, no `--model` or `--effort` is passed and the mode follows `defaults.permission_mode`.
   - 3 lines tall, growing and shrinking with the text (wrapped lines included) up to 8 lines, then scrolling.
   - Unsent text is kept per session and saved (`sessions[].draft`).
   - **Commands and skills:** while the whole text is `/` and part of a name, a list above the composer shows what matches, names beginning as typed first. `↑`/`↓` move, `Enter` or `Tab` puts `/name ` in the text, `Escape` closes, and a click picks. `Enter` sends when the name is already typed in full or nothing matches. It shows at most 8 rows and scrolls.
     - The list is the `commands` of the CLI's `initialize` answer, asked in the worktree's folder by a process that sends no prompt (`--no-session-persistence --strict-mcp-config`), so project, user, plugin and built-in entries appear. It is kept per worktree and asked again when it is over a minute old.
     - Built-in commands that only work in an interactive terminal (`/clear`, `/config`, `/model`, …) are left out.
   - Multi-line text input. `Enter` sends and `Shift+Enter` inserts a newline.
   - While `Running`, the send button becomes **Stop** (`Cmd+.` does the same) and `Enter` does nothing. Typed text is kept.
   - While `Waiting`, the composer is disabled and the user answers in the card.
   - If the worktree is Missing or `claude` is unavailable, the composer is disabled and explains why.
3. **Status bar:** a fixed 28 px bar in the chrome color with a top border and 12 px muted text. Each metric is a Lucide icon plus data; path, branch and model lead, time and tokens sit at the right:
   - `18.4K in · 4.2K out`: cumulative tokens across all turns. "in" is the sum of `input_tokens + cache_creation_input_tokens + cache_read_input_tokens`; the tooltip shows the breakdown and the number of turns. Counts from 1,000 are abbreviated with `K` or `M`, here and in the tooltip.
   - `⏱ 12m 08s`: cumulative Claude working time, the sum of each turn's `duration_ms`.
   - `📁 ~/dev/hibob.worktrees/my-feature`: click copies the full path; `Cmd`+click reveals it in Finder.
   - `⎇ gregory-chris/my-feature`: the live branch.
   - `✦ <model>`: the model from the most recent `system/init` event.
   - `💲 ~$0.14 est.`: shown only when `ui.show_cost_estimate` is true. The CLI reports an estimated cost even under a subscription, so it is off by default.

### 7.5 Main Panel: Terminal View
- Renders the `alacritty_terminal` grid on a GPUI canvas in the monospace font, with 10,000 lines of scrollback.
- **Input:** while the terminal has focus, all keys are passed through, ahead of app and widget key bindings (`Tab`, `Shift+Tab`, `Escape`, `Ctrl` chords), including `Ctrl+C`, which sends `ETX` (on Windows, only when nothing is selected). Only `Cmd` chords stay with the app; click elsewhere to move focus out. `Ctrl+Shift+C` / `Ctrl+Insert` copy and `Ctrl+Shift+V` / `Shift+Insert` paste. On Windows, `Ctrl+C` also copies a selection and then clears it, `Ctrl+V` pastes (sending `0x16` when the clipboard has no text), and right-click copies the selection or pastes. `Cmd+C` copies the selection, or does nothing if nothing is selected. `Cmd+V` pastes, using bracketed paste if the shell has enabled it. Mouse selection and scroll-wheel scrollback are supported, and mouse events are forwarded when the app enables mouse mode.
- **Resize:** whenever the pane size changes, compute rows and columns from the cell size and resize the PTY.
- **Status bar:** the same 28 px bar as §7.4, with `📁 <worktree path>`, `⎇ <branch>`, and `PID <n>` or `exited <code>`.

### 7.6 Keyboard Shortcuts
| Shortcut | Action |
| :--- | :--- |
| `Cmd+N` | New Claude session in the target worktree (the selected item's worktree, or the selected worktree node). Disabled when there is no target. |
| `Cmd+T` | New terminal in the target worktree. |
| `Cmd+B` | Toggle the sidebar. |
| `Cmd+Shift+F` | AI Sessions: search all threads (§7.3). |
| `Cmd+.` | Stop the running Claude turn (Database tab: the running query). |
| `Cmd+1`, `Cmd+2`, … | Switch tabs, in the order shown. |
| `Cmd+Enter` | Database tab: run the query at the caret. |
| `Cmd+T`, `Cmd+W` (`Ctrl+T`, `Ctrl+W`) | Database tab: new query tab, close the query tab. There `Cmd+W` doesn't close the window. |
| `Ctrl+Tab`, `Ctrl+Shift+Tab` | Database tab: next, previous query tab. |
| `Tab`, `Ctrl+Space` | Database editor: accept a suggestion, show suggestions (database spec §5.1, §7). |
| Arrows, `Shift`+arrows, `Cmd+A`, `Cmd+C`, `Enter`, `Escape` | Database results grid: select, copy, open and close a value (database spec §8.3, §9). |
| `Cmd+W` / `Cmd+Q` | Close the window / quit. Trlui is single-window, so closing the window quits through §11.2. |

Off macOS these use `Ctrl+Shift+<letter>`, `Ctrl+.`, `Ctrl+1`… and `Ctrl+Enter`, and do not fire while a terminal has focus (§7.5).

The keys of the Code tab are in [its plan](../.tasks/code_editor/INDEX.md#keys).

---

## 8. Claude CLI Integration Protocol
Trlui speaks the CLI's bidirectional stream-json protocol, the same control protocol the official Claude Agent SDKs use. §15 lists the message shapes to check against the pinned CLI version.

### 8.1 Process Invocation
One long-running process per active session, started on the first prompt after creation, idle exit, stop, or app restart:
```bash
claude -p \
  --input-format stream-json \
  --output-format stream-json \
  --verbose \
  --include-partial-messages \
  --permission-mode <the session's mode, §7.4> \
  --model <session model>             # only when one was picked
  --effort <session effort>           # only when one was picked
  --allow-dangerously-skip-permissions  # in Plan, when Auto is bypassPermissions
  --permission-prompts host \
  --session-id <claude_session_id>    # when claude_session_started == false
  # or: --resume <claude_session_id>  # when claude_session_started == true
```
- **Process settings:**
  - `current_dir`: the worktree path.
  - Environment: the resolved login environment (§3.3).
  - stdin, stdout, and stderr are piped.
  - Unix: `process_group(0)`, so Stop and Kill reach every tool subprocess.
- **No `--bare`:** the CLI uses the user's subscription login, `~/.claude` settings, MCP servers, hooks, and `CLAUDE.md`.
- **`--permission-prompts host`:** permission requests and user questions come to Trlui over the control protocol (§8.4) instead of being denied silently.
- **`--permission-prompt-tool stdio`:** required in `-p` mode (verified on 2.1.353). Without it the CLI leaves `AskUserQuestion` and the plan-mode tools out of the session, so questions can never reach Trlui.
- **`defaults.permission_mode`:** one of `bypassPermissions` (default), `acceptEdits`, `auto`, `manual`, `dontAsk`, or `plan`.
- **Handshake:** right after spawn, Trlui sends `{"type":"control_request","request_id":"trlui-<n>","request":{"subtype":"initialize"}}` and waits for the matching `control_response`, with a 10 s timeout that counts as a spawn failure.
- **Prompts** go to stdin as a single line, never as a command-line argument:
  ```json
  {"type":"user","message":{"role":"user","content":[{"type":"text","text":"<prompt>"}]},"parent_tool_use_id":null,"session_id":"<claude_session_id>"}
  ```

### 8.2 Session Identity
- Trlui generates `claude_session_id` when the session is created and passes it with `--session-id` on the first spawn.
- When the first `system/init` event arrives, set `claude_session_started: true` and persist.
- Every `system/init` event carries a `session_id`. If it differs from the stored value (for example, the CLI made a copy because the session was already running elsewhere), replace the stored value and add a "Session resumed" divider. Later `--resume` calls always use the latest stored ID.

### 8.3 Output Parsing & State Mapping
Read stdout line by line on a background task. Unparseable lines are logged and skipped. Event handling:
- **`system` / `init`:** record `model` and the session ID (§8.2). The CLI emits `init` at the start of every turn, not only the first, so handle it idempotently.
- **`stream_event`:**
  - `message_start` opens a temporary assistant message.
  - `content_block_delta` with `text_delta` appends to the temporary text block.
  - Other stream events are ignored.
  - Deltas only update the temporary message; they are never written to the transcript.
- **`assistant`:** the complete message. It **replaces** the temporary message that has the same `message.id`, or is appended if none exists. Its `text` blocks become the final markdown; its `tool_use` blocks become tool cards keyed by `id`. The finalized message is written to the transcript (§10.2).
- **`user`, CLI-emitted:** `tool_result` blocks attach to the matching card by `tool_use_id`, marked as an error when `is_error` is set. Written to the transcript.
- **`control_request` / `can_use_tool`:** see §8.4.
- **`control_cancel_request`:** remove the pending card with that `request_id` and go back to `Running`.
- **`result`** ends the turn:
  - Read `usage` (`input_tokens`, `output_tokens`, `cache_read_input_tokens`, `cache_creation_input_tokens`), `duration_ms`, and `total_cost_usd`.
  - Add them to `stats` and write a `turn_end` record. `usage` is per turn, but `total_cost_usd` is cumulative for the life of the process (§15 #4): add only the difference from the previous `result` of the same process (the baseline starts at 0 on every spawn).
  - Set the status to `Idle`, or `Error` when `is_error` is true; then refresh the branch.
- **Process exit:**
  - Exit while a turn is running, not caused by Stop: `Error`, with an error card that includes the stderr tail.
  - Exit while idle: no status change; the next prompt respawns the process.

### 8.4 Questions & Permission Requests (`Waiting`)
When the CLI sends `{"type":"control_request","request_id":"<rid>","request":{"subtype":"can_use_tool","tool_name":"<name>","input":{...},"tool_use_id":"<id>"}}`, the status becomes `Waiting` and an interactive card appears inline:
- **`tool_name == "AskUserQuestion"`:**
  - The card shows each question with its options: single or multi-select, plus an "Other" free-text field.
  - **Submit** answers with `behavior: "allow"`. `updatedInput` is the original input plus `answers`, an object that maps each question text to the selected label(s), joined with `", "`, or the free text.
- **Any other tool:**
  - The card shows the tool name and a summary of its input in the tool card format.
  - **Allow** answers with `behavior: "allow"` and `updatedInput` set to the original input.
  - **Deny** answers with `behavior: "deny"` and `message: "Denied by user"`.

The response goes to stdin:
```json
{"type":"control_response","response":{"subtype":"success","request_id":"<rid>","response":{"behavior":"allow","updatedInput":{...}}}}
```
After answering, the status goes back to `Running`. The card stays in the transcript showing the decision (a `permission` record, §10.2). Persistent "always allow" rules are out of scope (§14).

**Plans (`tool_name == "ExitPlanMode"`):** **Approve plan** answers `allow` with the original input and `"updatedPermissions":[{"type":"setMode","mode":"<Auto mode>","destination":"session"}]`; without it the CLI falls back to `default` and asks before every tool. The session's mode becomes Auto; the project's last pick does not change. **Keep planning** answers `deny` with a message asking Claude to wait for feedback. The CLI reports mode changes as `system` / `status` with `permissionMode` (verified on 2.1.358), and the session's mode follows them.

### 8.5 Stop (Interrupt)
1. Deny any pending `can_use_tool` request.
2. Send `{"type":"control_request","request_id":"trlui-<n>","request":{"subtype":"interrupt"}}`.
3. Wait up to 5 s for the turn to end with a `result`. Then set the status to `Idle` and add an "Interrupted" divider. The `turn_end` record has status `interrupted`; usage is added only if the `result` included it.
4. If no `result` arrives in time, kill the process (§11.1), set the status to `Idle`, and add the "Interrupted" divider. The next prompt resumes with `--resume`.

The interrupt is a protocol message, so it works the same on every platform.

### 8.6 Known Failure Hints
Matched against the `result` error text and the stderr tail. Each match adds a hint to the error card:
- **Not logged in:** "Run `claude` in a terminal and sign in." with a button that opens a new terminal in this worktree.
- **Bypass permissions disabled by policy:** "Your organization disables bypass mode. Set `defaults.permission_mode` to `acceptEdits` or `manual` in `~/.trlui/config.json`."
- **`claude` binary not found or too old:** the same message as the startup banner (§2.1).

---

## 9. Terminal Engine
- **Spawn:** `alacritty_terminal::tty::new` with these options:
  - shell: `$SHELL`, resolved as in §3.3, with `-l` on Unix; on Windows `%COMSPEC%`;
  - working directory: the worktree path;
  - environment: the resolved environment plus `TERM=xterm-256color`, `COLORTERM=truecolor`, `TERM_PROGRAM=Trlui`, `COLORFGBG=0;15`. Colour queries (`OSC 4`, `10`, `11`, `12`) are answered with the light palette, so TUIs paint for a light background.
- **Event loop:** `alacritty_terminal`'s `EventLoop` runs PTY I/O on its own thread and feeds `Term`. Trlui's event listener handles `Wakeup` (repaint), `Title` (ignored, since titles are Trlui-controlled), `ClipboardStore` / `ClipboardLoad`, `PtyWrite`, and `ChildExit(code)` (§6.3).
- **Switching:** terminals keep running and buffering when not shown in the main panel. Switching back only repaints.

---

## 10. Persistence (`~/.trlui/`)

### 10.1 Layout
```text
~/.trlui/
├── config.json            # projects, worktrees, session metadata & stats, UI state
├── trlui.lock             # single-instance lock (held while the GUI runs)
├── trlui.sock             # IPC socket (runtime only)
├── databases.json         # database connections and Database tab state
├── code.json              # Code tab: chosen worktree and what is remembered per worktree
├── queries/<tab_id>.sql   # query text, one file per query tab
├── db_chats.json          # AI chats of the database connections (database spec §17)
├── db-chats/<id>.jsonl    # their transcripts, as §10.2
├── db-ai/                 # empty; where the database chats' claude runs
├── tmp/<ulid>.rows        # rows of large results, never kept across runs
├── logs/trlui.log         # tracing output
└── sessions/
    └── <session_id>.jsonl # display transcript, one record per line
```
`<session_id>` is the Trlui session `id`, e.g. `sess_01JG…`.

### 10.2 Transcript Records (`sessions/<id>.jsonl`)
Records are appended as they become final: complete messages, never streaming deltas. Each line is one JSON object with `t` (type) and `ts` (RFC 3339):
| `t` | Fields |
| :--- | :--- |
| `user` | `text` |
| `assistant` | `message_id`, `text` (markdown) |
| `tool_use` | `id`, `name`, `input`, `parent_tool_use_id` |
| `tool_result` | `tool_use_id`, `content` (truncated to 64 KB), `is_error` |
| `permission` | `request_id`, `tool_name`, `decision` (`allow` / `deny`), `answers` (optional) |
| `divider` | `kind` (`interrupted` / `resumed`) |
| `turn_end` | `status` (`ok` / `error` / `interrupted`), `duration_ms`, `usage`, `cost_usd`, `error` (optional) |

When loading, a malformed last line (from a crash mid-write) is ignored. Stats are **not** stored here; `config.json` is the only source of truth for stats.

### 10.3 Config Writes
- **Single writer:** all mutations go through `AppState`, which schedules a write debounced to 500 ms. Session-identity changes (§8.2) are flushed immediately.
- **Atomic write:** write `config.json.tmp`, `fsync` it, rename it over `config.json`, then `fsync` the directory.
- **Startup only:** config is read only at startup. Manual edits must be made while Trlui is not running, or they are overwritten. The app menu's **Open Config Folder** reveals `~/.trlui/`.
- **Corrupt file:** rename it to `config.json.corrupt-<timestamp>`, start with an empty config, and show a toast.
- **Newer version:** if `version` is greater than this build supports, show an error and quit without writing.

### 10.4 `config.json` Schema (version 1)
```json
{
  "version": 1,
  "ui": {
    "sidebar_width": 280.0,
    "sidebar_visible": true,
    "composer_height": 96.0,
    "window_bounds": { "x": 100, "y": 100, "width": 1280, "height": 820 },
    "show_cost_estimate": false,
    "active_tab": "sessions"
  },
  "defaults": {
    "branch_user_prefix": null,
    "permission_mode": "bypassPermissions",
    "claude_idle_timeout_minutes": 30,
    "claude_path": null,
    "git_path": null
  },
  "projects": [
    {
      "id": "proj_01JG...",
      "name": "hibob",
      "root_path": "/Users/gregory/dev/hibob",
      "base_remote": null,
      "default_branch": null,
      "last_settings": { "model": "opus", "effort": "low", "mode": "auto" },
      "worktrees": [
        {
          "id": "wt_01JG...",
          "path": "/Users/gregory/dev/hibob",
          "is_main": true,
          "created_by_trlui": false,
          "owns_branch": false,
          "show_archived": false,
          "collapsed": false,
          "sessions": []
        },
        {
          "id": "wt_01JH...",
          "path": "/Users/gregory/dev/hibob.worktrees/my-feature",
          "is_main": false,
          "created_by_trlui": true,
          "owns_branch": true,
          "show_archived": false,
          "collapsed": false,
          "sessions": [
            {
              "id": "sess_01JH...",
              "claude_session_id": "d8f3a1c0-5b2e-4c1a-9f0e-2a7b6c3d4e5f",
              "claude_session_started": true,
              "title": "Refactor auth middleware for multi-tenant",
              "title_is_custom": false,
              "archived": false,
              "created_at": "2026-12-22T15:00:00Z",
              "updated_at": "2026-12-22T15:14:22Z",
              "stats": {
                "turns": 6,
                "input_tokens": 18420,
                "output_tokens": 4210,
                "cache_read_tokens": 42000,
                "cache_creation_tokens": 9100,
                "turn_duration_ms": 728000,
                "cost_usd_estimate": 0.14,
                "last_model": "claude-sonnet-4-5"
              },
              "draft": "Also cover the tenant-less case",
              "settings": { "model": "sonnet", "effort": "high", "mode": "plan" }
            }
          ]
        }
      ]
    }
  ],
  "workspace": {
    "selected": { "terminal": 0 },
    "target": ["proj_01JG...", "wt_01JH..."],
    "collapsed": [],
    "terminals": [
      {
        "project": "proj_01JG...",
        "worktree": "wt_01JH...",
        "title": "zsh (1)",
        "index": 1,
        "cwd": "/Users/gregory/dev/hibob.worktrees/my-feature/src"
      }
    ]
  }
}
```
- **Workspace:** `selected` is `{"session": id}`, `{"terminal": position}` or `null`. `draft` is omitted when empty. Both `workspace` and `draft` are optional on load.
- **IDs:** `proj_`, `wt_`, or `sess_` followed by a ULID. `claude_session_id` is a UUID v4.
- **Paths:** absolute and canonical. `root_path` always equals the path of the worktree with `is_main: true`.
- **Nullable fields:**
  - `null` in `branch_user_prefix`, `base_remote`, or `default_branch` means auto-detect (§5.1, §5.2).
  - `null` in `claude_path` or `git_path` means look the binary up on the resolved `PATH`.
- **Stats:** `last_model` is `null` until the first `system/init` event. Other stats start at 0.
- **Settings:** `settings` and `last_settings` are optional on load, as is every field in them. `model` is a `--model` value, `effort` an `--effort` level, `mode` is `plan` or `auto`.
- **Not stored:** branch names (live, §5.6) and session status (§6.2).

---

## 11. Process Management & Shutdown

### 11.1 Stopping a Process
- **Claude process, turn running:** interrupt as in §8.5 steps 1–3, waiting up to 5 s. Then close stdin and wait 3 s for exit. If it is still running, send `SIGTERM` to the process group, wait 2 s, then `SIGKILL` (`nix::sys::signal::killpg`). On Windows, use `Child::kill`.
- **Claude process, idle:** close stdin and continue with the same timed escalation.
- **Terminal:** drop the PTY. Closing the master sends `SIGHUP` to the shell's session. If the child hasn't exited after 2 s, send `SIGKILL`.

### 11.2 Quit
The window frame runs this over all screens (§7):
1. If any screen has unfinished work, ask once, naming all of it. For Claude sessions alone: "N Claude sessions are still working. Quit anyway?"
2. Shut every screen down in parallel (AI Sessions stops each Claude process and terminal, §11.1; Database cancels its queries and downloads, waits up to 2 s for them, and closes its connections; a download removes its `.part` file). The total wait is bounded at 6 s; a screen that doesn't finish is killed without holding up the others.
3. Every screen saves its own files synchronously (`config.json`; the database files). Then remove the socket file and release the lock.

---

## 12. Packaging & macOS Integration

### 12.1 `Trlui.app`
`scripts/bundle-macos.sh`:
1. `cargo build --release -p trlui-app -p trlui-cli`
2. `cargo bundle --release -p trlui-app` builds `Trlui.app` with `CFBundleIdentifier = dev.trlui.Trlui` and `LSMinimumSystemVersion = 13.0`.
3. Copy the `trlui-cli` binary to `Trlui.app/Contents/Resources/bin/trlui`.
4. Ad-hoc sign with `codesign --force --deep -s - Trlui.app`.

Install the bundle in `/Applications/Trlui.app` so Spotlight indexes it. Developer ID signing and notarization are only needed for distribution (§14).

### 12.2 `trlui` Shell Command
The app menu item **Install 'trlui' Shell Command** offers two locations:
- **`~/.local/bin/trlui` (default, no admin rights).** Creates the symlink to `/Applications/Trlui.app/Contents/Resources/bin/trlui`, creating `~/.local/bin` if needed. If `~/.local/bin` isn't on the resolved `PATH` (§3.3), the confirmation shows the line to add to the shell profile.
- **`/usr/local/bin/trlui` (admin rights).** Creates the same symlink through an authorization prompt (`osascript … with administrator privileges`).

The CLI finds the bundle by canonicalizing `current_exe()`, so it works through the symlink.

---

## 13. Implementation Milestones
1. **Shell, config & single instance:**
   - Workspace crates; light-theme window with a resizable sidebar.
   - `config.json` load and atomic save; login environment resolution; tool version checks.
   - Lock, socket, and IPC protocol, plus the `trlui` CLI supporting `focus`. In dev builds the CLI launches the sibling binary.
2. **Projects & Git engine:**
   - Add and Remove Project; `OpenPath` via CLI; on-disk validation.
   - Live branch names with watchers.
   - User prefix and default-branch detection; worktree creation with fetch and `--no-track`.
   - Attach-existing fuzzy finder; worktree deletion with the branch-ownership rules.
3. **Claude sessions:**
   - Long-running stream-json process with handshake, `--session-id` / `--resume`, and parsing (temporary messages replaced by final ones).
   - Transcript JSONL and stats.
   - Status model; question and permission cards; interrupt; idle timeout.
   - Auto-title, rename, archive and unarchive, delete permanently; markdown and tool cards; status bar.
   - The checks in §15 must pass before this milestone is done.
4. **Terminals:** `alacritty_terminal` PTY and grid rendering, input and clipboard, resize, exit and restart, status bar.
5. **Packaging & polish:** bundle script, shell command installer, keyboard shortcuts, quit flow, failure hints, logging.

---

## 14. Explicit MVP Non-Goals
- No Git diff viewer, and no language servers in the Code tab.
- No dark mode or app theming. The only themes are the Code editor's light ones.
- No providers other than Claude; no API-key billing flows. Trlui relies on the existing `claude` login.
- No bare repositories (§4.1).
- No settings UI; configuration is edited in `config.json` while Trlui is closed.
- No persistent "always allow" permission rules from Trlui. Use Claude Code's own settings.
- No image or file attachments in the composer.
- No persistence of terminal processes or scrollback across restarts.
- No coordination between concurrent sessions editing the same worktree.
- No Developer ID signing, notarization, or auto-update.

---

## 15. Protocol Checks (required before Milestone 3 is done)
These shapes follow the Claude Agent SDK control protocol. Verify each one against the pinned CLI (≥ 2.1.352) with a scripted fixture run, and update §8 if anything differs:
1. The `initialize` control request is accepted, and `can_use_tool` requests arrive with `--permission-prompts host`, for both a permission-gated tool (in `manual` mode) and `AskUserQuestion` (in `bypassPermissions` mode).
2. The `AskUserQuestion` answer format (`updatedInput.answers` keyed by question text) is what the CLI expects.
3. The `interrupt` control request ends the turn with a `result` event, and `control_cancel_request` is sent for prompts that are pending when interrupted.
4. `usage` and `total_cost_usd` on `result` are **per turn**, not cumulative for the life of the process. If they turn out to be cumulative, store the last value seen per process and add only the difference to `stats`.
5. `--session-id <uuid>` on the first spawn followed by `--resume <uuid>` keeps the same `session_id` in `system/init`.

### 15.1 Verified results (claude 2.1.353, `scripts/verify-claude-protocol.sh`)
All five checks pass. Differences from the first draft of §8:
1. `initialize` is answered by a `control_response` with `request_id: "trlui-1"` (its payload lists slash commands; ignored). `can_use_tool` arrives for a gated tool in `manual` mode (`Write` was used; read-only `Bash` such as `echo` is auto-allowed). **`AskUserQuestion` is only offered when `--permission-prompt-tool stdio` is passed** in addition to `--permission-prompts host`; it was added to §8.1. Its `input` is `{"questions":[{"question","header","multiSelect","options":[{"label","description"}]}]}`.
2. `updatedInput = input + {"answers": {"<question text>": "<label>"}}` is accepted and Claude reports the answer.
3. `interrupt` ends the turn with a `result` that has `is_error: true` and `subtype: "error_during_execution"`; Trlui must treat that `result` as `interrupted`, not as an error, when a Stop is in flight. A prompt left pending at interrupt time gets a `control_cancel_request` with its `request_id`. Denying pending prompts first (§8.5 step 1) also ends the turn cleanly.
4. `usage` is **per turn**. `total_cost_usd` is **cumulative for the process** (it equals `modelUsage.<model>.costUSD`, which sums all turns so far, and resets after a respawn). `TurnStatsAccumulator::default()` encodes this.
5. `--session-id <uuid>` and then `--resume <uuid>` keep the same `session_id` in `system/init`.
Other observations: `system/init` repeats every turn; stdout also carries `system` (`hook_*`, `status`, `session_state_changed`, `commands_changed`, `thinking_tokens`) and `rate_limit_event` lines, which Trlui ignores.
