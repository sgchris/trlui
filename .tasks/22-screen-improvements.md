# Task 22: Screen Improvements

Specs: technical §6.1, §7.4, §9; database §5, §7, §8; code editor (keys, find).

## Definition of Done

- [x] 1. A terminal says it is light: colour queries are answered and `COLORFGBG=0;15` is set.
- [x] 2. New Session reuses a blank thread; blank threads are removed at startup.
- [x] 3. Search results show the whole file name before the folder path.
- [x] 4. Escape closes find and leaves the caret on the shown match.
- [x] 5. `Cmd/Ctrl+G` moves to the next occurrence, with `Shift` to the previous.
- [x] 6. `Cmd/Ctrl+D` duplicates lines in the SQL editor.
- [ ] 7. Database results have Copy and Download icons.
- [ ] 8. Recently used names and keywords are suggested first.
- [ ] 9. `/` in the prompt lists skills and commands.

## Testing & Verification

`cargo test -p trlui-core -p trlui-db -p trlui-code -p trlui-app`, then screenshots of the slash list, result buttons and search panel.

## Decisions

- On Windows/Linux `Ctrl+G` is Go to line while find is closed.
- Copy uses the format of the view, as Download does.
- Terminal-only commands are left out of the `/` list.
