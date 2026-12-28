# C5: Review, Performance and Finish

> **For agentic workers:** read [INDEX.md](./INDEX.md) first. This task looks at the whole feature with fresh eyes, fixes what it finds, and releases it.

**Goal:** The Code tab is safe, fast and looks like part of Trlui. No new features.

**Depends on:** C4.

## Steps

### 1. Bring in master
- [x] Ask the owner whether the other feature is in master yet. If it is, and they agree, merge master into this branch and resolve by the index's table. Run the whole suite again. All tabs must open and `Ctrl+1`… follow their order. *Merged with the owner's yes (master at 78834fd, the query tabs). Two doc conflicts. The app tests crashed on master itself (three tests running real processes under the test scheduler); fixed here. Tabs not opened by hand.*

### 2. Review the code
- [x] Review the full diff against master with a reviewer that didn't write it, given the index, the "what would make it a failure" list and the review focus of C2, C3 and C4. Confirm each finding with a failing test before fixing it. *Two reviewers. No critical finding; ten important and a set of minor ones, fixed with a failing test first. No failing test for: a late load winning over a newer one, "Don't save" taking a file edited after the question, an old index update replacing a rebuild, a reload racing a save, and the speed-up of following many changes.*
- [x] Look for: disk access on the main thread; a late result without a generation check; an `unwrap` on something from the disk; a path not checked against the root; text or file contents in a log.
- [x] Simplify: code that exists twice, unused `pub`, helpers used once. Files over about 800 lines are split where there is a natural seam. *`tree_view.rs` is still a little over 800 lines; the two long test files were left whole.*

### 3. Try to lose text
By hand, in a scratch clone. Each must end with no text lost, or with a question first.
- [x] Claude edits a file that is open and clean; open and dirty; being saved. *By test, not by hand (owner chose headless).*
- [x] `git checkout` of another branch with five files open, one dirty. *Test with real git and the real watcher.*
- [x] Delete the shown worktree from AI Sessions, with a dirty file. Then a worktree that isn't shown but has one. Neither folder comes back. *By test.*
- [x] Edit the same file in two worktrees without saving, switch back and forth, save both: each got its own text. *By test.*
- [x] Create a worktree, rename a branch and remove a project in AI Sessions: the selector follows. *By test with a stand-in worktree list; not tried in AI Sessions by hand.*
- [x] Rename and delete a folder holding a dirty file, in the tree and in a terminal. *By test: the tree's own changes, and the file system's as a terminal would make them.*
- [x] Save to a read-only file, and to a file held open by another program (Windows). *By test.*
- [x] Close all with three dirty files: Cancel, Don't save, and Save all with one of them read-only. *By test, through the real dialog.*
- [x] Quit with dirty files; end the process while a save runs: the file is the old or the new one, never half. *By test: the quit question, and the steps of a save. No process was killed.*
- [x] Replace in files, then Undo. `git status` is clean. *By test; `git status` is clean.*

### 4. Measure
Release build; a repository of at least 50,000 files. Write the numbers here. A missed target is fixed, or explained and agreed with the owner.

Release build, headless (`code/bench_tests.rs` and the benchmarks of `trlui-code`): main-thread time on the test platform, which does not paint.

| Action | Target | Measured |
| :--- | :--- | :--- |
| First rows after choosing a worktree | 100 ms | 2 ms to list and build them; 75 ms with all background work, 50,000 files |
| Quick open box | next frame | 10 ms to drawn |
| Quick open keystroke, 100,000 paths | 50 ms | 14 ms at most (ranking alone) |
| Open a 200 KB file | 100 ms | 70 ms to drawn |
| Longest frame typing in a 1 MB file | 16 ms | median 17 ms, longest 21 ms in all; the component alone 13 and 15 ms, so about 4 ms is Trlui's. Accepted by the owner |
| First search results | 200 ms | 11 ms after the 150 ms typing pause |
| Switching tabs with 50 open | next frame | median 10 ms, longest 14 ms (one run 25 ms) |
| Starting with 50 tabs remembered | same as with 1 | 31 ms, against 30 ms with 1 |
| Memory with 10 files open and the index built | under 150 MB more | 70 MB more |
| Idle, worktree shown | 0 % CPU | no redraws; 1 % of one core, against 0.5 % for a test with nothing open |

### 5. Look at it
- [ ] Screenshots of: the tree with a file open, the worktree selector open, each empty state, name editing with an error, quick open, search with replace, the change bar, each dialog. Put them next to AI Sessions and Database and go through `.claude/rules/ui-style.md` line by line. *Not done: the owner chose headless checks, so there are no screenshots. Rules checked from the code (no hex colours or small sizes, icon buttons have tooltips). The owner's checklist is below.*
- [ ] Narrow window (minimum size), 150 % scaling, long names, a 12-level deep tree. *Not looked at; on the owner's checklist.*
- [x] 50 open files, several with the same name and some unsaved: scroll, reorder, the overflow menu, each close command, `Ctrl+Tab` through all of them, quit and start again. *Scrolling, overflow menu, close commands, `Ctrl+Tab` and restart by test; not looked at.*
- [x] Everything works with the keyboard alone, and the focus is always visible. *Fixed: the tree wasn't a `Tab` stop, `Enter` didn't press focused buttons, `Tab` reached invisible buttons. Focus not looked at.*
- [x] One file of every language in the index: sensible colours, right comment marker. *Colours and comment markers by test; not looked at.*
- [x] AI Sessions and Database are unchanged, including the SQL editor's quotes and suggestions and code blocks in the chat. *Their tests pass; not looked at. Code blocks in the chat may now be coloured.*

### 6. Finish
- [x] Bring the index in line with what was built. If the owner wants it kept as a specification, move the lasting parts to `.foundation/trlui_code_editor_specification.md` and point `CLAUDE.md` there. *The owner asked for the specification.*
- [x] Bump `Y` once for the whole feature, from master's current value (`versioning.md`). `cargo check` refreshes `Cargo.lock`. *0.13.0.*
- [x] Reinstall the app (`local-install.md`). The other worktree installs over the same exe, so tell the owner which one is in place.
- [x] Set C5 to Done, commit `feat: add the Code tab`, and tell the owner to restart Trlui. Merging into master is theirs to ask for.

## Verification
At the same time: `cargo test -p trlui-core`, `cargo test -p trlui-code`, `cargo test -p trlui-app`, `cargo test -p trlui-db`, `cargo test -p trlui-cli`. Then `cargo clippy --workspace --all-targets`.

## Definition of Done
- [x] Every box above is ticked, or has a line saying why not.
- [x] All tests pass and clippy is clean on the merged tree.
- [x] The measured table is filled in.
- [x] Version, index and rules are updated; app reinstalled; committed.

## Owner's checklist
What needs eyes, after restarting Trlui:
- [ ] The Code tab beside AI Sessions and Database: tree, worktree selector, empty states, name editing with an error, quick open, search with replace, the change bar, the dialogs.
- [ ] Minimum window size, 150 % scaling, long names, a deep tree.
- [ ] `Tab` through the sidebar and editor: the focus is always visible.
- [ ] A code block in a Claude chat, and the SQL editor.

## Left as they are
- macOS deletes through Finder; its Trash behaviour on a volume without one is untried.
- Texts of open files are still copied on the main thread after a pause in typing.
- CRLF pasted on macOS can shift search selections.
- A read-only file is now refused on macOS and Linux too; that was only run on Windows.
