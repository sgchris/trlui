# Task 19: Search in Threads

Specs: technical spec §7.3, §7.4, §7.6.

## Definition of Done

- [x] 1. A search icon on the "Projects" line, left of Add project, turns the sidebar into a search of all threads. `Ctrl+Shift+F` does it too.
- [x] 2. The search looks through titles, the user's prompts and Claude's top-level replies, archived sessions included.
- [x] 3. Matching is fuzzy (every word in one message, one typo per word of 4+ letters) with Match case, Whole word and Regex.
- [x] 4. Results group matching snippets under their thread; `Up`/`Down`/`Enter`/`Escape` work.
- [x] 5. Opening a result loads the thread, marks the match and puts it in the middle of the screen.

## Testing & Verification

`cargo test -p trlui-core -p trlui-code -p trlui-app`, then screenshots of the sidebar and of an opened result.

## Decisions

- Tool calls and tool output are not searched.
- The mark stays until the query changes or the search closes.
