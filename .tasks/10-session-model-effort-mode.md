# Task 10 — Per-session model, effort and mode

**Depends on:** 06, 09. **Spec:** §7.4, §8.1, §8.4, §10.4.

## Goal
Each Claude session has its own model, effort and mode (Plan or Auto). A new session
starts with the last pick made in its project.

## Behavior
- A row under the composer text: model, effort, mode. Locked while a turn runs or waits.
- A change applies from the next prompt and keeps the conversation (`--resume`).
- A pick is saved on the session and as the project's last pick (any worktree).
- No pick (new project, existing sessions): Claude's default model and effort, Auto.
- **Auto** is `defaults.permission_mode` (default `bypassPermissions`; if that is `plan`,
  `bypassPermissions`). **Plan** is `--permission-mode plan`.
- A finished plan shows as markdown with **Approve plan** and **Keep planning**.
  Approve switches the session to Auto and Claude continues. It does not change the
  project's last pick.
- The model list and each model's effort levels come from the CLI. A model without
  effort support hides the effort control.

## Verified against claude 2.1.358
- `initialize` answers with `models[]`: `value`, `displayName`, `supportsEffort`,
  `supportedEffortLevels`, `overflow` (older models).
- `ExitPlanMode` arrives as `can_use_tool` with `input.plan`.
- Allowing it with `updatedPermissions:[{type:"setMode",mode,destination:"session"}]`
  switches mode. Without it the session falls back to `default` and prompts per tool.
- Switching to bypass from plan was tested with `--allow-dangerously-skip-permissions`.
- Mode changes are reported as `system` / `status` with `permissionMode`.
- `--resume` works with a different `--model` and `--effort`, same session id.
- An unknown model ends the turn with an error `result`; resuming with a good one works.

## Design
| Piece | Change |
| :--- | :--- |
| `trlui-core/config` | `SessionMode {Plan, Auto}`; `SessionSettings {model, effort, mode}` (all optional); `Session.settings`, `Project.last_settings`; `DefaultsConfig::cli_mode(mode)`. Schema stays version 1. |
| `trlui-core/claude/process` | `SpawnOptions.model`, `.effort`, `.allow_bypass` → `--model`, `--effort`, `--allow-dangerously-skip-permissions`. `ClaudeProcess::allow_with_mode`. |
| `trlui-core/claude/protocol` | `Incoming::ModeChanged`; `allow_response_with_mode`; `parse_models`. |
| `trlui-core/claude/models` (new) | One-off handshake-only process that returns the model list, then exits. No prompt, no transcript, no MCP servers. |
| `trlui-app/state` | Fetch the list once the toolchain is ready. New and reused empty sessions copy `last_settings`. `SessionEntity` remembers what its process was launched with and restarts it when the next prompt's settings differ. |
| `trlui-app/ui/chat` | `settings_bar.rs` (three dropdown buttons); plan markdown in the `ExitPlanMode` tool card; plan buttons in its prompt card. |

Rejected: switching a live process with control messages. There is none for effort, so a
restart is needed anyway and one path is simpler.

## Steps (test first in each)
1. Config types. Tests: round-trip; old config loads with no settings; `cli_mode` table.
2. Spawn arguments. Tests: flags present only when set; bypass flag only for Plan when
   Auto is bypass.
3. Protocol. Tests: model list parse; status → `ModeChanged`; approve response shape.
4. Model fetch, tested against `fake_claude`.
5. App state: copy last pick to new and reused sessions; `set_session_settings`.
6. Session entity: restart on changed settings; approve and keep-planning.
7. UI: settings row, plan card.
8. Spec updates (§7.4, §8.1, §8.4, §10.4), this task file, `.tasks/INDEX.md`.

## Definition of Done
- [x] `cargo test --workspace` and `cargo clippy --workspace` pass.
- [x] Two sessions in one project keep different model, effort and mode (config round-trip and registry tests).
- [x] A new session copies the project's last pick.
- [x] Changing the model mid-conversation keeps the conversation.
- [x] Plan → Approve builds without permission prompts.
- [x] Screenshot checked next to the existing chat view (UI style rule).

Verification: `cargo test --workspace`; `cargo test -p trlui-app live_ -- --ignored` (real CLI:
model change keeps the conversation, approved plan builds with no further prompt); menus,
plan card and new-session copy checked by screenshot on Windows.

Not checked: macOS; the plan approval buttons by mouse (the live test calls the same method).
