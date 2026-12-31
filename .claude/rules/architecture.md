---
description: Crate boundaries, async runtime, and config ownership
alwaysApply: true
---

# Architecture invariants

- `trlui-core`, `trlui-cli`, `trlui-db` and `trlui-code` must never depend on `gpui`, `gpui-component`, `alacritty_terminal`, or `tokio`.
- All async work uses `smol` (GPUI’s executor family): `smol::process`, `smol::channel`, `smol::Timer`.
- Only `AppState` mutates persisted config and drives the debounced/atomic `config.json` writer.
- Only `DbState` writes `databases.json`, `queries/`, `db_chats.json` and `db-chats/`.
- Only `CodeState` writes `code.json`.
- Keep headless logic in `trlui-core`; UI and process entities stay in `trlui-app`.
- What both AI Sessions and the Database chat use lives in `trlui-app/src/agent/` and `ui/{composer,message,pickers}.rs`; it may not name a screen's state. The same holds for `ui/line_commands.rs`, which the Code and Database editors share.
- Pin crate versions to Spec §2.2; do not bump without an explicit request.
- Each tab is a `Screen` in its own module. Screens never refer to each other or to `Shell`'s internals; `Shell` never refers to a screen's types; only `main.rs` lists them.
