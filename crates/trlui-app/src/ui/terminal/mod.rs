//! Embedded terminal view (Spec §7.5): grid canvas, input, exit overlay and status bar.

pub mod canvas;
pub mod input;
pub mod layout;
pub mod palette;

use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use alacritty_terminal::grid::Scroll;
use alacritty_terminal::selection::SelectionType;
use gpui::{
    App, Bounds, ClipboardItem, Context, Entity, FocusHandle, Focusable, Font, InteractiveElement,
    IntoElement, Keystroke, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    ParentElement, Pixels, Render, ScrollDelta, ScrollEvent, StatefulInteractiveElement, Styled,
    Subscription, Window, div, px,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::{Copy, Paste};
use gpui_component::{Sizable as _, h_flex, v_flex};

use self::canvas::{CellMetrics, measure, terminal_canvas};
use self::input::{
    KeyAction, MouseBtn, MouseKind, WheelAccum, alt_scroll_bytes, key_action, mouse_report,
    paste_bytes, should_report_mouse,
};
use self::layout::pixel_to_point;
use crate::state::terminal_model::grid_size;
use crate::state::{AppState, TerminalEntity, registry};
use crate::theme::{TERMINAL_FONT_SIZE, color, pick_mono_font, tokens};
use crate::ui::sidebar::branch_label;
use crate::ui::{cut_text, status_bar_shell, status_item};
use gpui_kit_assets::IconName;

const GRID_PADDING: f32 = 14.0;
const COPIED_FOR: Duration = Duration::from_millis(1500);

pub struct TerminalView {
    app_state: Entity<AppState>,
    entity: Entity<TerminalEntity>,
    focus: FocusHandle,
    metrics: Option<CellMetrics>,
    font: Font,
    grid_bounds: Rc<Cell<Bounds<Pixels>>>,
    wheel: WheelAccum,
    /// Button held while the app receives mouse reports.
    reporting: Option<MouseBtn>,
    selecting: bool,
    drag_moved: bool,
    last_report_cell: Option<(usize, usize)>,
    copied_until: Option<Instant>,
    _subs: Vec<Subscription>,
}

impl Focusable for TerminalView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl TerminalView {
    pub fn new(
        app_state: Entity<AppState>,
        entity: Entity<TerminalEntity>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let family = pick_mono_font(&cx.text_system().all_font_names());
        let font = gpui::font(family);
        let metrics = Some(measure(window, &font));
        let focus = cx.focus_handle();
        // Ahead of key bindings, so a focused terminal gets Tab, Escape and every
        // other key the app or its widgets have bound.
        let this = cx.weak_entity();
        let keys = cx.intercept_keystrokes(move |ev, window, cx| {
            this.update(cx, |this, cx| {
                if this.focus.is_focused(window) {
                    this.on_key(&ev.keystroke, cx);
                }
            })
            .ok();
        });
        let subs = vec![
            keys,
            cx.observe(&entity, |_, _, cx| cx.notify()),
            cx.observe(&app_state, |_, _, cx| cx.notify()),
            cx.on_focus_in(&focus, window, |_, _, cx| cx.notify()),
            cx.on_focus_out(&focus, window, |_, _, _, cx| cx.notify()),
        ];
        Self {
            app_state,
            entity,
            focus,
            metrics,
            font,
            grid_bounds: Rc::new(Cell::new(Bounds::default())),
            wheel: WheelAccum::default(),
            reporting: None,
            selecting: false,
            drag_moved: false,
            last_report_cell: None,
            copied_until: None,
            _subs: subs,
        }
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        window.focus(&self.focus, cx);
    }

    fn metrics(&self) -> CellMetrics {
        self.metrics.unwrap_or(CellMetrics {
            cell_width: px(TERMINAL_FONT_SIZE * 0.6),
            line_height: px(TERMINAL_FONT_SIZE * 1.4),
            ascent: px(TERMINAL_FONT_SIZE),
        })
    }

    /// Viewport `(col, row)`, grid point and side for a window position.
    fn cell_at(
        &self,
        pos: gpui::Point<Pixels>,
        cx: &App,
    ) -> (usize, usize, alacritty_terminal::index::Point, alacritty_terminal::index::Side) {
        let b = self.grid_bounds.get();
        let m = self.metrics();
        let (cols, rows) = grid_size(
            f32::from(b.size.width),
            f32::from(b.size.height),
            f32::from(m.cell_width),
            f32::from(m.line_height),
        );
        let (x, y) = (f32::from(pos.x - b.origin.x), f32::from(pos.y - b.origin.y));
        let offset = self
            .entity
            .read(cx)
            .term()
            .map(|t| t.lock().grid().display_offset())
            .unwrap_or(0);
        let (cw, lh) = (f32::from(m.cell_width), f32::from(m.line_height));
        let (vp, _) = pixel_to_point(x, y, cw, lh, cols as usize, rows as usize, 0);
        let (point, side) = pixel_to_point(x, y, cw, lh, cols as usize, rows as usize, offset);
        (vp.column.0, vp.line.0.max(0) as usize, point, side)
    }

    /// `false` when nothing is selected.
    fn copy_selection(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(text) = self.entity.read(cx).selection_text() else {
            return false;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        true
    }

    /// Copy, then drop the selection so the next `ctrl-c` interrupts.
    fn copy_and_deselect(&mut self, cx: &mut Context<Self>) -> bool {
        let copied = self.copy_selection(cx);
        if copied {
            self.entity.update(cx, |e, cx| e.clear_selection(cx));
        }
        copied
    }

    /// `false` when the clipboard has no text.
    fn paste_clipboard(&mut self, cx: &mut Context<Self>) -> bool {
        let text = cx.read_from_clipboard().and_then(|c| c.text());
        let Some(text) = text.filter(|t| !t.is_empty()) else {
            return false;
        };
        let bytes = paste_bytes(&text, self.entity.read(cx).mode());
        self.send(bytes, cx);
        true
    }

    fn send(&mut self, bytes: Vec<u8>, cx: &mut Context<Self>) {
        self.entity.update(cx, |e, _| e.write(bytes));
    }

    /// Stops the keystroke unless it is left to the app.
    fn on_key(&mut self, keystroke: &Keystroke, cx: &mut Context<Self>) {
        let mode = self.entity.read(cx).mode();
        match key_action(keystroke, mode, cfg!(windows)) {
            KeyAction::Send(bytes) => self.send(bytes, cx),
            KeyAction::Copy => {
                self.copy_selection(cx);
            }
            KeyAction::Paste => {
                self.paste_clipboard(cx);
            }
            KeyAction::CopyOrSend(bytes) => {
                if !self.copy_and_deselect(cx) {
                    self.send(bytes, cx);
                }
            }
            KeyAction::PasteOrSend(bytes) => {
                if !self.paste_clipboard(cx) {
                    self.send(bytes, cx);
                }
            }
            KeyAction::Propagate => return,
            KeyAction::Ignore => {}
        }
        cx.stop_propagation();
    }

    fn report(&mut self, btn: MouseBtn, kind: MouseKind, ev_mods: gpui::Modifiers, pos: gpui::Point<Pixels>, cx: &mut Context<Self>) -> bool {
        let mode = self.entity.read(cx).mode();
        let (col, row, ..) = self.cell_at(pos, cx);
        match mouse_report(btn, kind, col, row, ev_mods, mode) {
            Some(bytes) => {
                self.entity.update(cx, |e, _| e.write(bytes));
                true
            }
            None => false,
        }
    }

    fn mouse_down(&mut self, btn: MouseBtn, ev: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        let mode = self.entity.read(cx).mode();
        if should_report_mouse(mode, ev.modifiers.shift) {
            self.reporting = Some(btn);
            self.last_report_cell = None;
            self.report(btn, MouseKind::Press, ev.modifiers, ev.position, cx);
            return;
        }
        // As in Windows consoles: right-click copies the selection, else pastes.
        if cfg!(windows) && btn == MouseBtn::Right {
            if !self.copy_and_deselect(cx) {
                self.paste_clipboard(cx);
            }
            return;
        }
        if btn != MouseBtn::Left {
            return;
        }
        let ty = match ev.click_count {
            1 => SelectionType::Simple,
            2 => SelectionType::Semantic,
            _ => SelectionType::Lines,
        };
        let (_, _, point, side) = self.cell_at(ev.position, cx);
        self.entity.update(cx, |e, cx| e.start_selection(ty, point, side, cx));
        self.selecting = true;
        self.drag_moved = false;
    }

    fn mouse_move(&mut self, ev: &MouseMoveEvent, cx: &mut Context<Self>) {
        if self.reporting.is_some() && ev.pressed_button.is_none() {
            // The release happened outside the grid.
            self.reporting = None;
        }
        if let Some(btn) = self.reporting {
            let (col, row, ..) = self.cell_at(ev.position, cx);
            if self.last_report_cell != Some((col, row)) {
                self.last_report_cell = Some((col, row));
                self.report(btn, MouseKind::Drag, ev.modifiers, ev.position, cx);
            }
            return;
        }
        if !self.selecting || ev.pressed_button != Some(MouseButton::Left) {
            return;
        }
        self.drag_moved = true;
        let b = self.grid_bounds.get();
        if ev.position.y < b.origin.y {
            self.entity.update(cx, |e, cx| e.scroll(Scroll::Delta(1), cx));
        } else if ev.position.y > b.bottom() {
            self.entity.update(cx, |e, cx| e.scroll(Scroll::Delta(-1), cx));
        }
        let (_, _, point, side) = self.cell_at(ev.position, cx);
        self.entity.update(cx, |e, cx| e.update_selection(point, side, cx));
    }

    fn mouse_up(&mut self, btn: MouseBtn, ev: &MouseUpEvent, cx: &mut Context<Self>) {
        if self.reporting == Some(btn) {
            self.reporting = None;
            self.report(btn, MouseKind::Release, ev.modifiers, ev.position, cx);
            return;
        }
        if btn == MouseBtn::Left && self.selecting {
            self.selecting = false;
            if ev.click_count == 1 && !self.drag_moved {
                self.entity.update(cx, |e, cx| e.clear_selection(cx));
            }
        }
    }

    fn on_scroll(&mut self, ev: &ScrollEvent, cx: &mut Context<Self>) {
        let m = self.metrics();
        let lh = f32::from(m.line_height);
        let dy = match ev.delta {
            ScrollDelta::Pixels(p) => f32::from(p.y),
            ScrollDelta::Lines(p) => p.y * lh,
        };
        let lines = self.wheel.lines(dy, lh);
        if lines == 0 {
            return;
        }
        let mode = self.entity.read(cx).mode();
        if should_report_mouse(mode, ev.modifiers.shift) {
            let btn = if lines > 0 { MouseBtn::WheelUp } else { MouseBtn::WheelDown };
            for _ in 0..lines.unsigned_abs() {
                self.report(btn, MouseKind::Press, ev.modifiers, ev.position, cx);
            }
        } else if let Some(bytes) = alt_scroll_bytes(lines, mode) {
            self.entity.update(cx, |e, _| e.write(bytes));
        } else {
            self.entity.update(cx, |e, cx| e.scroll(Scroll::Delta(lines), cx));
        }
        cx.stop_propagation();
    }

    fn render_status_bar(&mut self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let st = self.app_state.read(cx);
        let id = self.entity.read(cx).id();
        let location = st.terminal_location(id).and_then(|(pid, wid)| {
            let path = registry::find_worktree(st.config(), &pid, &wid)?.path.clone();
            Some((pid, wid, path))
        });
        let worktree = location.as_ref().map(|(p, w, _)| (p.clone(), w.clone()));
        let (path_text, full_path, branch) = match &location {
            Some((_, wid, path)) => (
                st.paths().shorten_tilde(path),
                Some(path.clone()),
                branch_label(st.branch(wid)),
            ),
            None => (String::new(), None, String::new()),
        };
        let label = self.entity.read(cx).status().status_label();
        let copied = self.copied_until.is_some_and(|t| t > Instant::now());
        let path_text = if copied { "Copied".to_string() } else { path_text };
        let path_item = div()
            .id("term-sb-path")
            .min_w_0()
            .cursor_pointer()
            .hover(|s| s.text_color(color(tokens::TEXT)))
            .child(status_item(IconName::Folder, path_text))
            .on_click(cx.listener(move |this, ev: &gpui::ClickEvent, _, cx| {
                let Some(path) = full_path.clone() else { return };
                if ev.modifiers().platform {
                    if let Some((pid, wid)) = &worktree {
                        this.app_state
                            .update(cx, |s, cx| s.reveal_worktree(pid, wid, &path, cx));
                    }
                    return;
                }
                cx.write_to_clipboard(ClipboardItem::new_string(path.display().to_string()));
                this.copied_until = Some(Instant::now() + COPIED_FOR);
                cx.notify();
                cx.spawn(async move |this, cx| {
                    smol::Timer::after(COPIED_FOR).await;
                    this.update(cx, |_, cx| cx.notify()).ok();
                })
                .detach();
            }));
        status_bar_shell()
            .child(path_item)
            .child(status_item(IconName::GitBranch, branch))
            .child(div().flex_1())
            .child(label)
            .into_any_element()
    }
}

impl Render for TerminalView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.metrics.is_none() {
            self.metrics = Some(measure(window, &self.font));
        }
        let metrics = self.metrics();
        let focused = self.focus.is_focused(window);
        let banner = self.entity.read(cx).status().banner();
        let grid = terminal_canvas(
            self.entity.clone(),
            metrics,
            self.font.clone(),
            focused,
            self.grid_bounds.clone(),
        );
        let mut area = div()
            .id("term-grid")
            .flex_1()
            .min_h_0()
            .w_full()
            .relative()
            .bg(color(palette::DEFAULT_BG))
            .key_context("Terminal")
            .track_focus(&self.focus)
            // The Edit menu. Elsewhere `ctrl-c` is bound to Copy and must reach the shell.
            .on_action(cx.listener(|this, _: &Copy, _, cx| {
                if cfg!(target_os = "macos") {
                    this.copy_selection(cx);
                } else {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &Paste, _, cx| {
                if cfg!(target_os = "macos") {
                    this.paste_clipboard(cx);
                } else {
                    cx.propagate();
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, w, cx| this.mouse_down(MouseBtn::Left, ev, w, cx)),
            )
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(|this, ev: &MouseDownEvent, w, cx| this.mouse_down(MouseBtn::Middle, ev, w, cx)),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, ev: &MouseDownEvent, w, cx| this.mouse_down(MouseBtn::Right, ev, w, cx)),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseUpEvent, _, cx| this.mouse_up(MouseBtn::Left, ev, cx)),
            )
            .on_mouse_up(
                MouseButton::Middle,
                cx.listener(|this, ev: &MouseUpEvent, _, cx| this.mouse_up(MouseBtn::Middle, ev, cx)),
            )
            .on_mouse_up(
                MouseButton::Right,
                cx.listener(|this, ev: &MouseUpEvent, _, cx| this.mouse_up(MouseBtn::Right, ev, cx)),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseUpEvent, _, cx| this.mouse_up(MouseBtn::Left, ev, cx)),
            )
            .on_mouse_up_out(
                MouseButton::Middle,
                cx.listener(|this, ev: &MouseUpEvent, _, cx| this.mouse_up(MouseBtn::Middle, ev, cx)),
            )
            .on_mouse_up_out(
                MouseButton::Right,
                cx.listener(|this, ev: &MouseUpEvent, _, cx| this.mouse_up(MouseBtn::Right, ev, cx)),
            )
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| this.mouse_move(ev, cx)))
            .on_scroll(cx.listener(|this, ev: &ScrollEvent, _, cx| this.on_scroll(ev, cx)))
            .child(
                div()
                    .size_full()
                    .p(px(GRID_PADDING))
                    .child(grid),
            );
        if let Some(text) = banner {
            let entity = self.entity.clone();
            area = area.child(
                h_flex()
                    .absolute()
                    .left_0()
                    .right_0()
                    .bottom_0()
                    .px(px(12.0))
                    .py(px(6.0))
                    .gap(px(12.0))
                    .items_center()
                    .bg(color(tokens::CHROME))
                    .border_t_1()
                    .border_color(color(tokens::BORDER))
                    .text_color(color(tokens::TEXT_MUTED))
                    .child(div().flex_1().min_w_0().child(cut_text("term-exit", text)))
                    .child(
                        Button::new("term-restart")
                            .small()
                            .primary()
                            .label("Restart")
                            .on_click(move |_, _, cx| entity.update(cx, |e, cx| e.restart(cx))),
                    ),
            );
        }
        let status_bar = self.render_status_bar(cx);
        v_flex()
            .size_full()
            .bg(color(tokens::SURFACE))
            .child(area)
            .child(status_bar)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actions::Quit;
    use crate::state::terminal_model::TermStopBudget;
    use crate::state::terminal_pty::SpawnSpec;
    use gpui::{AppContext as _, KeyBinding, TestAppContext, actions};
    use trlui_core::config::Config;
    use trlui_core::paths::TrluiPaths;

    actions!(terminal_test, [Probe]);

    #[gpui::test]
    fn focused_terminal_takes_keys_before_app_bindings(cx: &mut TestAppContext) {
        // The shell runs on real threads.
        cx.executor().allow_parking();
        let tmp = tempfile::tempdir().unwrap();
        let paths = TrluiPaths::from_base(tmp.path().to_path_buf());
        let hits = Rc::new(Cell::new(0));
        let quits = Rc::new(Cell::new(0));
        cx.update(|cx| {
            gpui_component::init(cx);
            crate::actions::bind_keys(cx);
            cx.bind_keys(
                ["tab", "shift-tab", "escape", "ctrl-shift-t", "ctrl-."]
                    .map(|k| KeyBinding::new(k, Probe, None)),
            );
            cx.bind_keys([KeyBinding::new("cmd-q", Quit, None)]);
            let h = hits.clone();
            cx.on_action(move |_: &Probe, _| h.set(h.get() + 1));
            let q = quits.clone();
            cx.on_action(move |_: &Quit, _| q.set(q.get() + 1));
        });
        let mut terminal = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let app_state = cx.new(|cx| AppState::new(paths, Config::default(), cx));
            // A shell that can't start: keys are routed the same, without a PTY.
            let spec = SpawnSpec {
                program: tmp.path().join("no-shell"),
                args: Vec::new(),
                cwd: tmp.path().to_path_buf(),
                env: Default::default(),
                cols: 80,
                rows: 24,
                cell_width: 8,
                cell_height: 16,
            };
            let entity = cx.new(|cx| TerminalEntity::new(crate::state::TerminalRowId(1), "t".into(), 1, spec, cx));
            let view = cx.new(|cx| TerminalView::new(app_state, entity, window, cx));
            terminal = Some(view.clone());
            gpui_component::Root::new(view, window, cx)
        });
        let terminal = terminal.unwrap();
        cx.update(|window, cx| {
            terminal.update(cx, |t, cx| t.focus(window, cx));
            window.draw(cx).clear(cx);
        });

        cx.simulate_keystrokes("tab shift-tab escape ctrl-shift-t ctrl-.");
        assert_eq!(hits.get(), 0, "app bindings took keys from the terminal");
        cx.simulate_keystrokes("cmd-q");
        assert_eq!(quits.get(), 1, "platform chords stay with the app");

        cx.update(|window, cx| {
            window.blur(cx);
            window.draw(cx).clear(cx);
        });
        cx.simulate_keystrokes("tab");
        assert_eq!(hits.get(), 1, "an unfocused terminal must not take keys");
    }

    /// A real `cmd`: paste from the clipboard, then copy what it shows.
    #[cfg(windows)]
    #[gpui::test]
    fn pastes_into_and_copies_from_the_shell(cx: &mut TestAppContext) {
        // The shell and login-environment lookup run on real threads.
        cx.executor().allow_parking();
        let tmp = tempfile::tempdir().unwrap();
        let paths = TrluiPaths::from_base(tmp.path().to_path_buf());
        cx.update(gpui_component::init);
        let mut parts = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let app_state = cx.new(|cx| AppState::new(paths, Config::default(), cx));
            let spec = SpawnSpec {
                program: "cmd.exe".into(),
                args: Vec::new(),
                cwd: tmp.path().to_path_buf(),
                env: std::env::vars().collect(),
                cols: 80,
                rows: 24,
                cell_width: 8,
                cell_height: 16,
            };
            let entity = cx.new(|cx| TerminalEntity::new(crate::state::TerminalRowId(1), "t".into(), 1, spec, cx));
            let view = cx.new(|cx| TerminalView::new(app_state, entity.clone(), window, cx));
            parts = Some((view.clone(), entity));
            gpui_component::Root::new(view, window, cx)
        });
        let (view, entity) = parts.unwrap();
        cx.update(|window, cx| {
            view.update(cx, |t, cx| t.focus(window, cx));
            window.draw(cx).clear(cx);
        });

        let row_of = |cx: &mut gpui::VisualTestContext, needle: &str| {
            let end = Instant::now() + Duration::from_secs(10);
            loop {
                let term = cx.read(|cx| entity.read(cx).term()).unwrap();
                let snap = self::layout::snapshot(&term.lock());
                let found = snap.rows.iter().position(|r| {
                    r.iter().map(|c| c.ch).collect::<String>().contains(needle)
                });
                if let Some(row) = found {
                    return row;
                }
                assert!(Instant::now() < end, "{needle} never showed");
                std::thread::sleep(Duration::from_millis(50));
            }
        };
        row_of(cx, ">");

        cx.write_to_clipboard(ClipboardItem::new_string("trlui-pasted".into()));
        cx.simulate_keystrokes("ctrl-v");
        let row = row_of(cx, "trlui-pasted");

        cx.write_to_clipboard(ClipboardItem::new_string(String::new()));
        cx.update(|_, cx| {
            use alacritty_terminal::index::{Column, Line, Point, Side};
            entity.update(cx, |e, cx| {
                let point = Point::new(Line(row as i32), Column(0));
                e.start_selection(SelectionType::Lines, point, Side::Left, cx);
            });
        });
        cx.simulate_keystrokes("ctrl-c");
        let copied = cx.read_from_clipboard().and_then(|c| c.text()).unwrap_or_default();
        assert!(copied.contains("trlui-pasted"), "copied {copied:?}");
        assert_eq!(cx.read(|cx| entity.read(cx).selection_text()), None);

        cx.update(|_, cx| entity.update(cx, |e, cx| e.shutdown(TermStopBudget::single(), cx)).detach());
    }
}
