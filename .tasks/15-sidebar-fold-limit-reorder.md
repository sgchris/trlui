# Task 15 — Fold worktrees, 8 recent sessions, reorder projects

**Depends on:** 05, 06, 09. **Spec:** §6.1, §7.3, §10.4.

## Goal
Keep the sidebar short and in the user's own order.

## Behavior
- **Fold (0.9.0):** a chevron on each worktree hides its sessions, terminals and Archived row. Left / Right do the same from the keyboard. A new session or terminal unfolds it. Folds survive a restart.
- **Recent sessions (0.10.0):** the 8 most recently used sessions of a worktree stay in the list, in `created_at` order; the rest are archived automatically. Running, waiting and shown sessions are never archived automatically. Unarchiving or sending a prompt counts as use, and a prompt unarchives.
- **Reorder (0.11.0):** projects are moved by dragging their header; an accent line shows where the project will land.

## Files
`trlui-core/src/config/mod.rs`; `trlui-app/src/state/{registry,app_state}.rs`; `trlui-app/src/ui/sidebar/*`.

## Definition of Done
- [x] Fold worktrees
- [x] Automatic archive
- [x] Reorder projects
- [x] Tests for `visible_rows`, `sessions_to_archive`, `move_project`, config round trip and `AppState`
- [x] Spec and UI rules updated; checked in the running app

## Testing & Verification
`cargo test -p trlui-core -p trlui-app`, `cargo check --workspace`, then the running app.
