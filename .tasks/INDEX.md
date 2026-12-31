# Trlui Implementation Tasks Index

This folder splits the [Trlui Implementation Plan](../.foundation/trlui_implementation_plan.md) (based on [Trlui Technical Specification](../.foundation/trlui_technical_specification.md), Rev 2) into **8 self-contained, implementable, and testable units**.

---

## Progress Tracker

Update the **Status** column as you work (`Not Started` → `In Progress` → `Done`).

| Done | ID | Task | Wave | Depends On | Parallel With | Status |
| :---: | :--- | :--- | :---: | :--- | :--- | :--- |
| [x] | **01** | [Workspace Foundation, Config, Env, IPC & CLI](./01-foundation-config-env-ipc-cli.md) | 1 | — | — | Done |
| [x] | **02** | [Git Engine (`trlui-core::git`)](./02-git-engine.md) | 2 | 01 | 03, 04 | Done |
| [x] | **03** | [Claude Protocol Runtime & Transcript Store](./03-claude-runtime-and-transcripts.md) | 2 | 01 | 02, 04 | Done |
| [x] | **04** | [GPUI App Shell, Theme & Layout Frame](./04-gpui-shell-and-theme.md) | 2 | 01 | 02, 03 | Done |
| [x] | **05** | [Projects, Worktrees UI, `HEAD` Watcher & Sidebar](./05-projects-worktrees-sidebar-ui.md) | 3 | 02, 04 | — | Done |
| [ ] | **06** | [Claude Session Entity & Chat View UI](./06-claude-chat-ui.md) | 4 | 03, 05 | 07 | In Progress |
| [ ] | **07** | [Embedded Terminal Engine & Terminal View](./07-embedded-terminal.md) | 4 | 05 | 06 | In Progress |
| [ ] | **08** | [Shortcuts, Menu, 6 s Quit, macOS Bundle & CLI Installer](./08-shortcuts-quit-macos-packaging.md) | 5 | 06, 07 | — | In Progress |
| [x] | **09** | [Visual Redesign](./09-visual-redesign.md) | 6 | 06, 07, 08 | — | Done |
| [x] | **10** | [Per-session Model, Effort & Mode](./10-session-model-effort-mode.md) | 7 | 06, 09 | — | Done |
| [x] | **11** | [Database Engine and SQLite](./11-database-engine-sqlite.md) | 8 | 01 | — | Done |
| [ ] | **12** | [Independent Screens and Database Tab](./12-database-tab-ui.md) | 9 | 11 | 13 | In Progress |
| [x] | **13** | [PostgreSQL Driver](./13-database-postgresql.md) (needs a test server) | 9 | 11 | 12 | Done |
| [ ] | **14** | [Results, Suggestions and Finish](./14-database-results-suggestions.md) | 10 | 12, 13 | — | In Progress |
| [x] | **15** | [Fold Worktrees, 8 Recent Sessions, Reorder Projects](./15-sidebar-fold-limit-reorder.md) | 11 | 05, 06, 09 | — | Done |
| [ ] | **16** | [Query Tabs in the Database Screen](./16-database-query-tabs.md) | 12 | 12, 13, 14 | — | In Progress |
| [x] | **17** | [Variables in Database Queries](./17-database-query-variables.md) | 13 | 11–14, 16 | — | Done |
| [x] | **18** | [Open in Code, Nested Variables and Code Tab Improvements](./18-improvements.md) | 14 | 15–17 | — | Done |
| [x] | **19** | [Search in Threads](./19-thread-search.md) | 15 | 06, 15 | — | Done |
| [x] | **20** | [Code Editor Themes](./20-editor-themes.md) | 16 | C3 | — | Done |
| [x] | **21** | [Database AI Chat](./21-database-ai-chat.md) | 16 | C4 | — | Done |
| [ ] | **22** | [Screen Improvements](./22-screen-improvements.md) | 17 | 17–21 | — | In Progress |

The Code tab has its own plan and statuses in [`code_editor/INDEX.md`](./code_editor/INDEX.md).

Tasks 11–14, 16 and 17 implement the [Database Client Specification](../.foundation/trlui_database_client_specification.md). Each file is a complete plan; no separate `.plan.md` is needed.

---

## Dependency Graph

```text
                       ┌──────────────────────┐
                       │ 01 Foundation,       │
                       │    Config, Env,      │  Wave 1
                       │    IPC & CLI         │
                       └──────────┬───────────┘
                                  │
           ┌──────────────────────┼──────────────────────┐
           ▼                      ▼                      ▼
┌────────────────────┐ ┌────────────────────┐ ┌────────────────────┐
│ 02 Git Engine      │ │ 03 Claude Runtime  │ │ 04 GPUI App Shell  │  Wave 2
│    (trlui-core)    │ │    & Transcripts   │ │    & Theme         │  (3-way parallel)
└─────────┬──────────┘ │    (trlui-core)    │ └─────────┬──────────┘
          │            └─────────┬──────────┘           │
          └──────────────────────┼──────────────────────┘
                                 │  (02 + 04)
                                 ▼
                       ┌──────────────────────┐
                       │ 05 Projects,         │  Wave 3
                       │    Worktrees UI,     │
                       │    HEAD Watcher &    │
                       │    Sidebar Tree      │
                       └──────────┬───────────┘
                                  │
                   ┌──────────────┴──────────────┐
                   ▼ (03 + 05)                   ▼ (05)
        ┌────────────────────┐        ┌────────────────────┐
        │ 06 Claude Chat UI  │        │ 07 Embedded        │  Wave 4
        │    & SessionEntity │        │    Terminal        │  (2-way parallel)
        └─────────┬──────────┘        └─────────┬──────────┘
                  └──────────────┬──────────────┘
                                 ▼
                       ┌──────────────────────┐
                       │ 08 Shortcuts, Menu,  │  Wave 5
                       │    6 s Quit, macOS   │
                       │    Bundle & Installer│
                       └──────────────────────┘
```

---

## Parallel Execution Guide

### Wave 1 — Serial Bootstrap
- **Run:** `01` alone.
- **Why:** Creates the Cargo workspace, pinned dependencies, `trlui-core` base types (`ids`, `paths`, `error`, `config`, `env`, `ipc`, `logging`), and `trlui-cli`. Every downstream task builds on this.

### Wave 2 — Up to 3 Tasks in Parallel (`02`, `03`, `04`)
- **Run simultaneously** (e.g., in separate git worktrees or agent sessions):
  - `02` works exclusively in `crates/trlui-core/src/git/` and `crates/trlui-core/tests/git_integration_tests.rs`.
  - `03` works exclusively in `crates/trlui-core/src/{claude,transcript}/`, `crates/trlui-core/examples/protocol_probe.rs`, `crates/trlui-core/tests/claude_protocol_tests.rs`, `crates/trlui-core/tests/bin/fake_claude.rs`, and `scripts/verify-claude-protocol.sh`.
  - `04` works exclusively in `crates/trlui-app/`.
- **Merge touchpoint:** Only `crates/trlui-core/src/lib.rs` (one `pub mod git;` line from `02`, `pub mod claude; pub mod transcript;` lines from `03`). Trivial to merge.
- **Early risk reduction:** Starting `03` in Wave 2 runs the mandatory **§15 Live Claude CLI Protocol Probe** early so any protocol discrepancies are caught before UI work begins.

### Wave 3 — Unblock UI Integrations
- **Run:** `05` once **both `02` and `04`** are merged (does **not** have to wait for `03`).
- **Why:** Wires `trlui-core::git` into `AppState`, builds the full sidebar tree, `HEAD` watcher, and worktree modals, and establishes the target-worktree + main-panel selection contract used by both Chat (`06`) and Terminal (`07`).

### Wave 4 — Up to 2 Tasks in Parallel (`06`, `07`)
- **Run simultaneously** once `05` is merged (`06` also requires `03` to be merged):
  - `06` owns `crates/trlui-app/src/state/session_entity.rs` and `crates/trlui-app/src/ui/chat/*`.
  - `07` owns `crates/trlui-app/src/state/terminal_entity.rs` and `crates/trlui-app/src/ui/terminal/*`.
- **Merge touchpoints:** Small wiring hooks in `crates/trlui-app/src/state/app_state.rs`, `crates/trlui-app/src/ui/workspace.rs`, and `crates/trlui-app/src/ui/sidebar/item_row.rs`. Keep each task's additions cleanly separated by domain (`sessions` vs `terminals`) for clean merges.

### Wave 5 — Final Integration & Release Packaging
- **Run:** `08` once **both `06` and `07`** are merged.
- **Why:** Wires global shortcuts across sidebar/chat/terminal, implements the unified 6 s parallel Quit flow across all Claude sessions and terminals, builds the signed `Trlui.app` bundle, adds the `'trlui'` CLI installer modal, and executes the final macOS acceptance QA pass.

### Waves 8–10 — Database client
- **Wave 8:** `11` alone. It creates `crates/trlui-db` and the interfaces the others build on.
- **Wave 9:** `12` and `13` can run at the same time, in separate worktrees. `12` owns `crates/trlui-app/`; `13` owns `crates/trlui-db/src/driver/postgres.rs`, its tests and `scripts/test-postgres.sh`.
- **Merge touchpoints:** the version in `Cargo.toml` and `Cargo.lock` (whichever merges second bumps from the merged value), this index, and the spec's check table.
- **Wave 10:** `14` once both are merged.

---

## Core Architectural Invariants (Apply to Every Task)

1. **Strict `trlui-core` / `trlui-app` separation:** `trlui-core` and `trlui-cli` must **never** depend on `gpui`, `gpui-component`, or `alacritty_terminal`.
2. **No `tokio`:** Use GPUI's `smol` executor family (`smol::process`, `smol::channel`, `smol::Timer`).
3. **Single writer for `config.json`:** Only `AppState` mutates persisted state and drives the debounced/atomic writer.
4. **Fail-closed destructive safety:** Never remove the main worktree; never delete directories outside `<main>.worktrees/`; never overwrite unknown future `config.json` versions.
5. **MVP discipline:** Honor all non-goals in Spec §14 (no editor, no diff viewer, no dark mode, no settings UI, no bare repos, no persistent "always allow" rules, no terminal persistence).

---

## Spec Traceability Matrix

| Spec Section | Requirement Summary | Task |
| :--- | :--- | :---: |
| §2.1–§2.4 | Toolchain, crate pins, workspace layout, threading model | 01, 04 |
| §3.1–§3.3 | Binaries, GUI startup sequence, login env resolution | 01, 04 |
| §3.4–§3.5 | `trlui [path]` CLI, detached launch, NDJSON IPC v1 | 01, 05 |
| §4.1–§4.4 | `OpenPath`, Add/Remove Project, On-disk validation (`Missing`, `Prune`) | 02, 05 |
| §5.1–§5.2 | User prefix (`deunicode`), base remote, 6-step default branch | 02 |
| §5.3 | New Worktree validation, pre-checks, fetch + fallback, `--no-track` | 02, 05 |
| §5.4 | Attach Existing Worktree fuzzy modal (`nucleo-matcher`) | 05 |
| §5.5 | Delete Worktree stats, branch checkbox rules, locked 2nd confirm, 6-step delete | 02, 05 |
| §5.6 | Live branch names, `HEAD` watcher (200 ms debounce), refresh triggers | 02, 05 |
| §6.1–§6.2, §6.4 | Session lifecycle, auto-title, statuses, crash `Interrupted` divider, concurrency | 03, 06 |
| §6.3, §9 | Terminal lifecycle, `<shell> (N)`, exit/restart, `alacritty_terminal` bridge | 07 |
| §7.1–§7.3 | Light theme tokens, 2 resizable panels, Sidebar tree & selection | 04, 05 |
| §7.4 | Claude Chat View (transcript, markdown, tool cards, subagents, composer, status bar) | 06 |
| §7.5 | Terminal View (canvas, input, clipboard, bracketed paste, mouse, resize, status bar) | 07 |
| §7.6 | Keyboard shortcuts (`Cmd+N`, `Cmd+T`, `Cmd+B`, `Cmd+.`, `Cmd+W`/`Cmd+Q`) | 08 |
| §8.1–§8.6 | Claude CLI spawn, handshake, session IDs, parsing, `can_use_tool`, Stop, failure hints | 03, 06 |
| §10.1–§10.4 | `~/.trlui/` layout, JSONL transcript, atomic config writer, schema v1 | 01, 03 |
| §11.1–§11.2 | Process stop escalation & bounded 6 s Quit flow | 03, 07, 08 |
| §12.1–§12.2 | `scripts/bundle-macos.sh`, `Trlui.app`, `'trlui'` shell command installer | 08 |
| §15 | 5 mandatory live Claude CLI protocol checks | 03 |
| DB spec §2, §6, §7.4, §8.4–§8.5 (writers), §11 | SQL text handling, storage, SQLite, export writers | 11 |
| DB spec §3–§6, §8.2, §8.6, §10 | Tabs, connections, editor, running, results table | 12 |
| DB spec §4.2–§4.3, §6.4–§6.6, §7.4, §14.2 | PostgreSQL | 13 |
| DB spec §7–§9, §12, §14.3 | Suggestions, copying, value panel, JSON view, download, quit | 14 |
| DB spec §1.3, §4.1, §5, §11 (changed by the task) | Independent query tabs per connection | 16 |
| DB spec §6.8 | Variables in queries | 17 |
