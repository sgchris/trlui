//! The window frame: title bar, tabs and quitting. It knows its screens only
//! through [`Screen`].

pub mod confirm;
pub mod quit;
pub mod save;
pub mod screen;
pub mod toast;

#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::time::Duration;

use gpui::{
    Action, AnyElement, App, Context, FontWeight, InteractiveElement, IntoElement, KeyBinding,
    ParentElement, Render, StatefulInteractiveElement, Styled, Subscription, WeakFocusHandle,
    Window, anchored, deferred, div, point, prelude::FluentBuilder as _, px,
};
use gpui_component::{TITLE_BAR_HEIGHT, TitleBar, WindowExt as _, h_flex, v_flex};
use gpui_kit_assets::IconName;
use trlui_core::config::WindowBounds;

use crate::layout::to_saved;
use crate::theme::{UI_FONT_SIZE, color, tokens};
use crate::ui::icon;
use self::quit::{QUIT_DRAIN_CAP, QUIT_KILL_AT, request_quit};
pub use self::screen::{Screen, UnfinishedWork};

/// Above any dialog layer.
const TITLE_BAR_PRIORITY: usize = 1000;
/// The tabs that have a number key, in order.
const MAC_TAB_KEYS: [&str; 9] = [
    "cmd-1", "cmd-2", "cmd-3", "cmd-4", "cmd-5", "cmd-6", "cmd-7", "cmd-8", "cmd-9",
];
const TAB_KEYS: [&str; 9] = [
    "ctrl-1", "ctrl-2", "ctrl-3", "ctrl-4", "ctrl-5", "ctrl-6", "ctrl-7", "ctrl-8", "ctrl-9",
];

/// Where the frame keeps what it remembers between starts.
pub trait ShellPrefs: 'static {
    fn active_tab(&self, cx: &App) -> String;
    fn set_active_tab(&self, id: &str, cx: &mut App);
    fn set_window_bounds(&self, bounds: WindowBounds, cx: &mut App);
}

/// Show the tab at this position, counted from 0.
#[derive(Clone, PartialEq, Action)]
#[action(namespace = trlui, no_json)]
pub struct ActivateTab(pub usize);

/// `Cmd+1`… on macOS. Elsewhere `Ctrl+1`…, left to a focused terminal.
pub fn bind_keys(cx: &mut App) {
    let (keys, context) = if cfg!(target_os = "macos") {
        (MAC_TAB_KEYS, None)
    } else {
        (TAB_KEYS, Some("!Terminal"))
    };
    cx.bind_keys(
        keys.into_iter()
            .enumerate()
            .map(|(i, key)| KeyBinding::new(key, ActivateTab(i), context)),
    );
}

pub struct Shell {
    screens: Vec<Rc<dyn Screen>>,
    active: usize,
    /// What had the focus when each screen was last left.
    last_focus: HashMap<&'static str, WeakFocusHandle>,
    prefs: Rc<dyn ShellPrefs>,
    quitting: bool,
    quit_finished: bool,
    quit_prompt: Weak<()>,
    /// When stragglers are killed, and when quitting stops waiting.
    deadlines: (Duration, Duration),
    _subscriptions: Vec<Subscription>,
}

impl Shell {
    /// `screens` must not be empty.
    pub fn new(
        screens: Vec<Rc<dyn Screen>>,
        prefs: Rc<dyn ShellPrefs>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        assert!(!screens.is_empty());
        let saved = prefs.active_tab(cx);
        let active = screens.iter().position(|s| s.id() == saved).unwrap_or(0);
        let bounds = cx.observe_window_bounds(window, |this, window, cx| {
            let saved = to_saved(window.window_bounds().get_bounds());
            this.prefs.set_window_bounds(saved, cx);
        });
        let focus_lost = cx.on_focus_lost(window, |this, window, cx| {
            this.screens[this.active].clone().focus(window, cx);
        });
        let screen = screens[active].clone();
        screen.focus(window, cx);
        // Notifications live on the window root, which wraps this view after `new`.
        cx.defer_in(window, move |_, window, cx| screen.shown(window, cx));
        Self {
            screens,
            active,
            last_focus: HashMap::new(),
            prefs,
            quitting: false,
            quit_finished: false,
            quit_prompt: Weak::new(),
            deadlines: (QUIT_KILL_AT, QUIT_DRAIN_CAP),
            _subscriptions: vec![bounds, focus_lost],
        }
    }

    /// Switch to the screen with this id. An unknown one does nothing.
    pub fn activate(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.screens.iter().position(|s| s.id() == id) else {
            return;
        };
        if index == self.active {
            return;
        }
        let left = self.screens[self.active].id();
        match window.focused(cx) {
            Some(focused) => self.last_focus.insert(left, focused.downgrade()),
            None => self.last_focus.remove(left),
        };
        self.active = index;
        let screen = self.screens[index].clone();
        self.prefs.set_active_tab(screen.id(), cx);
        match self.last_focus.get(screen.id()).and_then(WeakFocusHandle::upgrade) {
            Some(handle) => window.focus(&handle, cx),
            None => screen.focus(window, cx),
        }
        screen.shown(window, cx);
        cx.notify();
    }

    #[cfg(test)]
    pub fn active_id(&self) -> &'static str {
        self.screens[self.active].id()
    }

    pub fn is_quitting(&self) -> bool {
        self.quitting
    }

    pub fn quit_finished(&self) -> bool {
        self.quit_finished
    }

    fn quit_prompt_open(&self) -> bool {
        self.quit_prompt.strong_count() > 0
    }

    fn set_quit_prompt(&mut self, token: Weak<()>) {
        self.quit_prompt = token;
    }

    fn unfinished_work(&self, cx: &App) -> Vec<UnfinishedWork> {
        self.screens.iter().flat_map(|s| s.unfinished_work(cx)).collect()
    }

    #[cfg(test)]
    fn set_deadlines(&mut self, kill_at: Duration, cap: Duration) {
        self.deadlines = (kill_at, cap);
    }

    fn render_tabs(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let tabs = self.screens.iter().enumerate().map(|(index, screen)| {
            let selected = index == self.active;
            let (id, hex) = (screen.id(), if selected { tokens::ACCENT } else { tokens::TEXT_MUTED });
            h_flex()
                .id(id)
                .h(px(28.0))
                .px(px(8.0))
                .gap_1()
                .items_center()
                .rounded(px(6.0))
                .cursor_pointer()
                .text_color(color(hex))
                .when(selected, |tab| tab.bg(color(tokens::SELECTION_BG)))
                .when(!selected, |tab| tab.hover(|tab| tab.bg(color(tokens::HOVER))))
                .child(icon(screen.icon(), hex))
                .child(screen.title())
                .on_click(cx.listener(move |this, _, window, cx| this.activate(id, window, cx)))
        });
        // `occlude` keeps the window drag area from taking the click.
        div()
            .occlude()
            .debug_selector(|| "window-tabs".into())
            .child(h_flex().gap_1().children(tabs))
    }

    /// App mark, name and tabs in the window's own title bar.
    fn render_title_bar(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let shell = cx.entity();
        let extra = self.screens[self.active].clone().title_bar(window, cx);
        let title_bar = TitleBar::new()
            // Only Linux calls this; elsewhere the system close reaches the same path.
            .on_close_window(move |_, window, cx| request_quit(&shell, window, cx))
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .children(extra.map(|e| div().occlude().child(e)))
                    .child(icon(IconName::SquareTerminal, tokens::ACCENT))
                    .child(div().font_weight(FontWeight::SEMIBOLD).child("Trlui"))
                    .when(self.screens.len() > 1, |row| row.child(self.render_tabs(cx))),
            );
        // An open dialog covers the window and would take the clicks meant for the
        // window buttons, so the bar is then painted above it.
        if window.has_active_dialog(cx) {
            div()
                .h(TITLE_BAR_HEIGHT)
                .flex_none()
                .child(
                    deferred(
                        anchored().position(point(px(0.0), px(0.0))).child(
                            div().occlude().w(window.viewport_size().width).child(title_bar),
                        ),
                    )
                    .with_priority(TITLE_BAR_PRIORITY),
                )
                .into_any_element()
        } else {
            title_bar.into_any_element()
        }
    }
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let title_bar = self.render_title_bar(window, cx);
        let view = self.screens[self.active].view();
        v_flex()
            .size_full()
            .relative()
            .bg(color(tokens::SURFACE))
            .text_color(color(tokens::TEXT))
            .text_size(px(UI_FONT_SIZE))
            .on_action(cx.listener(|this, tab: &ActivateTab, window, cx| {
                if let Some(id) = this.screens.get(tab.0).map(|s| s.id()) {
                    this.activate(id, window, cx);
                }
            }))
            .child(title_bar)
            .child(v_flex().flex_1().min_h_0().child(view))
            .when(self.quitting, |root| {
                root.child(
                    div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .bottom_0()
                        // The window can still be moved or minimized.
                        .top(TITLE_BAR_HEIGHT)
                        .occlude()
                        .flex()
                        .items_center()
                        .justify_center()
                        .bg(color(tokens::SURFACE))
                        .child("Quitting…"),
                )
            })
    }
}
