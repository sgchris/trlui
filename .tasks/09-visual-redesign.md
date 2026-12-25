# Task 09 — Visual Redesign

**Depends on:** 06, 07, 08. **Spec:** §7.1, §7.3, §7.4, §7.5.

## Problems
No icon assets registered (text glyphs stand in for icons); 13 px base font scales small text below 10 px; no monospace font on Windows; 32 px + 8 px gaps between transcript rows; flat sidebar hierarchy; no session header, content column or empty-state actions.

## Design
Signature element: a branch rail from each worktree through its sessions, where each node is the session status. Colors, type and shape per Spec §7.1.

## Definition of Done
Each item is its own commit, checked with screenshots.
- [ ] Foundation: Lucide assets, font lookup, theme tokens and type scale.
- [ ] Window: custom title bar.
- [ ] Sidebar: branch rail, hierarchy, hover/selection, icon buttons, Reply label.
- [ ] Chat: session header, 760 px column, row spacing, tool icons and read grouping.
- [ ] Composer and status bar.
- [ ] Cards, dialogs, banner, terminal bar, empty state.
- [ ] Final pass: minimum window size, long names, keyboard focus, `cargo test`, reinstall `trlui-app`.
