---
description: Fail-closed destructive safety and MVP non-goals
alwaysApply: true
---

# Safety and MVP

- Never remove the main worktree.
- Never delete directories outside `<main>.worktrees/`.
- Never overwrite unknown future `config.json` versions (`version > 1` → refuse, leave disk untouched).
- Honor Spec §14 non-goals: no editor for project files, diff viewer, dark mode, settings UI, bare repos, persistent “always allow” rules, persistence of terminal processes or scrollback, or extra providers.
- Git/Claude/terminal subprocesses use the resolved login environment; set `GIT_TERMINAL_PROMPT=0` on Git commands.
- Never log database passwords, query text or results.
