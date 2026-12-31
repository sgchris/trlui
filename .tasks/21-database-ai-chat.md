# Task 21: Database AI Chat

Specs: database client specification §17.

## Definition of Done

- [x] 1. A resizable panel left of the whole Database screen; its width and visibility are remembered. The top bar shows a hidden one.
- [x] 2. The transcript sits above a composer that grows from 3 to 8 lines and has model and effort pickers. `Enter` sends, `Shift+Enter` adds a line, and no key there runs a query.
- [x] 3. A dropdown at the top lists the 5 most recent chats of the connection; a button starts a new one.
- [x] 4. Text selected in the SQL editor shows as marked and goes with the next question.
- [x] 5. Claude gets the dialect, the schema, the query and the last error. Never rows, passwords or connection settings. It has no tools.
- [x] 6. Chats are in `db_chats.json` and `db-chats/`; deleting a connection deletes its chats.
- [x] 7. Running answers count as unfinished work and stop on quit.

## Testing & Verification

`cargo test --workspace`, one question to the real `claude` with no hooks or tools showing, and screenshots.

## Decisions

- The code Database shares with AI Sessions moves first, without behaviour change: `agent/`, `ui/message.rs`, `ui/composer.rs`, `ui/pickers.rs`.
- No "insert into editor" button: code blocks have Copy.
