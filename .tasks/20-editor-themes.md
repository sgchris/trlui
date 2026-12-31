# Task 20: Code Editor Themes

Specs: code editor specification §4, §11, §14.

## Definition of Done

- [x] 1. A theme picker sits left of the wrap and text size buttons of the Code tab.
- [x] 2. It offers Trlui, GitHub Light, One Light, Solarized Light, Catppuccin Latte and Gruvbox Light, and colours the Code editor only.
- [x] 3. The choice is remembered in `code.json`; an unknown name shows Trlui.

## Testing & Verification

`cargo test -p trlui-code -p trlui-app`, then a screenshot of each theme and of the Database editor.

## Decisions

- Light themes only.
- "Trlui" is the editor as it was.
