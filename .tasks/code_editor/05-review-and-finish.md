# C5: Review, Performance and Finish

> **For agentic workers:** read [INDEX.md](./INDEX.md) first. This task looks at the whole feature with fresh eyes, fixes what it finds, and releases it.

**Goal:** The Code tab is safe, fast and looks like part of Trlui. No new features.

**Depends on:** C4.

## Steps

### 1. Bring in master
- [ ] Ask the owner whether the other feature is in master yet. If it is, and they agree, merge master into this branch and resolve by the index's table. Run the whole suite again. All tabs must open and `Ctrl+1`… follow their order.

### 2. Review the code
- [ ] Review the full diff against master with a reviewer that didn't write it, given the index, the "what would make it a failure" list and the review focus of C2, C3 and C4. Confirm each finding with a failing test before fixing it.
- [ ] Look for: disk access on the main thread; a late result without a generation check; an `unwrap` on something from the disk; a path not checked against the root; text or file contents in a log.
- [ ] Simplify: code that exists twice, unused `pub`, helpers used once. Files over about 800 lines are split where there is a natural seam.

### 3. Try to lose text
By hand, in a scratch clone. Each must end with no text lost, or with a question first.
- [ ] Claude edits a file that is open and clean; open and dirty; being saved.
- [ ] `git checkout` of another branch with five files open, one dirty.
- [ ] Delete the shown worktree from AI Sessions, with a dirty file. Then a worktree that isn't shown but has one. Neither folder comes back.
- [ ] Edit the same file in two worktrees without saving, switch back and forth, save both: each got its own text.
- [ ] Create a worktree, rename a branch and remove a project in AI Sessions: the selector follows.
- [ ] Rename and delete a folder holding a dirty file, in the tree and in a terminal.
- [ ] Save to a read-only file, and to a file held open by another program (Windows).
- [ ] Close all with three dirty files: Cancel, Don't save, and Save all with one of them read-only.
- [ ] Quit with dirty files; end the process while a save runs: the file is the old or the new one, never half.
- [ ] Replace in files, then Undo. `git status` is clean.

### 4. Measure
Release build; a repository of at least 50,000 files. Write the numbers here. A missed target is fixed, or explained and agreed with the owner.

| Action | Target | Measured |
| :--- | :--- | :--- |
| First rows after choosing a worktree | 100 ms | |
| Quick open box | next frame | |
| Quick open keystroke, 100,000 paths | 50 ms | 12 ms at most (ranking alone, release, C4 benchmark) |
| Open a 200 KB file | 100 ms | |
| Longest frame typing in a 1 MB file | 16 ms | |
| First search results | 200 ms | 9 ms after the 150 ms typing pause (search alone, release, 50,000 files, C4 benchmark) |
| Switching tabs with 50 open | next frame | |
| Starting with 50 tabs remembered | same as with 1 | |
| Memory with 10 files open and the index built | under 150 MB more | |
| Idle, worktree shown | 0 % CPU | |

### 5. Look at it
- [ ] Screenshots of: the tree with a file open, the worktree selector open, each empty state, name editing with an error, quick open, search with replace, the change bar, each dialog. Put them next to AI Sessions and Database and go through `.claude/rules/ui-style.md` line by line.
- [ ] Narrow window (minimum size), 150 % scaling, long names, a 12-level deep tree.
- [ ] 50 open files, several with the same name and some unsaved: scroll, reorder, the overflow menu, each close command, `Ctrl+Tab` through all of them, quit and start again.
- [ ] Everything works with the keyboard alone, and the focus is always visible.
- [ ] One file of every language in the index: sensible colours, right comment marker.
- [ ] AI Sessions and Database are unchanged, including the SQL editor's quotes and suggestions and code blocks in the chat.

### 6. Finish
- [ ] Bring the index in line with what was built. If the owner wants it kept as a specification, move the lasting parts to `.foundation/trlui_code_editor_specification.md` and point `CLAUDE.md` there.
- [ ] Bump `Y` once for the whole feature, from master's current value (`versioning.md`). `cargo check` refreshes `Cargo.lock`.
- [ ] Reinstall the app (`local-install.md`). The other worktree installs over the same exe, so tell the owner which one is in place.
- [ ] Set C5 to Done, commit `feat: add the Code tab`, and tell the owner to restart Trlui. Merging into master is theirs to ask for.

## Verification
At the same time: `cargo test -p trlui-core`, `cargo test -p trlui-code`, `cargo test -p trlui-app`, `cargo test -p trlui-db`, `cargo test -p trlui-cli`. Then `cargo clippy --workspace --all-targets`.

## Definition of Done
- [ ] Every box above is ticked, or has a line saying why not.
- [ ] All tests pass and clippy is clean on the merged tree.
- [ ] The measured table is filled in.
- [ ] Version, index and rules are updated; app reinstalled; committed.
