---
description: Fail-closed destructive safety and MVP non-goals
alwaysApply: true
---

# Safety and MVP

- Never remove the main worktree.
- Never delete directories outside `<main>.worktrees/`.
- Exception: the Code tab moves files and folders the user picked to the recycle bin, only strictly inside the worktree chosen there, and never a `.git`.
- Never overwrite unknown future `config.json` versions (`version > 1` → refuse, leave disk untouched).
- Honor Spec §14 non-goals: no diff viewer, dark mode, settings UI, bare repos, persistent “always allow” rules, persistence of terminal processes or scrollback, or extra providers.
- Git/Claude/terminal subprocesses use the resolved login environment; set `GIT_TERMINAL_PROMPT=0` on Git commands.
- Never log database passwords, query text or results.
- The Database chat sends Claude the schema, query text and query errors only (database spec §17.3): never rows, passwords or connection settings. Its `claude` has no tools, hooks or MCP servers.
