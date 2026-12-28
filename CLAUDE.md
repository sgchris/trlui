# Trlui — Claude Agent Instructions

Trlui is a minimal native (GPUI) desktop wrapper for Git worktrees, Claude Code sessions, and local terminals. AI logic stays in the `claude` CLI; Trlui owns layout, worktrees, process lifecycle, and session metadata.

## Source of truth

1. **Spec:** [`.foundation/trlui_technical_specification.md`](.foundation/trlui_technical_specification.md) (Rev 2)
2. **Plan:** [`.foundation/trlui_implementation_plan.md`](.foundation/trlui_implementation_plan.md)
3. **Database spec:** [`.foundation/trlui_database_client_specification.md`](.foundation/trlui_database_client_specification.md) (the Database tab; wins over the spec there)
4. **Code tab spec:** [`.foundation/trlui_code_editor_specification.md`](.foundation/trlui_code_editor_specification.md) (the Code tab; wins over the spec there)
5. **Tasks:** [`.tasks/INDEX.md`](.tasks/INDEX.md) and the numbered task files under `.tasks/`
6. **Code tab tasks:** [`.tasks/code_editor/INDEX.md`](.tasks/code_editor/INDEX.md) (its plan and statuses)

Implement from the active task file. Do not invent features outside the spec. If the task and spec disagree, follow the spec and note the mismatch.

## Workspace layout

```text
crates/trlui-core/   # headless: config, git, paths, IPC, claude protocol, transcripts
crates/trlui-cli/    # `trlui` CLI only (depends on trlui-core)
crates/trlui-app/    # GUI (gpui); depends on trlui-core
crates/trlui-db/     # headless database client; depends on trlui-core
crates/trlui-code/   # headless core of the Code tab; depends on trlui-core
```

## How to work

1. Pick the next task from `.tasks/INDEX.md` (respect wave / depends-on).
2. Set that task to `In Progress` in the index.
3. Implement only that task’s files and Definition of Done.
4. Verify with the task’s testing section (`cargo check` / `cargo test` as specified).
5. Mark the task `Done` in `.tasks/INDEX.md` and check off its Definition of Done.
6. After a feature or bugfix, bump the version (`.claude/rules/versioning.md`) and reinstall the app (`.claude/rules/local-install.md`).
7. **Commit** the completed work on the **current branch** (see `.claude/rules/commit-after-done.md` and `.claude/rules/stay-on-branch.md`).

Prefer one task (or one clear bugfix) per commit. Keep diffs surgical; no drive-by refactors. Do not create branches or PRs unless the prompt clearly asks.

## Project rules

Always-on rules live in [`.claude/rules/`](.claude/rules/). Read them before coding; they encode architecture, safety, MVP scope, and the finish/commit gate.
