# Task 01: Workspace Foundation, Config, Env, IPC & CLI

- **Wave:** 1 (Serial bootstrap — unblocks Tasks 02, 03, 04)
- **Depends On:** None
- **Spec Coverage:** §2.1–§2.4, §3.1–§3.5, §10.1, §10.3, §10.4
- **Plan Reference:** M1.1, M1.2, M1.3, M1.4, M1.5 ([`trlui_implementation_plan.md`](../.foundation/trlui_implementation_plan.md))
- **Status:** Done

---

## Goal

Bootstrap the Cargo workspace (`trlui-core`, `trlui-cli`, and stub `trlui-app`), implement the foundational headless modules in `trlui-core` (paths, IDs, errors, rotating logging, atomic Config v1 persistence, login shell environment & tool version checks, single-instance lock, and NDJSON IPC v1 server/client), and deliver the complete `trlui-cli` binary.

---

## Architectural Invariants

- `trlui-core` and `trlui-cli` must **never** depend on `gpui`, `gpui-component`, `alacritty_terminal`, or `tokio`.
- All async operations run on `smol`.
- All path resolution in `TrluiPaths` must support an injectable base directory so unit tests never touch the user's real `~/.trlui/`.

---

## Files to Create

```text
Cargo.toml
crates/trlui-core/Cargo.toml
crates/trlui-core/src/lib.rs
crates/trlui-core/src/error.rs
crates/trlui-core/src/ids.rs
crates/trlui-core/src/paths.rs
crates/trlui-core/src/logging.rs
crates/trlui-core/src/config/mod.rs
crates/trlui-core/src/config/store.rs
crates/trlui-core/src/env/mod.rs
crates/trlui-core/src/env/versions.rs
crates/trlui-core/src/ipc/mod.rs
crates/trlui-core/src/ipc/lock.rs
crates/trlui-core/src/ipc/protocol.rs
crates/trlui-core/src/ipc/server.rs
crates/trlui-core/src/ipc/client.rs
crates/trlui-core/tests/config_tests.rs
crates/trlui-core/tests/ipc_tests.rs
crates/trlui-cli/Cargo.toml
crates/trlui-cli/src/main.rs
crates/trlui-cli/src/launcher.rs
crates/trlui-app/Cargo.toml          # Stub package with pinned deps & bundle metadata
crates/trlui-app/src/main.rs         # Minimal placeholder main() so workspace builds
```

---

## Detailed Tasks

### 1. Cargo Workspace & Pinned Dependencies (M1.1)
1. Configure root `Cargo.toml` with `edition = "2024"`, `rust-version = "1.100"`, and exact `[workspace.dependencies]` versions from Spec §2.2:
   - `gpui = "=0.3.0"`, `gpui-component = "1.1.0"`, `smol = "2.0"`, `alacritty_terminal = "0.26.0"`, `interprocess = "2.4"`, `nucleo-matcher = "0.3.1"`, `notify = "9.0"`, `serde = { version = "1.0", features = ["derive"] }`, `serde_json = "1.0"`, `ulid = "3.0"`, `uuid = { version = "1.29", features = ["v4", "serde"] }`, `chrono = { version = "0.4", features = ["serde"] }`, `dirs = "7.0"`, `same-file = "1.0.6"`, `which = "8.0"`, `deunicode = "1.6"`, `anyhow = "1.0"`, `thiserror = "2.0"`, `tracing = "0.1"`.
   - Under `[target.'cfg(unix)'.dependencies]`: `nix = { version = "0.32", features = ["signal", "process"] }`.
2. Add `[package.metadata.bundle]` in `crates/trlui-app/Cargo.toml`:
   - `name = "Trlui"`, `identifier = "dev.trlui.Trlui"`, `icon = ["../../assets/icons/Trlui.icns"]`, `osx_minimum_system_version = "13.0"`.
3. Implement typed IDs (`ids.rs`): `ProjectId` (`proj_<ULID>`), `WorktreeId` (`wt_<ULID>`), `SessionId` (`sess_<ULID>`), and `ClaudeSessionId` (`uuid::Uuid` v4).
4. Implement `TrluiPaths` (`paths.rs`) resolving `~/.trlui/` via `dirs::home_dir()` (plus `TrluiPaths::from_base(PathBuf)` for tests):
   - `config_path()` → `config.json`
   - `lock_path()` → `trlui.lock`
   - `default_socket_path()` → `trlui.sock`
   - `socket_pointer_path()` → `trlui.sockpath`
   - `logs_dir()` → `logs/`
   - `sessions_dir()` → `sessions/`
   - `session_transcript_path(id)` → `sessions/<id>.jsonl`
   - `shorten_tilde(path)` helper for UI display.
   - `is_strict_descendant(candidate, container)` (canonicalizing parent components without following leaf symlinks out of `container`) so Task 02 can reuse it cleanly.
5. Implement rotating log writer (`logging.rs`): `~/.trlui/logs/trlui.log`, rotate at ≥ 5 MB, retain 3 files (`trlui.log`, `trlui.log.1`, `trlui.log.2`), wired to `tracing`. Create `logs/` and `sessions/` dirs on init.

### 2. Config Schema v1 & Atomic Persistence (M1.2)
1. Implement `SUPPORTED_CONFIG_VERSION: u32 = 1` and full schema structs (`Config`, `UiConfig`, `WindowBounds`, `DefaultsConfig`, `PermissionMode`, `Project`, `Worktree`, `Session`, `SessionStats`):
   - `UiConfig` defaults: `sidebar_width = 280.0`, `sidebar_visible = true`, `composer_height = 96.0`, `window_bounds = None`, `show_cost_estimate = false`.
   - `DefaultsConfig` defaults: `branch_user_prefix = None`, `permission_mode = PermissionMode::BypassPermissions`, `claude_idle_timeout_minutes = 30`, `claude_path = None`, `git_path = None`.
   - Branch names and runtime session statuses (`Idle`/`Running`/`Waiting`/`Error`) are **never** serialized into `config.json`.
   - Tolerate missing optional fields via `#[serde(default)]`.
2. Implement `ConfigStore::load(paths) -> Result<LoadOutcome, ConfigLoadError>`:
   - Missing file → `LoadOutcome::Loaded(Config::default())`.
   - Existing file → **two-pass parse**: first peek `{ "version": u32 }`. If `version > 1`, return `Err(ConfigLoadError::UnsupportedVersion { found, supported: 1 })` **without** touching disk.
   - On JSON/schema parse error → rename `config.json` to `config.json.corrupt-<YYYYMMDDTHHMMSSZ>` and return `LoadOutcome::RecoveredFromCorruption { config: Config::default(), backup_path }`.
3. Implement `ConfigStore::save_atomic(paths, &config)`:
   - Pretty JSON (`serde_json::to_vec_pretty`) → write `config.json.tmp` → `file.sync_all()` → `std::fs::rename(tmp, config.json)` → on Unix, open `~/.trlui/` directory and `dir.sync_all()`.

### 3. Login Environment Resolution & Tool Version Checks (M1.3)
1. Shell resolution order (§3.3): `$SHELL` → Unix passwd lookup (`nix::unistd::User::from_uid`) → `/bin/zsh` (macOS) / `/bin/sh` (Linux).
2. `resolve_login_env()` (async on `smol`):
   - Windows: return current process env map.
   - Unix: spawn `<shell> -l -i -c 'printf "\0__TRLUI_ENV__\0"; env -0'` with null stdin, piped stdout/stderr, 10 s timeout (`smol::Timer`).
   - Extract bytes after `\0__TRLUI_ENV__\0` marker (ignoring noisy login banners before the marker), split on `\0`, parse `KEY=VALUE` on first `=`.
   - On failure/non-zero exit/missing marker/timeout: log warning, clone `std::env::vars()`, prepend `/opt/homebrew/bin:/usr/local/bin:<home>/.local/bin` to `PATH`.
3. Binary lookup: honor `defaults.git_path` / `defaults.claude_path`; else `which::which_in(bin, resolved_env.get("PATH"), cwd)`.
4. Version probes:
   - `<git> --version` → parse `git version X.Y.Z` → require `>= (2, 36, 0)`.
   - `<claude> --version` → parse first semver-like `X.Y.Z` → require `>= (2, 1, 352)`.
   - Return `ToolchainStatus { env, git: ToolCheck, claude: ToolCheck }` where `ToolCheck` is `Ok { path, version } | Missing | TooOld { path, found, minimum }`.

### 4. Single-Instance Lock & IPC v1 Server/Client (M1.4)
1. `InstanceLock::try_acquire(paths)`: open `~/.trlui/trlui.lock` (creating parent dirs), call `File::try_lock()`. Return `Acquired(InstanceLock)` (held open until drop) or `AlreadyRunning`.
2. Socket path resolution (§3.2):
   - Unix: if `default_socket_path().as_os_str().as_encoded_bytes().len() < 104`, bind `~/.trlui/trlui.sock` and remove stale `trlui.sockpath`. Otherwise use `$TMPDIR/trlui-<uid>.sock` and write that path to `~/.trlui/trlui.sockpath`.
   - Windows: `interprocess` named pipe (`trlui-<username>` or `trlui`).
   - Server startup (while holding lock): unlink stale socket file before binding.
   - Client lookup: read `trlui.sockpath` if present, else `trlui.sock`.
3. NDJSON v1 protocol (`protocol.rs`):
   - Requests: `{"v":1,"type":"focus"}` and `{"v":1,"type":"open_path","path":"..."}`.
   - Unknown `v != 1` or unknown `type` replies cleanly with `{"ok":false,"error":"Unsupported IPC version or message type"}` without dropping the server loop.
   - One request, one response per connection; cap incoming line length at 64 KB.
4. Async `IpcServer::start` on `smol` forwarding `(IpcRequest, oneshot::Sender<IpcResponse>)` to a handler channel.
5. `IpcClient::send` with 10 s response timeout.

### 5. `trlui-cli` Binary (M1.5)
1. CLI argument parsing:
   - No args → `focus`.
   - One positional `<path>` → `std::fs::canonicalize` (on error, stderr `trlui: <path>: no such file or directory`, exit `1`); run `git -C <path> rev-parse --show-toplevel` (on error, stderr `trlui: <path> is not inside a Git working tree`, exit `1`); prepare `open_path`.
   - Support `-h`/`--help` and `-V`/`--version`.
2. Connect & send (10 s response timeout):
   - If connected: send request, read response; `ok: true` → exit `0`; else print `error` to stderr, exit `1`.
   - If connection refused / socket missing → detached GUI launch (`launcher.rs`):
     - macOS bundled: if `canonicalize(current_exe())` is `<App>.app/Contents/Resources/bin/trlui`, run `open -a <App>.app`.
     - Otherwise: locate sibling `trlui-app` next to `current_exe()`, spawn detached (`setsid` via `pre_exec` on Unix; `CREATE_NEW_PROCESS_GROUP | DETACHED_PROCESS` on Windows; stdio null).
   - Poll socket every 100 ms up to 15 s; once connected, send request. On timeout: stderr `trlui: timed out waiting for Trlui to start`, exit `1`.

---

## Testing & Verification

1. **Dependency tree audit:** Run `cargo tree -p trlui-core` and `cargo tree -p trlui-cli` and verify **zero** `gpui`, `alacritty_terminal`, or `tokio` crates appear.
2. **Unit & integration tests (`cargo test -p trlui-core -p trlui-cli`):**
   - `config_tests.rs`: v1 roundtrip, defaults, v2 refusal leaving disk untouched, corrupt JSON rename to `config.json.corrupt-<ts>`, atomic write integrity.
   - `env` tests: `\0__TRLUI_ENV__\0` extraction with noisy stdout prefix, fallback PATH prepending, Git boundary versions (`2.35.9` fail / `2.36.0` pass), Claude boundary versions (`2.1.351` fail / `2.1.352` pass).
   - `paths` tests: tilde shortening, `is_strict_descendant` including `..` traversal and symlink escape rejection.
   - `logging` test: rotation at size threshold retains max 3 files.
   - `ipc_tests.rs`: `InstanceLock` contention, v1 `focus` & `open_path` roundtrip, unknown version/type error response, socket path > 103 bytes fallback to `$TMPDIR` + `trlui.sockpath`, oversized line rejection.
   - `trlui-cli` arg validation tests: nonexistent path exit 1, non-git dir exit 1, `--help`/`--version`.

---

## Definition of Done

- [x] Workspace builds cleanly (`cargo check --workspace`).
- [x] `trlui-core` and `trlui-cli` have zero `gpui` / `tokio` dependencies.
- [x] All unit and integration tests for config, env, paths, logging, IPC, and CLI pass.
- [x] Update status to `Done` in [`INDEX.md`](./INDEX.md).
