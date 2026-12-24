# Task 06 — Claude Session Entity & Chat View UI: Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Give every Claude session a live GPUI `SessionEntity` (spawn / resume / stream / tools / subagents / interactive prompts / stop / errors) and render it in the §7.4 Chat View: virtualized follow-tail transcript, markdown with code copy, tool cards with nested `Task` children, question / permission cards, error cards with hints, a resizable composer and the 28 px status bar. Also wire session rename, live sidebar status and archive-with-stop.

**Architecture:** Anything that doesn't need GPUI is a pure, unit-tested function. `state/session_model.rs` holds a `TranscriptModel`, which turns `TranscriptRecord`s and stream deltas into display items and reports a `ListChange` for each update, plus small reducers (turn end, process exit, stats, AskUserQuestion answers). `ui/chat/format.rs` holds the pure collapsed-line and status-bar formatters. `SessionEntity` (GPUI `Entity`) owns the `ClaudeProcess`, the `TranscriptWriter`, the model and the status. It turns every live event into a record, persists the record, then applies it to the model (one code path for live and reload). It never touches `AppState` directly: it emits `SessionEvent`s, which `AppState` subscribes to, so neither entity is ever re-entered while it is being updated. `AppState` keeps the registry of session entities, owns every `Config` mutation (stats, titles, ids, flush-now) and implements the Task 05 process hooks. `WorkspaceView` caches one `ChatView` per opened session, so drafts, scroll position and card expansion survive switching sessions.

**Tech Stack:** Rust 1.100 / edition 2024, `gpui =0.3.0` (`Entity`, `EventEmitter`, `cx.subscribe`, `canvas`, `with_animation`, `App::write_to_clipboard`, `App::reveal_path`), `gpui-component 1.1.0` (`message_scroller::{MessageScroller, MessageScrollerState}`, `text::TextView::markdown` + `code_block_actions`, `clipboard::Clipboard`, `input::{TextareaState, Textarea, InputState, Input, InputEvent}`, `checkbox::Checkbox`, `radio`, `button`, `menu::{ContextMenuExt, PopupMenuItem}`, `tooltip`), `smol 2`, `serde_json`, `trlui-core::{claude, transcript}`.

**Spec:** `.foundation/trlui_technical_specification.md` (Rev 2) §6.1, §6.2, §6.4, §7.2 (composer), §7.4, §8.1–§8.6, §10.2, §10.3 (flush-now), §11.1, §15.1; task file `.tasks/06-claude-chat-ui.md`.

## Global Constraints

- Work in `crates/trlui-app/` only, except one additive field in `crates/trlui-core/src/transcript/mod.rs` (Mismatch 1). No `tokio`; async uses GPUI executors + `smol` (`smol::Timer`, `smol::future::or`). No new crates; add `serde_json.workspace = true` to `crates/trlui-app/Cargo.toml` (already a workspace dep of core; no version change).
- Only `AppState` mutates `Config`. `SessionEntity` reports changes as `SessionEvent`s; `AppState` applies them via `update_config` (debounced 500 ms), except `Started` and `ClaudeIdChanged`, which call `AppState::flush_now()` (§10.3).
- **Re-entrancy rule:** `SessionEntity` never calls `AppState::update`/`read`, and `AppState` never reads a session entity inside a callback that the session entity triggered synchronously. Data flows `ChatView → SpawnContext (read from AppState) → SessionEntity`, and back via `cx.emit`.
- Spawn exactly per `SpawnOptions::new(claude_path, worktree_path, status.env.clone(), config.defaults.permission_mode, session_arg).with_idle_timeout_minutes(config.defaults.claude_idle_timeout_minutes)`. `session_arg = SessionArg::New(id)` iff `!claude_session_started`, else `SessionArg::Resume(id)`. `claude_path` comes from `ToolCheck::Ok { path, .. }` of `status.claude`.
- One `TurnStatsAccumulator::default()` per spawned process (recreate on every spawn; §15.1 #4).
- Stop (§8.5): `process.interrupt()` (denies pending first), wait up to **5 s** (`StopBudgets::single().interrupt`) for the `result`; if none, `process.stop(StopBudgets { interrupt: Duration::ZERO, ..StopBudgets::single() })`. Archive / remove / delete use `process.stop(StopBudgets::single())`.
- While a Stop is in flight, a `result` (whatever `is_error`/`subtype` say, §15.1 #3) records `TurnEnd { status: Interrupted }`, adds usage only if `result.usage.is_some()`, then `Divider { Interrupted }`, then `Idle`.
- Copy strings (exact): composer placeholder `"Message Claude…"`; dividers `"Interrupted"` / `"Session resumed"`; Waiting hint `"Answer the question above to continue."`; Missing worktree `"This worktree is missing on disk."`; Claude resolving `"Checking for claude…"`; Claude unavailable = `trlui_core::claude::hints::claude_tool_message(&status.claude)`; loading `"Loading transcript…"`; deny message `"Denied by user"`; unexpected exit `"Claude exited unexpectedly (exit code {n})."` / `"Claude exited unexpectedly."` when `code == None`; error result with no text `"Claude reported an error ({subtype})."`; truncation note `"Output truncated at 64 KB"`; path copied confirmation `"Copied"` (shown 1.5 s).
- Colors only from `crate::theme` (`tokens::USER_MESSAGE_BG` for user blocks, `tokens::CHROME`/`tokens::BORDER` for the status bar, `Status::Error.hex()` for failed tool icons and error card accent). Mono text uses `theme.mono_font_family` at `MONO_FONT_SIZE`.
- Composer height: min **64**, default **96**, max **50 %** of the chat panel height (never below 64), persisted to `config.ui.composer_height` via `AppState::set_composer_height` (debounced).
- Status is never persisted; every session entity starts `Idle` (§6.2).
- One commit for the whole task at the end; stay on the current branch.

## Spec / Task Mismatches (follow the spec)

1. **Subagent assistant text after restart.** §10.2 `assistant` has no `parent_tool_use_id`, so text from subagents could not be nested back under its `Task` card after a reload (§7.4 requires it). Add `#[serde(default, skip_serializing_if = "Option::is_none")] parent_tool_use_id: Option<String>` to `TranscriptRecord::Assistant` in core. Old files still load, and readers that don't know the field ignore it.
2. **Extra pure modules** `state/session_model.rs` and `ui/chat/format.rs`, so the logic can be unit-tested (same precedent as Task 05's `registry.rs`).
3. **Unexpected exit / spawn failure are persisted** as `TurnEnd { status: Error, error: Some(text) }`. That closes the turn, so a reload shows the error card (text + hints from the text; the stderr tail isn't persisted) and doesn't add a spurious "Interrupted" divider.
4. **Task file `ExitIntent::{Unexpected, UserStop}`** don't exist; core has `None | IdleTimeout | Stop`. Mapping: `None` = unexpected; `Stop` together with the entity's own `stopping` flag = user stop.
5. **`assistant` events sharing a `message.id`:** the CLI emits one `assistant` event per content block with the same id. "Replace" applies to the streaming placeholder; a later finalized event with the same id **appends** its text to that item (see Review Focus 1). Each event is persisted as its own `assistant` record; on reload, records with the same `message_id` are concatenated with `"\n\n"`.
6. **`Cmd+.`** is bound inside the chat view's key context (`"ChatView"`) to a `StopTurn` action. Task 08 owns global shortcuts and may move it.
7. **No GPUI test harness** (`gpui` `test-support` isn't enabled, and pins are frozen), so entity wiring is covered by the pure reducers + the manual E2E run.

## Review Focus

1. **Several `assistant` events with one `message.id` (text block, then `tool_use` block)** → exactly one assistant item holding all the text, plus a tool card; no duplicate bubble, streamed text not lost. Test: `assistant_events_sharing_message_id_merge` (Task 2).
2. **Stop pressed while the process is still spawning / handshaking** → no prompt is sent; the process is stopped once spawn returns; `Idle` + one "Interrupted" divider; the next prompt resumes. Test: `stop_during_spawn_cancels_prompt` on `PendingPrompt` reducer (Task 3).
3. **Interrupt `result` with `is_error: true, subtype: "error_during_execution"`** (§15.1 #3) → `TurnStatus::Interrupted`, never an error card. Test: `interrupt_result_is_interrupted_not_error` (Task 3).
4. **`tool_result` for an unknown `tool_use_id`, or for a subagent child** → attaches to the nested card when known, otherwise ignored (logged), no panic, no extra item. Tests: `tool_result_attaches_to_nested_child`, `tool_result_for_unknown_id_is_ignored` (Task 2).
5. **`control_cancel_request` when two prompts are pending** → only that card is removed; status stays `Waiting` until the last pending card is gone, then `Running`. Test: `cancel_one_of_two_pending_keeps_waiting` (Task 2).

---

### Task 1: Pure formatters (`ui/chat/format.rs`) + composer clamp

**Files:**
- Create: `crates/trlui-app/src/ui/chat/mod.rs` (for now only `pub mod format;`), `crates/trlui-app/src/ui/chat/format.rs`
- Modify: `crates/trlui-app/src/ui/mod.rs` (`pub mod chat;`), `crates/trlui-app/src/layout.rs` (composer constants + clamp), `crates/trlui-app/Cargo.toml` (`serde_json.workspace = true`)

**Interfaces:**
- Produces (`ui::chat::format`, all `pub`):
  - `fn tool_header(name: &str, input: &serde_json::Value, worktree: &Path) -> String` — the collapsed line **without** the caret, e.g. `"Read src/lib.rs"`, `"Edit src/a.rs (+3 −1)"`, `"Bash: cargo test"`, `"Grep fn main"`, `"Task"`.
  - `fn display_path(raw: &str, worktree: &Path) -> String` — `strip_prefix(worktree)` when it is inside the worktree (forward slashes kept as given), else `raw` unchanged.
  - `fn edit_line_counts(input: &Value) -> (usize, usize)` — `(new_string.lines().count(), old_string.lines().count())`; a missing field counts as 0.
  - `fn format_tokens(n: u64) -> String`, `fn format_duration_ms(ms: u64) -> String`, `fn format_cost(usd: f64) -> String`
  - `fn tokens_in(s: &SessionStats) -> u64` = `input_tokens + cache_creation_tokens + cache_read_tokens`
  - `fn token_tooltip(s: &SessionStats) -> String` — `"Input: {}\nCache read: {}\nCache creation: {}\nOutput: {}\nTurns: {}"` (plain integers).
- Produces (`layout`): `pub const COMPOSER_MIN: f32 = 64.0; pub const COMPOSER_DEFAULT: f32 = 96.0; pub fn clamp_composer_height(requested: f32, panel_height: f32) -> f32` (non-finite → default; upper = `(panel_height * 0.5).max(COMPOSER_MIN)`).

- [ ] **Step 1: Write the failing tests** (`format.rs` tests module; `layout.rs` tests module):

```rust
#[test] fn headers_per_tool() {
    let wt = Path::new("/w");
    assert_eq!(tool_header("Read", &json!({"file_path": "/w/src/lib.rs"}), wt), "Read src/lib.rs");
    assert_eq!(tool_header("Write", &json!({"file_path": "/elsewhere/x"}), wt), "Write /elsewhere/x");
    assert_eq!(tool_header("Edit", &json!({"file_path": "/w/a.rs", "old_string": "x", "new_string": "a\nb\nc"}), wt), "Edit a.rs (+3 −1)");
    assert_eq!(tool_header("Bash", &json!({"command": "cargo test\n--all"}), wt), "Bash: cargo test");
    assert_eq!(tool_header("Grep", &json!({"pattern": "fn main"}), wt), "Grep fn main");
    assert_eq!(tool_header("Glob", &json!({"pattern": "**/*.rs"}), wt), "Glob **/*.rs");
    assert_eq!(tool_header("Task", &json!({"description": "x"}), wt), "Task");
    assert_eq!(tool_header("Read", &json!({}), wt), "Read"); // missing field → bare name
}
#[test] fn token_and_time_formats() {
    assert_eq!(format_tokens(999), "999");
    assert_eq!(format_tokens(1000), "1k");
    assert_eq!(format_tokens(18_420), "18.4k");
    assert_eq!(format_tokens(1_250_000), "1.3M");
    assert_eq!(format_duration_ms(0), "0s");
    assert_eq!(format_duration_ms(45_000), "45s");
    assert_eq!(format_duration_ms(728_000), "12m 08s");
    assert_eq!(format_duration_ms(3_725_000), "1h 02m");
    assert_eq!(format_cost(0.1449), "~$0.14 est.");
}
#[test] fn tokens_in_sums_cache() { /* input 10, cache_read 5, cache_creation 2 → 17 */ }
#[test] fn composer_clamp() {
    assert_eq!(clamp_composer_height(10.0, 800.0), 64.0);
    assert_eq!(clamp_composer_height(500.0, 800.0), 400.0);
    assert_eq!(clamp_composer_height(500.0, 100.0), 64.0);
    assert_eq!(clamp_composer_height(f32::NAN, 800.0), 96.0);
}
```

- [ ] **Step 2: Run** `cargo test -p trlui-app format composer_clamp` — Expected: FAIL (not defined).
- [ ] **Step 3: Implement** the Interfaces. Number formatting: `< 1000` plain; `< 1e6` → one decimal + `k`, trailing `.0` dropped; else one decimal + `M`, same rule. Duration: `< 60 s` → `"{s}s"`, `< 1 h` → `"{m}m {s:02}s"`, else `"{h}h {m:02}m"`.
- [ ] **Step 4: Run** the same command — Expected: PASS.

---

### Task 2: `TranscriptModel` (pure display model) + core `Assistant.parent_tool_use_id`

**Files:**
- Modify: `crates/trlui-core/src/transcript/mod.rs` (add the field, Mismatch 1; update existing constructors/tests in core that build `Assistant` to `parent_tool_use_id: None`)
- Create: `crates/trlui-app/src/state/session_model.rs`
- Modify: `crates/trlui-app/src/state/mod.rs` (`pub mod session_model;`)

**Interfaces:**
- Consumes: `trlui_core::transcript::{TranscriptRecord, Decision, DividerKind, TurnStatus}`.
- Produces (`state::session_model`, `pub`):
  ```rust
  pub enum Item {
      User { text: String },
      Assistant { message_id: String, text: String, streaming: bool },
      Tool { id: String },                 // key into `tools`
      Prompt(PromptCard),
      Error(ErrorCard),
      Divider(DividerKind),
  }
  pub enum Child { Assistant { message_id: String, text: String, streaming: bool }, Tool { id: String } }
  pub struct ToolCard { pub id: String, pub name: String, pub input: Value,
                        pub parent: Option<String>, pub result: Option<ToolOutput>, pub children: Vec<Child> }
  pub struct ToolOutput { pub content: String, pub is_error: bool, pub truncated: bool }
  pub struct PromptCard { pub request_id: String, pub tool_name: String, pub input: Value,
                          pub resolved: Option<(Decision, Option<Value>)> }
  pub struct ErrorCard { pub text: String, pub stderr_tail: String }   // stderr empty after reload
  pub enum ListChange { None, Appended(usize), Updated(usize), Removed(usize), Reset }
  pub struct TranscriptModel { pub items: Vec<Item>, pub tools: HashMap<String, ToolCard>, /* private: index maps */ }
  impl TranscriptModel {
      pub fn from_records(records: &[TranscriptRecord]) -> Self;
      pub fn apply(&mut self, r: &TranscriptRecord) -> ListChange;        // persisted records
      pub fn stream_start(&mut self, message_id: &str, parent: Option<&str>) -> ListChange;
      pub fn stream_delta(&mut self, text: &str, parent: Option<&str>) -> ListChange;
      pub fn push_prompt(&mut self, card: PromptCard) -> ListChange;    // pending, not persisted
      pub fn cancel_prompt(&mut self, request_id: &str) -> ListChange;  // Removed(i) or None
      pub fn pending_prompts(&self) -> usize;
      pub fn attach_stderr_to_last_error(&mut self, stderr: &str) -> ListChange; // Updated(row) of the newest Error item, else None
      pub fn pending_prompt_ids(&self) -> Vec<(String, String)>;      // (request_id, tool_name) of unresolved cards
      pub fn user_count(&self) -> usize;
      pub fn row_of_tool(&self, id: &str) -> Option<usize>;            // top-level row holding the card (walks parents)
  }
  ```
  `apply` rules: `User` → push. `Assistant { parent: None }` → if an item with that `message_id` exists: streaming → replace text, `streaming = false`; finalized → append `"\n\n" + text` (skip empty text). Else push. `Assistant { parent: Some(p) }` → same rules inside `tools[p].children`; if `p` is unknown, treat it as top-level. `ToolUse` → insert into `tools`; top-level `Item::Tool` if `parent` is `None` or unknown, else push `Child::Tool` into the parent's children → `Updated(row)`. `ToolResult` → set `result` on a known card → `Updated(row)`; unknown id → `None` + `tracing::debug!`. `Permission` → resolve the pending `Prompt` with that `request_id` if present (`Updated`), else push an already-resolved card (reload). `Divider` → push. `TurnEnd { status: Error, error }` → push `Error(ErrorCard { text: error.unwrap_or_default(), stderr_tail: "" })`; other statuses → `None`. `stream_start` with an empty `message_id` → `None`. `stream_delta` appends to the newest `streaming == true` assistant (top-level or in `tools[parent]`), else `None`.

- [ ] **Step 1: Write the failing tests** (helpers: `asst(id, text, parent)`, `tool(id, name, parent)`, `res(id, err)`):

```rust
#[test] fn stream_then_final_replaces_placeholder() {
    let mut m = TranscriptModel::default();
    assert_eq!(m.stream_start("m1", None), ListChange::Appended(1));
    m.stream_delta("Hel", None); m.stream_delta("lo", None);
    assert!(matches!(&m.items[0], Item::Assistant { text, streaming: true, .. } if text == "Hello"));
    assert_eq!(m.apply(&asst("m1", "Hello!", None)), ListChange::Updated(0));
    assert!(matches!(&m.items[0], Item::Assistant { text, streaming: false, .. } if text == "Hello!"));
    assert_eq!(m.items.len(), 1);
}
#[test] fn assistant_events_sharing_message_id_merge() {
    let mut m = TranscriptModel::default();
    m.stream_start("m1", None); m.stream_delta("Let me look.", None);
    m.apply(&asst("m1", "Let me look.", None));
    m.apply(&tool("t1", "Read", None));
    m.apply(&asst("m1", "", None));               // tool_use-only event, same id
    let assistants = m.items.iter().filter(|i| matches!(i, Item::Assistant { .. })).count();
    assert_eq!(assistants, 1);
    assert!(matches!(&m.items[1], Item::Tool { id } if id == "t1"));
}
#[test] fn final_without_stream_is_appended() { /* apply asst("m2","x") on empty → Appended(1) */ }
#[test] fn subagent_messages_nest_under_task() {
    let mut m = TranscriptModel::default();
    m.apply(&tool("task1", "Task", None));
    assert_eq!(m.apply(&tool("c1", "Grep", Some("task1"))), ListChange::Updated(0));
    m.apply(&asst("sm1", "found it", Some("task1")));
    assert_eq!(m.items.len(), 1);
    assert_eq!(m.tools["task1"].children.len(), 2);
    assert_eq!(m.row_of_tool("c1"), Some(0));
}
#[test] fn tool_result_attaches_to_nested_child() {
    // task1 > c1; apply res("c1", true) → Updated(0); tools["c1"].result.is_error
}
#[test] fn tool_result_for_unknown_id_is_ignored() {
    let mut m = TranscriptModel::default();
    assert_eq!(m.apply(&res("nope", false)), ListChange::None);
    assert!(m.items.is_empty());
}
#[test] fn cancel_one_of_two_pending_keeps_waiting() {
    let mut m = TranscriptModel::default();
    m.push_prompt(card("r1")); m.push_prompt(card("r2"));
    assert_eq!(m.cancel_prompt("r1"), ListChange::Removed(0));
    assert_eq!(m.pending_prompts(), 1);
    assert_eq!(m.cancel_prompt("missing"), ListChange::None);
}
#[test] fn permission_record_resolves_pending_or_rebuilds_on_reload() {
    // live: push_prompt(r1) then apply(Permission r1 Allow) → Updated(0), resolved Some, pending 0
    // reload: from_records([Permission r9 Deny]) → one Prompt item with resolved Some((Deny, None))
}
#[test] fn reload_concatenates_same_message_records() {
    let m = TranscriptModel::from_records(&[asst("m1","a",None), asst("m1","b",None)]);
    assert!(matches!(&m.items[0], Item::Assistant { text, .. } if text == "a\n\nb"));
}
#[test] fn error_turn_end_becomes_error_card() {
    // TurnEnd{Error, error: Some("boom")} → Error card text "boom", stderr "";
    // attach_stderr_to_last_error("tail") → Updated(row), card.stderr_tail == "tail"
}
```

- [ ] **Step 2: Run** `cargo test -p trlui-app session_model` and `cargo test -p trlui-core transcript` — Expected: app FAIL (module missing); core PASS after the field is added (existing round-trip tests updated with `parent_tool_use_id: None`, plus a new `assistant_without_parent_field_still_parses` test parsing `{"t":"assistant","ts":"…","message_id":"m","text":"x"}`).
- [ ] **Step 3: Implement** the model with the `apply` rules above. Keep private `HashMap<String, usize>` maps (message_id → top-level row; tool_id → parent tool id) so `apply` and `row_of_tool` are O(1); rebuild them on `cancel_prompt` removal (shift indices after the removed row).
- [ ] **Step 4: Run** both commands — Expected: PASS.

---

### Task 3: Pure session reducers (turn end, exit, stats, prompt queue, answers)

**Files:**
- Modify: `crates/trlui-app/src/state/session_model.rs` (append)

**Interfaces:**
- Consumes: `trlui_core::claude::{TurnResult, TurnUsage, ExitInfo, ExitIntent}`, `trlui_core::config::SessionStats`, `crate::theme::Status`.
- Produces (`pub`):
  - `fn turn_end_status(result: &TurnResult, stopping: bool) -> TurnStatus` — `stopping` → `Interrupted`; else `is_error` → `Error`; else `Ok`.
  - `fn result_error_text(result: &TurnResult) -> String` — `result.result` if non-empty, else `"Claude reported an error ({subtype})."` (`subtype` or `"unknown"`).
  - `enum ExitOutcome { StayIdle, Interrupted, Error(String) }` and `fn exit_outcome(info: &ExitInfo, stopping: bool) -> ExitOutcome`: `stopping` → `Interrupted` if `info.turn_was_running`, else `StayIdle`; `intent == IdleTimeout` or `!info.turn_was_running` → `StayIdle`; else `Error(unexpected-exit copy)`.
  - `fn apply_turn_stats(s: &mut SessionStats, u: &TurnUsage, duration_ms: u64, count_usage: bool)` — `turns += 1; turn_duration_ms += duration_ms`; when `count_usage`, add the four token fields (`cache_read_tokens += usage.cache_read_input_tokens`, `cache_creation_tokens += usage.cache_creation_input_tokens`) and `cost_usd_estimate += cost_usd`.
  - `enum SpawnPhase { NotRunning, Spawning { prompt: Option<String>, cancelled: bool }, Live }` with `fn on_stop(&mut self) -> bool` (true = there was a spawn to cancel; sets `cancelled`, drops `prompt`) and `fn on_spawned(&mut self) -> SpawnedAction` where `enum SpawnedAction { SendPrompt(String), StopProcess }`.
  - `struct Question { pub question: String, pub header: Option<String>, pub multi_select: bool, pub options: Vec<QOption> }`, `struct QOption { pub label: String, pub description: Option<String> }`
  - `fn parse_questions(input: &Value) -> Vec<Question>` (`input.questions[*]`, fields `question`, `header`, `multiSelect`, `options[*].{label, description}`; malformed entries skipped)
  - `struct Answer { pub selected: Vec<usize>, pub other: String }` and `fn answer_text(q: &Question, a: &Answer) -> Option<String>` — selected labels in option order, then `other.trim()` if non-empty, joined `", "`; `None` if nothing.
  - `fn ask_updated_input(input: &Value, questions: &[Question], answers: &[Answer]) -> Option<Value>` — `None` unless every question has an answer; else a clone of `input` with `"answers": { <question text>: <answer_text> }`.

- [ ] **Step 1: Write the failing tests**:

```rust
fn tr(is_error: bool, subtype: Option<&str>) -> TurnResult { /* other fields None */ }
#[test] fn interrupt_result_is_interrupted_not_error() {
    assert_eq!(turn_end_status(&tr(true, Some("error_during_execution")), true), TurnStatus::Interrupted);
    assert_eq!(turn_end_status(&tr(true, None), false), TurnStatus::Error);
    assert_eq!(turn_end_status(&tr(false, None), false), TurnStatus::Ok);
}
#[test] fn exit_outcomes() {
    let e = |intent, running, code| ExitInfo { code, success: false, intent, turn_was_running: running, stderr_tail: String::new() };
    assert_eq!(exit_outcome(&e(ExitIntent::IdleTimeout, false, Some(0)), false), ExitOutcome::StayIdle);
    assert_eq!(exit_outcome(&e(ExitIntent::None, false, Some(1)), false), ExitOutcome::StayIdle);
    assert_eq!(exit_outcome(&e(ExitIntent::None, true, Some(1)), false),
               ExitOutcome::Error("Claude exited unexpectedly (exit code 1).".into()));
    assert_eq!(exit_outcome(&e(ExitIntent::None, true, None), false),
               ExitOutcome::Error("Claude exited unexpectedly.".into()));
    assert_eq!(exit_outcome(&e(ExitIntent::Stop, true, None), true), ExitOutcome::Interrupted);
}
#[test] fn stats_accumulate_and_skip_missing_usage() {
    // apply twice with count_usage true then once false → turns 3, tokens only from first two, durations summed
}
#[test] fn stop_during_spawn_cancels_prompt() {
    let mut p = SpawnPhase::Spawning { prompt: Some("hi".into()), cancelled: false };
    assert!(p.on_stop());
    assert_eq!(p.on_spawned(), SpawnedAction::StopProcess);
    let mut q = SpawnPhase::Spawning { prompt: Some("hi".into()), cancelled: false };
    assert_eq!(q.on_spawned(), SpawnedAction::SendPrompt("hi".into()));
    assert!(matches!(q, SpawnPhase::Live));
}
#[test] fn ask_answers_single_multi_other() {
    let input = json!({"questions":[
        {"question":"Color?","header":"C","multiSelect":false,"options":[{"label":"Red"},{"label":"Blue"}]},
        {"question":"Tags?","multiSelect":true,"options":[{"label":"a"},{"label":"b"},{"label":"c"}]}]});
    let qs = parse_questions(&input);
    assert_eq!(qs.len(), 2);
    let a = [Answer { selected: vec![1], other: "".into() }, Answer { selected: vec![2, 0], other: " zz ".into() }];
    let out = ask_updated_input(&input, &qs, &a).unwrap();
    assert_eq!(out["answers"]["Color?"], "Blue");
    assert_eq!(out["answers"]["Tags?"], "a, c, zz");
    assert_eq!(out["questions"], input["questions"]);   // original input kept
    let missing = [Answer { selected: vec![], other: " ".into() }, a[1].clone()];
    assert!(ask_updated_input(&input, &qs, &missing).is_none());
}
```

- [ ] **Step 2: Run** `cargo test -p trlui-app session_model` — Expected: new tests FAIL.
- [ ] **Step 3: Implement** the Interfaces.
- [ ] **Step 4: Run** — Expected: PASS.

---

### Task 4: `SessionEntity` (process, events, persistence, stop)

**Files:**
- Create: `crates/trlui-app/src/state/session_entity.rs`
- Modify: `crates/trlui-app/src/state/mod.rs` (`pub mod session_entity;` + re-export `SessionEntity, SessionEvent, SpawnContext`)

**Interfaces:**
- Consumes: Task 2/3 model + reducers; `trlui_core::claude::*`; `trlui_core::transcript::{TranscriptWriter, read_transcript, TimedRecord}`.
- Produces:
  ```rust
  pub struct SpawnContext {                         // built by AppState::spawn_context (Task 5)
      pub claude_path: PathBuf, pub env: EnvMap, pub permission_mode: PermissionMode,
      pub idle_minutes: u32, pub worktree: PathBuf,
      pub claude_session_id: ClaudeSessionId, pub started: bool, pub title_is_custom: bool,
      pub claude_check: ToolCheck,
  }
  pub enum SessionEvent {
      StatusChanged(Status),
      Transcript(ListChange),
      AutoTitle(String),
      Started,                                       // first system/init
      ClaudeIdChanged(ClaudeSessionId),
      ModelSeen(String),
      TurnFinished { usage: TurnUsage, duration_ms: u64, count_usage: bool },
      RefreshBranch,
      Toast(String),
  }
  impl EventEmitter<SessionEvent> for SessionEntity {}
  impl SessionEntity {
      pub fn new(id: SessionId, transcript_path: PathBuf, cx: &mut Context<Self>) -> Self; // starts background load
      pub fn status(&self) -> Status;
      pub fn is_loaded(&self) -> bool;
      pub fn model(&self) -> &TranscriptModel;
      pub fn error_hints(&self, card: &ErrorCard) -> Vec<FailureHint>; // classify_failure_hints(&card.text, &card.stderr_tail, &claude_check)
      pub fn has_live_process(&self) -> bool;
      pub fn send_prompt(&mut self, text: String, ctx: SpawnContext, cx: &mut Context<Self>);
      pub fn answer_permission(&mut self, request_id: &str, allow: bool, cx: &mut Context<Self>);
      pub fn answer_question(&mut self, request_id: &str, updated_input: Value, cx: &mut Context<Self>);
      pub fn stop_turn(&mut self, cx: &mut Context<Self>);                        // §8.5
      pub fn shutdown(&mut self, budgets: StopBudgets, cx: &mut Context<Self>) -> Task<()>; // §11.1
  }
  ```
- Private state: `status`, `model`, `writer: Option<TranscriptWriter>`, `process: Option<Rc<ClaudeProcess>>`, `phase: SpawnPhase`, `stopping: bool`, `accumulator: TurnStatsAccumulator`, `claude_id: ClaudeSessionId`, `started: bool`, `claude_check: ToolCheck`, `_event_task: Option<Task<()>>`.

Behavior (each bullet is one private method; `persist(record)` = `writer.append(record.clone())` (on error: `tracing::warn!` + `Toast` emitted once) then `model.apply(&record)` → emit `Transcript(change)`):
- **Load:** `new` runs `read_transcript` on `cx.background_spawn`; on completion `model = TranscriptModel::from_records(..)`, `writer = TranscriptWriter::open(path)`, and if `needs_interrupted_divider` → `persist(Divider { Interrupted })`; emit `Transcript(Reset)`. Load error → empty model + `Toast`.
- **send_prompt:** ignored unless `is_loaded()` and status ∈ {Idle, Error}. `if model.user_count() == 0 && !ctx.title_is_custom` → emit `AutoTitle(extract_auto_title(&text))`. `persist(User)`, set `Running`, `claude_id = ctx.claude_session_id`, `started = ctx.started`. Live process → `process.send_prompt`; send error → treat as exit (respawn on the next prompt) by clearing `process` and spawning. No process → `phase = Spawning { prompt: Some(text), cancelled: false }`, `cx.spawn` awaits `ClaudeProcess::spawn(opts)`; `Ok` → store process, `accumulator = default()`, start the event loop task (`while let Ok(ev) = rx.recv().await { this.update(cx, |s, cx| s.on_event(ev, cx)) }`), then `phase.on_spawned()` → send the prompt, or `shutdown(single)` + Interrupted divider + `Idle`. `Err(e)` → `fail_turn(e.to_string(), e.stderr_tail().unwrap_or(""))`.
- **fail_turn(text, stderr):** `persist(TurnEnd { status: Error, error: Some(text), duration_ms: 0, usage: None, cost_usd: None })`, then `model.attach_stderr_to_last_error(stderr)` (emit the change), set `Error`.
- **on_event(Message(SystemInit { model, session_id }))**: `!started` → `started = true`, emit `Started`. If `session_id` parses to a `ClaudeSessionId` ≠ `claude_id` → update `claude_id`, emit `ClaudeIdChanged`, `persist(Divider { Resumed })`. `model` → emit `ModelSeen`.
- **MessageStart / TextDelta** → `model.stream_start/stream_delta` (not persisted), emit `Transcript`.
- **Assistant(msg)** → join `Text` blocks with `"\n\n"` into one `Assistant` record (`parent_tool_use_id = msg.parent_tool_use_id`), persist it (even if the text is empty, so the placeholder finalizes), then one `ToolUse` record per tool block with the same parent.
- **ToolResults** → `persist(TranscriptRecord::tool_result(id, content, is_error))` each (64 KB truncation is done by core).
- **CanUseTool** → `model.push_prompt(..)`, set `Waiting`. **ControlCancel** → `model.cancel_prompt`; if `pending_prompts() == 0 && status == Waiting` → `Running`.
- **Result(r)** → `TurnUsage u = accumulator.accept(&r)`; `ts = turn_end_status(&r, stopping)`; emit `TurnFinished { usage: u, duration_ms: r.duration_ms.unwrap_or(0), count_usage: r.usage.is_some() }`; `persist(TurnEnd { status: ts, duration_ms, usage: r.usage, cost_usd: Some(u.cost_usd), error })` (`error = Some(result_error_text(&r))` only for `Error`); `Error` → `model.attach_stderr_to_last_error(&process.stderr_tail())`; `Interrupted` → `persist(Divider { Interrupted })`; set `Idle` / `Error`; clear `stopping`; emit `RefreshBranch`.
- **Exited(info)** → `process = None`, `phase = NotRunning`; match `exit_outcome(&info, stopping)`: `StayIdle` → nothing; `Interrupted` → `persist(TurnEnd { Interrupted, .. })` + divider + `Idle`; `Error(t)` → `fail_turn(t, &info.stderr_tail)`. Clear `stopping`.
- **answer_permission / answer_question:** look up the pending card; `allow` → `process.allow(rid, &input_or_updated)`; deny → `process.deny(rid, "Denied by user")`; `persist(Permission { request_id, tool_name, decision, answers })` (`answers` = `updated["answers"]` for questions); if `pending_prompts() == 0` → `Running`.
- **deny_pending_cards():** for each `model.pending_prompt_ids()` → `persist(Permission { request_id, tool_name, decision: Deny, answers: None })` (the process-side deny is done by `interrupt()` / `stop()`). Called first by `stop_turn` and `shutdown`.
- **stop_turn:** only when `Running`/`Waiting`. `deny_pending_cards()`, `stopping = true`. `phase.on_stop()` → return (the spawn callback finishes the stop). Else `process.interrupt()`; `cx.spawn` waits `StopBudgets::single().interrupt` with `smol::Timer`; if still `stopping` (no `result` arrived) → `process.stop(StopBudgets { interrupt: Duration::ZERO, ..StopBudgets::single() })`. The `Exited` handler then writes the Interrupted turn end + divider.
- **shutdown(budgets):** `deny_pending_cards()`, `stopping = true`; `phase.on_stop()`; take `process`; returns a task awaiting `process.stop(budgets)`, then `this.update`: if `outcome.had_turn && !outcome.turn_ended_with_result` → Interrupted turn end + divider; `Idle`.

- [ ] **Step 1:** Implement the entity per the Interfaces and behavior list.
- [ ] **Step 2: Run** `cargo build -p trlui-app` and `cargo test -p trlui-app` — Expected: build OK, no new warnings; earlier tests still PASS.

---

### Task 5: `AppState` session registry, config hooks, process hooks

**Files:**
- Modify: `crates/trlui-app/src/state/app_state.rs`

**Interfaces:**
- Consumes: Task 4 `SessionEntity`, `SessionEvent`, `SpawnContext`; Task 3 `apply_turn_stats`; Task 1 `clamp_composer_height` (clamp is applied by the view; the setter only rejects non-finite values / values `< COMPOSER_MIN`).
- Produces (`pub` on `AppState`):
  - `fn session_entity(&mut self, id: &SessionId, cx: &mut Context<Self>) -> Option<Entity<SessionEntity>>` — lazy create (+ `cx.subscribe(&entity, Self::on_session_event)`, keeping the `Subscription` in `sessions: HashMap<SessionId, (Entity<SessionEntity>, Subscription)>`); `None` if the session isn't in config.
  - `fn spawn_context(&self, id: &SessionId) -> Result<SpawnContext, String>` — `Err(copy)` for: toolchain resolving (`"Checking for claude…"`), claude unavailable (`claude_tool_message`), worktree missing (`"This worktree is missing on disk."`).
  - `fn rename_session(&mut self, id: &SessionId, raw: &str, cx) -> bool` — trimmed, non-empty → `title`, `title_is_custom = true`.
  - `fn set_composer_height(&mut self, h: f32, cx)` (debounced).
  - `fn session_status(&self, id) -> Status` — the entity's status if one exists, else `Idle` (replaces the stub).
  - `fn live_processes_in(&self, scope) -> Vec<LiveProcess>` — sessions in scope whose entity `has_live_process()` (`LiveKind::Session`, title from config). Keep the terminal part empty for Task 07.
  - `fn stop_processes_in(&mut self, scope, cx) -> Task<()>` — `shutdown(StopBudgets::single())` on every session entity in scope, joined in parallel (`futures::future::join_all` is unavailable → collect tasks and `for t in tasks { t.await }`, which still runs them concurrently since they are already spawned).
- `on_session_event(&mut self, entity, ev: &SessionEvent, cx)` (find the `SessionId` by entity id):
  - `AutoTitle(t)` → `with_session`: if `!title_is_custom` set `title`.
  - `Started` → `with_session(claude_session_started = true)` then `flush_now(cx).detach()`.
  - `ClaudeIdChanged(new)` → `claude_session_id = new`, `flush_now`.
  - `ModelSeen(m)` → set `stats.last_model` only if different.
  - `TurnFinished` → `apply_turn_stats(&mut s.stats, ..)`, `updated_at = Utc::now()`.
  - `RefreshBranch` → `refresh_branch(pid, wid)`. `Toast(t)` → `push_toast(Info, t)`. `StatusChanged` → `cx.notify()` (sidebar). `Transcript` → ignore.
- Modify existing:
  - `archive_session` → if an entity exists: `stop = entity.update(cx, |e, cx| e.shutdown(StopBudgets::single(), cx))`, then `cx.spawn` awaits and sets `archived = true` (+ active view → `Empty`), then drops the entity from the registry. Without an entity: unchanged.
  - `delete_session_permanently` and `forget_worktree` / `remove_project` → remove the entities of deleted sessions from `sessions`.
  - `reconcile` also drops registry entries whose `session_location` is `None`.

- [ ] **Step 1:** Implement; replace the "Task 06" stubs (keep the terminal stubs as they are).
- [ ] **Step 2: Run** `cargo build -p trlui-app && cargo test -p trlui-app` — Expected: OK / PASS.

---

### Task 6: Sidebar — live status, pulsing Running, rename + context menu

**Files:**
- Modify: `crates/trlui-app/src/ui/sidebar/item_row.rs`, `crates/trlui-app/src/ui/sidebar/mod.rs`, `crates/trlui-app/src/ui/sidebar/project_row.rs` (only the `Renaming` rename, below)

**Interfaces:**
- Consumes: `AppState::{session_status, rename_session, archive_session}`.
- Produces: `Renaming { target: RenameTarget, input, _sub }` with `pub(super) enum RenameTarget { Project(ProjectId), Session(SessionId) }`; `SidebarView::start_session_rename(&mut self, id: &SessionId, window, cx)`; `commit_rename` dispatches on `target`; the project path keeps its behavior exactly.

- [ ] **Step 1:** Generalize `Renaming`; the session row renders an inline `Input` when `renaming.target == Session(id)` (Enter/Blur commit, Escape cancel, blank reverts).
- [ ] **Step 2:** Session row: double-click (`on_click` with `event.click_count() == 2`) → `start_session_rename`; `.context_menu(..)` with **Rename** and **Archive** (active) or **Unarchive** / **Delete Permanently** (archived).
- [ ] **Step 3:** Running glyph pulses: wrap the glyph in `.with_animation("pulse-{id}", Animation::new(Duration::from_millis(1200)).repeat(), |el, t| el.opacity(0.4 + 0.6 * (1.0 - (2.0 * t - 1.0).abs())))` only when `status == Running`. The workspace re-renders on `StatusChanged` via the `AppState` notify.
- [ ] **Step 4: Run** `cargo build -p trlui-app && cargo test -p trlui-app` — Expected: OK / PASS (existing sidebar tests unchanged).

---

### Task 7: `ChatView` shell, transcript list, message blocks, workspace mount

**Files:**
- Modify: `crates/trlui-app/src/ui/chat/mod.rs`, `crates/trlui-app/src/ui/workspace.rs`
- Create: `crates/trlui-app/src/ui/chat/transcript.rs`, `crates/trlui-app/src/ui/chat/message_block.rs`

**Interfaces:**
- Consumes: `AppState::{session_entity, spawn_context, ...}`, `SessionEntity::{model, status}`, `SessionEvent::Transcript(ListChange)`.
- Produces:
  - `pub struct ChatView { session_id, app_state: Entity<AppState>, session: Entity<SessionEntity>, scroller: Entity<MessageScrollerState>, expanded: HashSet<String>, prompt_forms: HashMap<String, PromptForm>, composer: Composer /* Task 11 */, panel_height: f32, _subs }`
  - `ChatView::new(app_state, session, window, cx)`; `pub fn focus_composer(&self, window, cx)`.
  - `transcript.rs`: `pub(super) fn apply_list_change(scroller: &Entity<MessageScrollerState>, change: &ListChange, cx)` — `Appended(n)` → `append(n)`; `Updated(i)` → `remeasure_items(i..i+1)`; `Removed(i)` → `splice(i..i+1, 0)`; `Reset` → `reset(len)`. `pub(super) fn render_row(view: &ChatView, ix: usize, window, cx) -> AnyElement` dispatching on `Item`.
  - `message_block.rs`: `pub fn user_block(text: &str) -> impl IntoElement` (full width, `USER_MESSAGE_BG`, selectable `TextView` in plain mode / `markdown` disabled → use a selectable div text), `pub fn assistant_block(message_id: &str, text: &str) -> impl IntoElement` (`TextView::markdown(format!("asst-{message_id}"), text).selectable(true).code_block_actions(|cb, _, _| Clipboard::new(..).value(cb.code()))`), `pub fn divider(kind: DividerKind) -> impl IntoElement` (centered muted label between 1 px `BORDER` rules).
- Workspace: `WorkspaceView` gets `chat_views: HashMap<SessionId, Entity<ChatView>>`; `ActiveView::Session(id)` → get or create (via `app_state.update(|s, cx| s.session_entity(..))`) and render it full-panel (replaces the placeholder). Drop cached views whose session no longer exists. Consume `take_composer_focus_request()` here: if it matches the shown session → `focus_composer`.

- [ ] **Step 1:** Implement. Scroll latch = `MessageScrollerState` follow-tail (scrolling up pauses, the jump button / scrolling to the end resumes). Sending a prompt calls `scroller.scroll_to_end` (Task 11).
- [ ] **Step 2: Run** `cargo build -p trlui-app` — Expected: OK.

---

### Task 8: Tool cards (`tool_card.rs`)

**Files:**
- Create: `crates/trlui-app/src/ui/chat/tool_card.rs`
- Modify: `crates/trlui-app/src/ui/chat/transcript.rs` (dispatch `Item::Tool`)

**Interfaces:**
- Consumes: `TranscriptModel.tools`, `format::tool_header`, `ChatView.expanded`.
- Produces: `pub(super) fn render_tool_card(view: &ChatView, tool_id: &str, depth: usize, cx) -> AnyElement`.

- [ ] **Step 1:** Collapsed = one row: caret `▸`/`▾` as the card's icon (colored `Status::Error.hex()` when `result.is_error`, else `TEXT_MUTED`) + `tool_header(..)` truncated; click toggles `expanded`, then `remeasure_items(row)` for the top-level row (`model.row_of_tool`).
- [ ] **Step 2:** Expanded body: `"Input"` label + `serde_json::to_string_pretty(input)` in mono; `"Output"` label + content in mono (scrollable, `max_h(px(400.))`), red text when `is_error`; `"Output truncated at 64 KB"` muted note when `truncated`. For `name == "Task"`, the body renders `children` in order (`Child::Assistant` → `assistant_block`, `Child::Tool` → `render_tool_card(.., depth + 1)`) before its own output, indented 12 px per depth.
- [ ] **Step 3: Run** `cargo build -p trlui-app` — Expected: OK.

---

### Task 9: Prompt cards (`prompt_card.rs`)

**Files:**
- Create: `crates/trlui-app/src/ui/chat/prompt_card.rs`
- Modify: `crates/trlui-app/src/ui/chat/transcript.rs` (dispatch `Item::Prompt`)

**Interfaces:**
- Consumes: Task 3 `parse_questions`, `Answer`, `ask_updated_input`; `SessionEntity::{answer_question, answer_permission}`; `format::tool_header`.
- Produces: `pub(super) struct PromptForm { questions: Vec<Question>, answers: Vec<Answer>, other_inputs: Vec<Entity<InputState>>, show_raw: bool }`, built lazily by `ChatView` per `request_id`; `pub(super) fn render_prompt_card(view: &ChatView, card: &PromptCard, row: usize, window, cx) -> AnyElement`.

- [ ] **Step 1:** Pending `AskUserQuestion`: per question show the `header` (muted) + `question`; options as radio pills (single, selecting one clears the others) or `Checkbox`es (multi), each with a muted `description`; an `"Other"` `Input` per question. **Submit** is disabled while `ask_updated_input(..)` is `None`; on click → `answer_question(rid, updated)`.
- [ ] **Step 2:** Pending other tool: `"Claude wants to use <tool>"`, the `tool_header` summary, a "Show input" toggle for pretty JSON; **Allow** (primary) / **Deny**.
- [ ] **Step 3:** Resolved card (live or reloaded) is read-only: tool name + `"Allowed"` / `"Denied"`, plus the `answers` map as `question: answer` lines when present. Drop the `PromptForm` once resolved or cancelled.
- [ ] **Step 4: Run** `cargo build -p trlui-app` — Expected: OK.

---

### Task 10: Error cards (`error_card.rs`)

**Files:**
- Create: `crates/trlui-app/src/ui/chat/error_card.rs`
- Modify: `crates/trlui-app/src/ui/chat/transcript.rs` (dispatch `Item::Error`)

**Interfaces:**
- Consumes: `ErrorCard`, `SessionEntity::error_hints(card)`, `AppState::new_terminal(pid, wid)`.
- Produces: `pub(super) fn render_error_card(view: &ChatView, card: &ErrorCard, row: usize, cx) -> AnyElement`.

- [ ] **Step 1:** Card with a 2 px left border in `Status::Error.hex()`: error text (selectable); when `stderr_tail` is non-empty, a collapsible "stderr" section (collapsed by default) showing it in mono, scrollable, `max_h(px(240.))`; then one line per hint. For `ActionHint::OpenTerminal` add an **Open Terminal** button → `app_state.new_terminal(pid, wid)` for this session's worktree (a target-only stub until Task 07 lands).
- [ ] **Step 2: Run** `cargo build -p trlui-app` — Expected: OK.

---

### Task 11: Composer (`composer.rs`) + Stop + `Cmd+.`

**Files:**
- Create: `crates/trlui-app/src/ui/chat/composer.rs`
- Modify: `crates/trlui-app/src/ui/chat/mod.rs`, `crates/trlui-app/src/main.rs` (call `ui::chat::bind_keys(cx)` next to `ui::sidebar::bind_keys`)

**Interfaces:**
- Consumes: `layout::{clamp_composer_height, COMPOSER_DEFAULT}`, `AppState::{spawn_context, set_composer_height}`, `SessionEntity::{send_prompt, stop_turn, status, is_loaded}`.
- Produces: `pub struct Composer { input: Entity<TextareaState>, live_height: Option<f32>, _sub: Subscription }`; `actions!(chat, [StopTurn])`; `pub fn bind_keys(cx: &mut App)` binding `"cmd-."` (macOS) / `"ctrl-."` (other) to `StopTurn` in key context `"ChatView"`; `pub(super) fn composer_disabled_reason(state: &AppState, session: &SessionEntity, id: &SessionId) -> Option<String>` — first match of: not loaded → loading copy; `Waiting` → Waiting copy; `spawn_context(id).err()`.

- [ ] **Step 1:** Textarea: `TextareaState::new(window, cx)` + `.submit_on_enter(true)` + placeholder copy. Subscribe to `InputEvent::PressEnter { shift: false, .. }`: if status ∈ {Idle, Error} and the trimmed text is non-empty and `spawn_context` is `Ok` → `send_prompt(text, ctx)`, clear the input, `scroller.scroll_to_end`. While `Running`, Enter is a no-op and the text is kept.
- [ ] **Step 2:** Button: `Running` → **Stop** (`stop_turn`); otherwise **Send** (disabled when empty or disabled). When `composer_disabled_reason` is `Some(r)`, the textarea is disabled and `r` is shown muted above it. `StopTurn` action on the `ChatView` root (`.key_context("ChatView").on_action(..)`) → `stop_turn`.
- [ ] **Step 3:** Resize: a 4 px hit / 1 px visible drag handle above the composer (same pattern as the workspace's `DraggedSidebar`: a `DraggedComposer` marker). Measure the panel height with a `canvas` prepaint into `ChatView.panel_height`; on drag `live_height = clamp_composer_height(panel_bottom - pointer_y, panel_height)`; on drop / mouse-up → `set_composer_height`. The rendered height is `clamp_composer_height(live_height.unwrap_or(config.ui.composer_height), panel_height)`.
- [ ] **Step 4: Run** `cargo build -p trlui-app` — Expected: OK.

---

### Task 12: Status bar (`status_bar.rs`)

**Files:**
- Create: `crates/trlui-app/src/ui/chat/status_bar.rs`
- Modify: `crates/trlui-app/src/ui/chat/mod.rs`

**Interfaces:**
- Consumes: Task 1 formatters; `Session.stats`; `AppState::branch(wid)` (`LiveBranch` label as the sidebar shows it); `TrluiPaths::shorten_tilde`; `config.ui.show_cost_estimate`.
- Produces: `pub(super) fn render_status_bar(view: &ChatView, cx) -> AnyElement`; `ChatView.copied_until: Option<Instant>`.

- [ ] **Step 1:** `h(px(28.))`, `bg(CHROME)`, `border_t_1()` `BORDER`, `text_size(px(12.))`, `TEXT_MUTED`, gap 16 px, items in order: `⇅ {format_tokens(tokens_in)} in / {format_tokens(output)} out` (tooltip `token_tooltip`), `⏱ {format_duration_ms(turn_duration_ms)}`, `📁 {tilde path}` (click → `cx.write_to_clipboard(ClipboardItem::new_string(full))`, show `"Copied"` for 1.5 s via `smol::Timer` + notify; `event.modifiers().platform` → `cx.reveal_path(path)` instead), `⎇ {branch}`, `✦ {last_model}` (omitted when `None`), and `💲 {format_cost(..)}` only when `show_cost_estimate`.
- [ ] **Step 2: Run** `cargo build -p trlui-app && cargo test -p trlui-app` — Expected: OK / all PASS.

---

### Task 13: End-to-end verification, index update, commit

**Files:**
- Modify: `.tasks/INDEX.md` (row 06 → `[x]`, `Done`), `.tasks/06-claude-chat-ui.md` (status `Done`, DoD checked)

- [ ] **Step 1:** Set row 06 to `In Progress` in `.tasks/INDEX.md` (at the very start of execution; listed here for completeness).
- [ ] **Step 2: Run** `cargo test -p trlui-core -p trlui-app` and `cargo build -p trlui-app`; `cargo check -p trlui-cli` — Expected: all PASS / OK. Confirm `cargo tree -p trlui-core | grep -E "gpui|tokio"` prints nothing.
- [ ] **Step 3: Manual E2E** with real `claude` (≥ 2.1.352) in a scratch repo worktree. Each line must hold:
  1. New session → prompt `"Explain this repo in a list\n\nmore"` → sidebar title = first line, ≤ 45 chars; one assistant bubble, streams and doesn't duplicate; a fenced code block's **Copy** puts exactly the code on the clipboard.
  2. Prompt that reads, edits, runs `bash`, greps → collapsed lines match §7.4 (`Edit` shows `(+A −R)`); expand shows input/output; a failing `bash` (`exit 1`) shows a red icon; a large output shows the truncation note.
  3. Prompt that uses a subagent (`"Use the Task tool to find all TODOs"`) → its messages and tool cards appear only inside the `Task` card.
  4. `bypassPermissions`: prompt that triggers `AskUserQuestion` (single, multi, Other) → Waiting `◐`, Submit disabled until answered, Claude echoes the answers; card stays read-only. Set `"permission_mode": "manual"` in `config.json` (app closed) → a `Write` asks; Deny → Claude reports the denial; Allow → file written.
  5. Long task → **Stop** (and `Cmd+.`) → `Interrupted` divider, `Idle`, no error card; next prompt works. Stop right after sending the first prompt of a fresh session (during spawn) → same.
  6. Two worktrees, three sessions running at once → sidebar indicators show `Running` (pulsing) / `Waiting` / `Idle`; `Error` via a prompt after `claude logout` (or an invalid `claude_path`) → error card with stderr + the not-logged-in hint + **Open Terminal**.
  7. Rename (double-click and context menu) persists; archive while running stops the process (no orphan `claude` in `ps`); unarchive returns to `created_at` order; delete permanently removes `~/.trlui/sessions/<id>.jsonl` only.
  8. Status bar: tokens/time grow per turn; tooltip breakdown; path click copies + "Copied"; `Cmd`+click reveals in Finder; branch updates after `git checkout -b x` in a turn; cost hidden until `show_cost_estimate: true`.
  9. Drag the composer: clamped to [64, 50 %]; restart keeps the height.
  10. Quit mid-turn (kill the app) → relaunch → transcript restored (nesting intact), one `Interrupted` divider; follow-up prompt resumes (`ps` shows `--resume <uuid>`) and Claude remembers context.
- [ ] **Step 4:** Update `.tasks/INDEX.md` and the task file's DoD checkboxes.
- [ ] **Step 5: Commit**

```bash
git add crates/trlui-app crates/trlui-core/src/transcript/mod.rs .tasks/INDEX.md .tasks/06-claude-chat-ui.md .tasks/06-claude-chat-ui.plan.md
git commit -m "feat: claude session entity and chat view (task 06)

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```
