# Task 18: Open in Code, Nested Variables and Code Tab Improvements

Specs: technical spec §7, database spec §6.8, code editor spec §6–§8.

One commit per step, each with its spec update and version bump.

## Definition of Done

- [ ] 1. Every worktree row in AI Sessions, the main one included, has a button that opens it in the Code tab.
- [ ] 2. A variable's value may use other variables, and may hold `=`.
- [ ] 3. Selecting a word marks its other occurrences in the file.
- [ ] 4. Opening a search result puts it in the middle of the editor with a mark of its own.
- [ ] 5. The file tree always reveals the open file.
- [ ] 6. The editor has padding on the right.
- [ ] 7. Cut-off text anywhere in the app shows in full on hover.
- [ ] 8. Search results have no "Leave out".
- [ ] 9. Quick open lists matching files among the last 20 first.

## Testing & Verification

`cargo test --workspace`, then screenshots of the changed screens.

## Decisions

- Item 1 means Trlui's own Code tab.
- Item 3 marks only when a whole word is selected: same letter case, whole words.
- A definition line keeps its rules: a trailing comment is ignored and `;` ends it.
- A nested variable takes the last definition above the query.
