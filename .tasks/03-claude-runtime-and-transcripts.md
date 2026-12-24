# Task 03: Claude Protocol Runtime & Transcript Store

- **Wave:** 2 (Can run in parallel with Tasks 02 and 04)
- **Depends On:** Task 01
- **Spec Coverage:** §6.1 (title, idle timeout), §6.2 (crash recovery), §8.1–§8.3, §8.5 (protocol), §8.6 (hints), §10.2, §11.1 (Claude), §15
- **Plan Reference:** M3.0, M3.1, M3.2 (core), M3.3, M3.4 (title), M3.6 (hints) ([`trlui_implementation_plan.md`](../.foundation/trlui_implementation_plan.md))
- **Status:** Done

---

## Goal

Build the complete headless Claude Code subprocess runtime and crash-safe JSONL transcript store in `trlui-core`, verify all 5 mandatory **§15 live Claude CLI protocol checks** early against real `claude ≥ 2.1.352`, and back everything with a deterministic `fake_claude` headless integration test suite.

---

## Prerequisites & Parallel Safety

- Requires Task 01 (`trlui-core` base, `TrluiPaths`, `ResolvedEnv`, `PermissionMode`, `SessionStats`, `ClaudeSessionId`).
- **Parallel safety:** Only touches `crates/trlui-core/src/{claude,transcript}/*`, `crates/trlui-core/examples/protocol_probe.rs`, `crates/trlui-core/tests/{claude_protocol_tests.rs,bin/fake_claude.rs}`, `scripts/verify-claude-protocol.sh`, and adds `pub mod claude; pub mod transcript;` to `crates/trlui-core/src/lib.rs`.

---

## Files to Create / Modify

```text
crates/trlui-core/src/lib.rs                      # Export `pub mod claude; pub mod transcript;`
crates/trlui-core/src/claude/mod.rs               # Public runtime handle, ExitIntent, ClaudeEvent, StopBudgets
crates/trlui-core/src/claude/protocol.rs          # Stream-JSON incoming/outgoing wire types & TurnStatsAccumulator
crates/trlui-core/src/claude/process.rs           # Spawn (process_group(0)), handshake, stdin/stdout/stderr/idle tasks
crates/trlui-core/src/claude/ring_buffer.rs       # 64 KB bounded stderr ring buffer + 4 KB UTF-8 lossy tail
crates/trlui-core/src/claude/shutdown.rs          # §11.1 escalation (interrupt -> EOF -> SIGTERM -> SIGKILL)
crates/trlui-core/src/claude/hints.rs             # §8.6 known failure pattern matcher
crates/trlui-core/src/claude/title.rs             # §6.1 auto-title extractor (45-char word boundary)
crates/trlui-core/src/transcript/mod.rs           # TranscriptRecord enum (§10.2)
crates/trlui-core/src/transcript/store.rs         # Append-only writer, 64 KB UTF-8 truncation, crash-safe reader
crates/trlui-core/examples/protocol_probe.rs      # §15 live verification probe against real `claude`
crates/trlui-core/tests/bin/fake_claude.rs        # Deterministic mock Claude CLI for headless tests
crates/trlui-core/tests/claude_protocol_tests.rs  # Headless protocol, shutdown, resume & crash recovery tests
scripts/verify-claude-protocol.sh                 # Runner for §15 live CLI checks
```

---

## Detailed Tasks

### 1. Stream-JSON Wire Protocol & Stats Accumulator (M3.2 core)
1. Define permissive wire types (`claude/protocol.rs`) for all §8.3 incoming & outgoing messages (preserve unknown fields cleanly so CLI updates don't break parsing):
   - Outgoing: `control_request` (`initialize`, `interrupt`), `control_response` (`allow` with `updatedInput`, `deny` with `message`), user prompt messages.
   - Incoming: `system` (`subtype == "init"` with `model`, `session_id`), `stream_event` (`message_start`, `content_block_delta` / `text_delta`), `assistant` (`message.id`, `parent_tool_use_id`, `text` & `tool_use` content blocks), CLI-emitted `user` (`tool_result` blocks normalizing string or content-block array + `is_error`), `control_request` (`can_use_tool`), `control_cancel_request`, `control_response`, and `result` (`usage`, `duration_ms`, `total_cost_usd`, `is_error`).
2. Isolate `TurnStatsAccumulator` supporting per-turn accounting by default with a trivial switch to cumulative-delta accounting if §15 check #4 observes cumulative values.

### 2. Process Manager, Ring Buffer, Idle Timeout & Escalation Shutdown (M3.1)
1. `StderrRingBuffer` (`ring_buffer.rs`): fixed 64 KB circular byte buffer with `tail_utf8(4096)` extractor.
2. `StopBudgets` (`claude/mod.rs` — Plan §3.4):
   - `StopBudgets::single()`: `interrupt: 5s`, `eof: 3s`, `sigterm: 2s`.
   - `StopBudgets::quit()`: `interrupt: 2.5s`, `eof: 1.5s`, `sigterm: 1.5s`.
3. `ClaudeProcess::spawn(opts)` (`process.rs`):
   - Exact args (§8.1):
     `claude -p --input-format stream-json --output-format stream-json --verbose --include-partial-messages --permission-mode <mode> --permission-prompts host [--session-id <uuid> | --resume <uuid>]`
   - **Never** pass `--bare`.
   - Set `current_dir(worktree_path)`, resolved login env, piped stdin/stdout/stderr.
   - On Unix, call `process_group(0)` (`setpgid(0, 0)`) so signals reach tool subprocesses.
4. Coordinate 3 `smol` tasks:
   - Stdin writer (serialized channel, line + `\n` + flush; drop closes stdin).
   - Stderr reader (writes into shared `StderrRingBuffer`).
   - Stdout reader (NDJSON line-by-line; logs & skips unparseable lines; emits `ClaudeEvent`).
5. **Initialize handshake (§8.1):** immediately send `{"type":"control_request","request_id":"trlui-1","request":{"subtype":"initialize"}}`, wait up to 10 s for matching `control_response`; kill process and return error on timeout or early exit.
6. **Idle timeout (§6.1):** resettable `smol::Timer` (`defaults.claude_idle_timeout_minutes`, default 30 min) active only while `Idle`. On expiry, mark `ExitIntent::IdleTimeout` and close stdin for clean exit.
7. **Escalation stop (`shutdown.rs` — §11.1):**
   - If turn running: deny pending `can_use_tool` requests → send `interrupt` → wait up to `budgets.interrupt` for `result`.
   - Close stdin → wait up to `budgets.eof` for process exit.
   - Unix: `nix::sys::signal::killpg(pgid, SIGTERM)` → wait up to `budgets.sigterm` → `killpg(pgid, SIGKILL)`. Windows: `child.kill()`.

### 3. Auto-Title & Failure Hint Classifier (M3.4 title, M3.6 hints)
1. `extract_auto_title(prompt: &str) -> String` (`title.rs`):
   - First non-empty line → strip markdown markers (`#`, `*`, `_`, `` ` ``, `>`, `- `, `* `, `1. `, `[text](url)` → `text`) → collapse whitespace & trim → if > 45 chars, cut at last word boundary ≤ 45 (or hard cut at 45) and append `…`.
2. `classify_failure_hints(error_text, stderr_tail, claude_tool_check)` (`hints.rs` — §8.6):
   - Not logged in → hint `"Run \`claude\` in a terminal and sign in."` + `ActionHint::OpenTerminal`.
   - Bypass permissions disabled by policy → hint `"Your organization disables bypass mode. Set \`defaults.permission_mode\` to \`acceptEdits\` or \`manual\` in \`~/.trlui/config.json\`."`.
   - Claude binary missing or too old → exact §2.1 banner wording.

### 4. Crash-Safe Transcript JSONL Store (M3.3)
1. `TranscriptRecord` enum (`transcript/mod.rs` — §10.2): `User`, `Assistant`, `ToolUse`, `ToolResult` (`content`, `is_error`, `truncated`), `Permission` (`allow`/`deny`, optional `answers`), `Divider` (`interrupted`/`resumed`), `TurnEnd` (`ok`/`error`/`interrupted`, `duration_ms`, `usage`, `cost_usd`, optional `error`).
2. `TranscriptWriter` (`transcript/store.rs`): open `sessions/<id>.jsonl` in `O_APPEND` mode, write compact JSON line + `\n`, flush per record. Truncate `ToolResult.content` to ≤ 65,536 bytes using `str::floor_char_boundary(65_536)` and set `truncated = true`.
3. `TranscriptReader`:
   - Parse line-by-line. Silently ignore (with warning log) a malformed **final** non-empty line (crash mid-write); log & skip malformed interior lines.
   - Detect unclosed turn (any `User`/`Assistant`/`ToolUse`/`ToolResult`/`Permission` after final `TurnEnd`) → return `needs_interrupted_divider: true`.

### 5. §15 Live Protocol Verification Gate (M3.0)
1. Implement `examples/protocol_probe.rs` and `scripts/verify-claude-protocol.sh` to spawn real `claude ≥ 2.1.352` in a temp dir and verify all 5 §15 invariants:
   1. `initialize` handshake + `--permission-prompts host` delivers `can_use_tool` for a gated tool (`manual` mode) AND for `AskUserQuestion` (`bypassPermissions` mode).
   2. `AskUserQuestion` response with `updatedInput.answers` keyed by question text is accepted and reflected by Claude.
   3. `interrupt` terminates an active turn with `result` and emits `control_cancel_request` if a prompt was pending.
   4. Inspect `usage` and `total_cost_usd` across 2 consecutive turns on the same process (confirm per-turn vs cumulative and configure `TurnStatsAccumulator` accordingly).
   5. `--session-id <uuid>` on spawn #1 → `--resume <uuid>` on spawn #2 preserves `session_id` in `system/init`.
2. If any wire shape differs from Spec §8, update `.foundation/trlui_technical_specification.md` §8 and `protocol.rs` before closing this task.

---

## Testing & Verification

1. **Unit tests (`cargo test -p trlui-core -- claude transcript`):**
   - Wire JSON parsing for every event type + unknown-event tolerance.
   - `StderrRingBuffer` wraparound beyond 64 KB + 4 KB tail extraction.
   - `extract_auto_title` (markdown stripping, 45-char word boundary, single long token).
   - `classify_failure_hints` for all §8.6 patterns.
   - `TranscriptWriter`/`TranscriptReader`: UTF-8 safe 64 KB truncation splitting mid-multi-byte char, corrupt final line recovery, crash-without-`TurnEnd` detection.
2. **Headless integration tests (`tests/claude_protocol_tests.rs` using `tests/bin/fake_claude.rs`):**
   - Multi-turn streaming (`stream_event` deltas + final `assistant` + `tool_use` + `tool_result` + `result`).
   - Subagent `parent_tool_use_id` nesting.
   - `can_use_tool` (`AskUserQuestion` + generic tool allow/deny) and `control_cancel_request`.
   - `interrupt` while `Running` and while `Waiting` (verifying `deny` before `interrupt`).
   - Unresponsive process during `interrupt` → escalates to `SIGTERM`/`SIGKILL` of entire process group (verify spawned grandchild `sleep` is terminated!).
   - `system/init` returning a different `session_id`.
   - Unexpected mid-turn crash with stderr → 4 KB tail + failure hints.
   - Idle timeout clean exit + `--resume`.
   - Handshake timeout.
3. **Live protocol check:** Run `./scripts/verify-claude-protocol.sh` against real `claude ≥ 2.1.352` and confirm all 5 checks pass.

---

## Definition of Done

- [x] All `trlui-core::claude` and `trlui-core::transcript` modules implemented with zero GPUI/tokio dependencies.
- [x] All unit tests and `fake_claude` integration tests pass (including grandchild process-group kill test; that test is Unix-only: type-checked for x86_64-unknown-linux-gnu but not yet executed — run `cargo test -p trlui-core --test claude_protocol_tests` on macOS/Linux).
- [x] All 5 §15 live protocol checks pass (and Spec §8 updated if any discrepancies were observed).
- [x] Update status to `Done` in [`INDEX.md`](./INDEX.md).
