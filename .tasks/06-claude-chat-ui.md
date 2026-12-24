# Task 06: Claude Session Entity & Chat View UI

- **Wave:** 4 (Can run in parallel with Task 07)
- **Depends On:** Task 03 (`trlui-core::claude` & `transcript`), Task 05 (Sidebar & `AppState` worktrees)
- **Spec Coverage:** §6.1, §6.2, §6.4, §7.4, §8.2–§8.6, §10.2
- **Plan Reference:** M3.2 (app), M3.3 (lazy load), M3.4 (app), M3.5, M3.6 (UI), M3.7 ([`trlui_implementation_plan.md`](../.foundation/trlui_implementation_plan.md))
- **Status:** In Progress (implemented; manual E2E with real claude pending)

---

## Goal

Implement the GPUI `SessionEntity` state machine and the complete Claude Chat View UI: streaming assistant markdown with code copy, virtualized transcript with auto-scroll latch, collapsible tool call cards with nested `Task` subagents, interactive `AskUserQuestion` & tool permission cards, error cards with stderr tail and §8.6 hints, resizable multi-line composer with Stop/Interrupt, 28 px status bar, and full session lifecycle (create, auto-title, rename, archive/unarchive, permanent delete, resume).

---

## Prerequisites & Parallel Safety

- Requires Task 03 (`ClaudeProcess`, wire protocol, `TranscriptWriter`/`TranscriptReader`, `extract_auto_title`, `classify_failure_hints`) and Task 05 (sidebar tree & worktree selection).
- **Parallel safety with Task 07:** Owns `crates/trlui-app/src/state/session_entity.rs` and `crates/trlui-app/src/ui/chat/*`. Keep edits to shared files (`app_state.rs`, `workspace.rs`, `item_row.rs`) scoped strictly to session handling so Task 07 merges cleanly.

---

## Files to Create / Modify

```text
crates/trlui-app/src/state/session_entity.rs      # Per-session GPUI Entity: live transcript, status, streaming, cards
crates/trlui-app/src/state/app_state.rs           # Session registry, CRUD, stop-all-in-project/worktree hooks
crates/trlui-app/src/ui/workspace.rs              # Mount ChatView when ActiveView::Session
crates/trlui-app/src/ui/sidebar/item_row.rs       # Wire live session status badges, rename, archive/unarchive/delete
crates/trlui-app/src/ui/chat/mod.rs               # Claude Chat View container
crates/trlui-app/src/ui/chat/transcript.rs        # Virtualized list, auto-scroll latch, dividers
crates/trlui-app/src/ui/chat/message_block.rs     # User block + Assistant markdown TextView with code copy
crates/trlui-app/src/ui/chat/tool_card.rs         # Collapsible tool card + tool-specific headers + nested Task subagents
crates/trlui-app/src/ui/chat/prompt_card.rs       # Interactive AskUserQuestion & Permission cards (§8.4)
crates/trlui-app/src/ui/chat/error_card.rs        # Error card + 4 KB stderr tail + §8.6 hints + Open Terminal button
crates/trlui-app/src/ui/chat/composer.rs          # Resizable multi-line input, Enter/Shift+Enter, Stop button
crates/trlui-app/src/ui/chat/status_bar.rs        # 28 px status bar (tokens+tooltip, time, path, branch, model, cost)
```

---

## Detailed Tasks

### 1. `SessionEntity` State Machine & Transcript Lazy Loading (M3.2, M3.3, M3.4)
1. **Session creation (§6.1):** UI-only record (`title = "New Session"`, `id = sess_<ULID>`, `claude_session_id = Uuid::new_v4()`, `claude_session_started = false`, `title_is_custom = false`, `archived = false`). No process spawned until first prompt.
2. **Lazy transcript load:** Load `sessions/<id>.jsonl` via `TranscriptReader` when a session is first opened, rebuilding top-level items, `tool_use_id -> card` map, and `parent_tool_use_id -> Task children` map. If `needs_interrupted_divider`, append and persist `TranscriptRecord::Divider { kind: Interrupted }`.
3. **Sending a prompt:**
   - Persist `TranscriptRecord::User`, clear composer draft, re-engage auto-scroll.
   - If `!title_is_custom`, apply `extract_auto_title` and mark config dirty.
   - If no live `ClaudeProcess`, spawn with `--session-id <uuid>` (if `!claude_session_started`) or `--resume <uuid>` (if `claude_session_started`).
   - Transition status to `Running`.
4. **Handling `ClaudeEvent`s on GPUI foreground:**
   - `system/init`: extract `model`, `session_id`; on first init set `claude_session_started = true` and call `AppState::flush_now()` immediately; if `session_id != stored`, update `claude_session_id`, `flush_now()`, and append `Divider::Resumed`; update `stats.last_model`.
   - `stream_event`: maintain ephemeral in-memory streaming assistant message keyed by `message.id` (never written to `.jsonl`).
   - `assistant`: **replace** ephemeral message with matching `message.id`, emit `TranscriptRecord::Assistant` and `TranscriptRecord::ToolUse`, nest under parent `Task` card if `parent_tool_use_id.is_some()`.
   - `user` (`tool_result`): attach to matching tool card by `tool_use_id` (64 KB UTF-8 truncated), persist `TranscriptRecord::ToolResult`.
   - `control_request` (`can_use_tool`): transition to `Waiting`, enqueue pending interactive card.
   - `control_cancel_request`: remove pending card; if none remain, transition to `Running`.
   - `result`: update `session.stats` via `TurnStatsAccumulator`, update `session.updated_at`, persist `TranscriptRecord::TurnEnd`, set `Idle` (or `Error` + error card if `is_error`), trigger `AppState::refresh_branch` for the worktree (§5.6).
   - Process exit: follow `ExitIntent` (`Unexpected` while `Running`/`Waiting` → `Error` + Error card with 4 KB stderr tail + hints; `Idle` or `IdleTimeout` → stay `Idle` and clear handle; `UserStop` → `Idle` + `Interrupted` divider).
5. **Lifecycle CRUD:**
   - Rename (double-click or context menu inline edit → `title_is_custom = true`).
   - Archive (stop process via §11.1 `StopBudgets::single()`, set `archived = true`).
   - Unarchive (`archived = false`, returns to `created_at` sort order).
   - Delete Permanently (archived sessions only, gated by confirm modal; removes config entry + `~/.trlui/sessions/<id>.jsonl`, never touches `~/.claude/`).

### 2. Interactive `AskUserQuestion`, Tool Permission & Stop/Interrupt (M3.5)
1. **`AskUserQuestion` card (`prompt_card.rs` — §8.4):**
   - Render `input.questions` with single-select (radio/pills) or multi-select (checkboxes) + `"Other"` free-text input per question.
   - Submit: send `control_response` (`subtype: "success"`, `behavior: "allow"`, `updatedInput` = original `input` + `answers` map keyed by question text).
2. **Generic Tool Permission card (`prompt_card.rs` — §8.4):**
   - Tool name + formatted summary + expandable raw JSON input; **Allow** (`behavior: "allow"`, `updatedInput: original_input`) and **Deny** (`behavior: "deny"`, `message: "Denied by user"`).
3. Persist `TranscriptRecord::Permission`, keep resolved decision card read-only in transcript, transition back to `Running`.
4. **Stop (`Stop` button & `SessionEntity::stop_turn()` for `Cmd+.` — §8.5):**
   - Deny all pending `can_use_tool` requests → send `interrupt` → wait up to 5 s for `result` (writing `TurnEnd { status: Interrupted }`) → else escalate kill via §11.1 → add `Interrupted` divider → set `Idle`.

### 3. Error Card & Failure Hints (`error_card.rs` — M3.6)
1. Display primary error text, collapsible/scrollable 4 KB monospace stderr tail, and matched §8.6 hints from `classify_failure_hints`.
2. When `ActionHint::OpenTerminal` is matched ("not logged in"), render an **Open Terminal** button that triggers creating & focusing a new terminal in this worktree.

### 4. Claude Chat View UI (`ui/chat/*` — M3.7, §7.4)
1. **Virtualized Transcript (`transcript.rs`):** GPUI `ListState` / virtualized list + auto-scroll latch (pinned at bottom; scrolling up disengages; scrolling to bottom or sending a prompt re-engages) + `Interrupted` / `Resumed` dividers.
2. **Messages (`message_block.rs`):**
   - User: full-width `#F4F4F5` block, selectable text.
   - Assistant: `gpui-component` `TextView` markdown rendering with a working **Copy** button on every fenced code block.
3. **Tool Call Cards (`tool_card.rs`):**
   - Collapsed single-line headers:
     - `Read`, `Write`: `▸ <Tool> <path relative to worktree>`
     - `Edit`: `▸ Edit <path> (+A −R)` from line counts of `new_string` / `old_string`
     - `Bash`: `▸ Bash: <first line of command>`
     - `Grep`, `Glob`: `▸ <Tool> <pattern>`
     - Other: `▸ <tool name>`
   - Failed `tool_result` (`is_error == true`): red `#DC2626` icon.
   - Expanded inline view: formatted raw input + output (`"truncated at 64 KB"` note when `truncated == true`).
   - `Task` card: renders nested subagent messages and tool cards (`parent_tool_use_id == task.id`) inside its expanded body.
4. **Resizable Composer (`composer.rs`):**
   - Drag handle above composer; height clamped to `[64 px, 50% of main panel height]`, default `96 px`, persisted to `config.ui.composer_height`.
   - `Enter` sends, `Shift+Enter` inserts newline.
   - `Running`: button becomes **Stop**, `Enter` is no-op, typed draft preserved.
   - `Waiting`: disabled with hint to answer active card.
   - Worktree `Missing` or Claude unavailable: disabled with clear explanation.
5. **28 px Status Bar (`status_bar.rs`):**
   - `#F7F7F8` background, 1 px `#E4E4E7` top border, 12 px muted text:
     - `⇅ <in> in / <out> out` (`in = input + cache_creation + cache_read`, hover tooltip shows input / cache read / cache creation / output + turns).
     - `⏱ <duration>` (`stats.turn_duration_ms`).
     - `📁 <tilde path>` (click copies full path + subtle confirmation; `Cmd`+click triggers Finder reveal hook).
     - `⎇ <live branch>`
     - `✦ <last_model>`
     - `💲 ~$0.14 est.` (rendered **only** when `config.ui.show_cost_estimate == true`).

---

## Testing & Verification

1. **Build:** `cargo build -p trlui-app`.
2. **End-to-end manual run with real `claude` in a worktree:**
   - Create session, send prompt → verify auto-title (≤ 45 chars), streaming markdown without duplicate messages, fenced code block **Copy** button, collapsible tool cards (`Read`/`Edit`/`Bash`/`Grep`), and nested `Task` subagent card.
   - Test `AskUserQuestion` card (single/multi-select + Other) and generic tool permission card (using `manual` permission mode).
   - Click **Stop** mid-turn → verify clean `Interrupted` divider and `Idle` status.
   - Run multiple concurrent sessions across two worktrees and verify sidebar status indicators (`Running`/`Waiting`/`Idle`/`Error`).
   - Archive, unarchive, rename, and permanently delete a session.
   - Restart `trlui-app` → verify transcript restores cleanly and sending a follow-up resumes via `--resume`.

---

## Definition of Done

- [ ] `SessionEntity` state machine handles streaming, tools, subagents, interactive prompts, stop, errors, and `--resume` reliably.
- [ ] All Chat UI components (virtualized transcript, markdown+copy, tool cards, prompt cards, error cards, resizable composer, 28 px status bar) match Spec §7.4.
- [ ] Full manual end-to-end run with real Claude Code succeeds across restart & resume.
- [ ] Update status to `Done` in [`INDEX.md`](./INDEX.md).
