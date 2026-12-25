//! Window frame: tool banner, resizable sidebar and main panel.

use std::collections::HashMap;

use gpui_kit_assets::IconName;
use gpui::{
    AppContext as _,
    Context, DragMoveEvent, Empty, Entity, FocusHandle, InteractiveElement, IntoElement, MouseButton,
    MouseUpEvent, ParentElement, prelude::FluentBuilder as _, Render, StatefulInteractiveElement, Styled, Subscription, Window,
    anchored, deferred, div, point, px,
};
use gpui_component::Disableable as _;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::notification::Notification;
use gpui_component::{TITLE_BAR_HEIGHT, TitleBar, WindowExt, h_flex, v_flex};

use crate::actions::{AddProject, NewSession, NewTerminal, StopTurn, ToggleSidebar};
use crate::layout::{HANDLE_HIT, HANDLE_VISIBLE, MAIN_MIN, clamp_sidebar_width, to_saved};
use crate::state::{ActiveView, AppState, ToastKind, ToolchainState};
use crate::theme::{UI_FONT_SIZE, color, tokens};
use crate::ui::banner::{ToolBanner, banner_messages};
use crate::ui::chat::ChatView;
use crate::ui::sidebar::SidebarView;
use crate::ui::quit::request_quit;
use crate::ui::{icon, icon_button};
use crate::ui::terminal::TerminalView;
use trlui_core::ids::SessionId;
use crate::state::TerminalRowId;

const EMPTY_STATE_COPY: &str = "Select a session or terminal, or add a project";

/// Above any dialog layer.
const TITLE_BAR_PRIORITY: usize = 1000;

struct DraggedSidebar;

impl Render for DraggedSidebar {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        Empty
    }
}

pub struct WorkspaceView {
    app_state: Entity<AppState>,
    sidebar: Entity<SidebarView>,
    chat_views: HashMap<SessionId, Entity<ChatView>>,
    terminal_views: HashMap<TerminalRowId, Entity<TerminalView>>,
    last_focused_terminal: Option<TerminalRowId>,
    live_width: Option<f32>,
    /// Keeps actions dispatching through this view when nothing else is focused.
    focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl WorkspaceView {
    pub fn new(app_state: Entity<AppState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let observe = cx.observe_in(&app_state, window, |this, _state, window, cx| {
            this.drain_toasts(window, cx);
            cx.notify();
        });
        let bounds = cx.observe_window_bounds(window, |this, window, cx| {
            let saved = to_saved(window.window_bounds().get_bounds());
            this.app_state
                .update(cx, |state, cx| state.set_window_bounds(saved, cx));
        });
        let activation = cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() {
                this.app_state.update(cx, |s, cx| s.on_app_activated(cx));
            }
        });
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let focus_lost =
            cx.on_focus_lost(window, |this, window, cx| window.focus(&this.focus, cx));
        let sidebar = {
            let state = app_state.clone();
            cx.new(|cx| SidebarView::new(state, window, cx))
        };
        let this = Self {
            app_state,
            sidebar,
            chat_views: HashMap::new(),
            terminal_views: HashMap::new(),
            last_focused_terminal: None,
            live_width: None,
            focus,
            _subscriptions: vec![observe, bounds, activation, focus_lost],
        };
        // Notifications live on the window root, which wraps this view after `new`.
        cx.defer_in(window, |this, window, cx| this.drain_toasts(window, cx));
        this
    }

    fn new_session(&mut self, cx: &mut Context<Self>) {
        self.app_state.update(cx, |s, cx| {
            let Some((pid, wid)) = s.actionable_target() else {
                return;
            };
            if let Some(id) = s.new_session(&pid, &wid, cx) {
                s.select_session(id.clone(), cx);
                s.request_composer_focus(id);
            }
        });
    }

    fn new_terminal(&mut self, cx: &mut Context<Self>) {
        self.app_state.update(cx, |s, cx| {
            if let Some((pid, wid)) = s.actionable_target() {
                s.new_terminal(&pid, &wid, cx);
            }
        });
    }

    fn drain_toasts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let toasts = self.app_state.update(cx, |state, _| state.take_toasts());
        for toast in toasts {
            let note = match toast.kind {
                ToastKind::Error => Notification::error(toast.message).autohide(false),
                ToastKind::Info => Notification::info(toast.message),
            };
            window.push_notification(note, cx);
        }
    }

    fn finish_drag(&mut self, cx: &mut Context<Self>) {
        if let Some(w) = self.live_width.take() {
            self.app_state
                .update(cx, |state, cx| state.set_sidebar_width(w, cx));
            cx.notify();
        }
    }

    /// The cached chat view for `id`, created on first use.
    fn chat_view(
        &mut self,
        id: &SessionId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<ChatView>> {
        if let Some(v) = self.chat_views.get(id) {
            return Some(v.clone());
        }
        let state = self.app_state.clone();
        let session = state.update(cx, |s, cx| s.session_entity(id, cx))?;
        let sid = id.clone();
        let view = cx.new(|cx| ChatView::new(state, sid, session, window, cx));
        self.chat_views.insert(id.clone(), view.clone());
        Some(view)
    }

    /// The cached terminal view for `id`, created on first use.
    fn terminal_view(
        &mut self,
        id: TerminalRowId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<TerminalView>> {
        if let Some(v) = self.terminal_views.get(&id) {
            return Some(v.clone());
        }
        let state = self.app_state.clone();
        let entity = state.read(cx).terminal_entity(id)?;
        let view = cx.new(|cx| TerminalView::new(state, entity, window, cx));
        self.terminal_views.insert(id, view.clone());
        Some(view)
    }

    fn render_main_panel(
        &mut self,
        view: &ActiveView,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let panel = div()
            .flex_1()
            .min_w(px(MAIN_MIN))
            .h_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(color(tokens::SURFACE));
        match view {
            ActiveView::Session(id) => {
                let chat = self.chat_view(id, window, cx);
                let focus = self
                    .app_state
                    .update(cx, |s, _| s.take_composer_focus_request());
                match chat {
                    Some(chat) => {
                        if focus.as_ref() == Some(id) {
                            chat.update(cx, |c, cx| c.focus_composer(window, cx));
                        }
                        div()
                            .flex_1()
                            .min_w(px(MAIN_MIN))
                            .h_full()
                            .child(chat)
                            .into_any_element()
                    }
                    None => panel.into_any_element(),
                }
            }
            ActiveView::Terminal(id) => {
                let term = self.terminal_view(*id, window, cx);
                match term {
                    Some(term) => {
                        if self.last_focused_terminal != Some(*id) {
                            self.last_focused_terminal = Some(*id);
                            term.update(cx, |t, cx| t.focus(window, cx));
                        }
                        div()
                            .flex_1()
                            .min_w(px(MAIN_MIN))
                            .h_full()
                            .child(term)
                            .into_any_element()
                    }
                    None => panel.into_any_element(),
                }
            }
            ActiveView::Empty => panel.child(self.render_empty_state(cx)).into_any_element(),
        }
    }
}

impl WorkspaceView {
    /// App mark, name and sidebar toggle in the window's own title bar.
    fn render_title_bar(&mut self, cx: &mut Context<Self>) -> TitleBar {
        let state = self.app_state.clone();
        // Only Linux calls this; elsewhere the system close reaches the same path.
        TitleBar::new()
            .on_close_window(move |_, window, cx| request_quit(&state, window, cx))
            .child(
            h_flex()
                .gap_2()
                .items_center()
                // `occlude` keeps the window drag area from taking the click.
                .child(div().occlude().child(
                    icon_button("toggle-sidebar", IconName::PanelLeft)
                        .tooltip("Toggle sidebar")
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_sidebar(cx))),
                ))
                .child(icon(IconName::SquareTerminal, tokens::ACCENT))
                .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child("Trlui")),
        )
    }

    /// What to do when nothing is selected.
    fn render_empty_state(&mut self, cx: &mut Context<Self>) -> gpui::Div {
        let state = self.app_state.read(cx);
        let git_ok = state.git_available();
        let has_target = state.actionable_target().is_some();
        let add = Button::new("empty-add-project")
            .label("Add project")
            .icon(IconName::FolderPlus)
            .disabled(!git_ok)
            .on_click(cx.listener(|this, _, _, cx| {
                this.app_state.update(cx, |s, cx| s.add_project_via_picker(cx));
            }));
        let mut actions = h_flex().gap_2();
        if has_target {
            actions = actions
                .child(
                    Button::new("empty-new-session")
                        .primary()
                        .label("New session")
                        .icon(IconName::MessageSquarePlus)
                        .on_click(cx.listener(|this, _, _, cx| this.new_session(cx))),
                )
                .child(add);
        } else {
            actions = actions.child(add.primary());
        }
        v_flex()
            .items_center()
            .gap_3()
            .px(px(24.0))
            .child(
                div()
                    .size(px(56.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(14.0))
                    .bg(color(tokens::SELECTION_BG))
                    .child(icon(IconName::SquareTerminal, tokens::ACCENT).size(px(28.0))),
            )
            .child(div().text_color(color(tokens::TEXT_MUTED)).child(EMPTY_STATE_COPY))
            .child(actions)
    }

    fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        self.app_state.update(cx, |s, cx| {
            let visible = s.config().ui.sidebar_visible;
            s.set_sidebar_visible(!visible, cx);
        });
    }
}

impl Render for WorkspaceView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let state = self.app_state.read(cx);
        let config = state.config();
        let sidebar_visible = config.ui.sidebar_visible;
        let stored_width = config.ui.sidebar_width;
        let banner = match state.toolchain() {
            ToolchainState::Ready(status) => Some(ToolBanner::new(banner_messages(status))),
            ToolchainState::Resolving => None,
        };
        let active_view = state.active_view().clone();
        let live_sessions: Vec<SessionId> = config
            .projects
            .iter()
            .flat_map(|p| &p.worktrees)
            .flat_map(|w| &w.sessions)
            .map(|s| s.id.clone())
            .collect();
        self.chat_views.retain(|id, _| live_sessions.contains(id));
        let live_terminals = state.terminal_ids();
        self.terminal_views.retain(|id, _| live_terminals.contains(id));
        let viewport_w = f32::from(window.viewport_size().width);
        let width = clamp_sidebar_width(self.live_width.unwrap_or(stored_width), viewport_w);

        let mut body = h_flex().flex_1().min_h_0();
        if sidebar_visible {
            body = body
                .child(
                    div()
                        .w(px(width))
                        .h_full()
                        .flex_none()
                        .bg(color(tokens::CHROME))
                        .child(self.sidebar.clone()),
                )
                .child(
                    div()
                        .id("sidebar-handle")
                        .w(px(HANDLE_VISIBLE))
                        .h_full()
                        .flex_none()
                        .bg(color(tokens::BORDER))
                        .relative()
                        .child(
                            div()
                                .id("sidebar-handle-hit")
                                .absolute()
                                .top_0()
                                .left(px(-(HANDLE_HIT - HANDLE_VISIBLE) / 2.0))
                                .w(px(HANDLE_HIT))
                                .h_full()
                                .cursor_col_resize()
                                .on_drag(DraggedSidebar, |_, _, _, cx| cx.new(|_| DraggedSidebar)),
                        ),
                );
        }
        if !matches!(active_view, ActiveView::Terminal(_)) {
            self.last_focused_terminal = None;
        }
        let main_panel = self.render_main_panel(&active_view, window, cx);
        // An open dialog covers the window and would take the clicks meant for the
        // window buttons, so the bar is then painted above it.
        let title_bar = self.render_title_bar(cx);
        let title_bar = if window.has_active_dialog(cx) {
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
        };
        body = body.child(main_panel);

        let state = self.app_state.read(cx);
        let quitting = state.is_quitting();
        // A handler exists only while its action applies; that is what greys out the menu.
        let has_target = state.actionable_target().is_some();
        let turn = state.active_turn();

        v_flex()
            .size_full()
            .relative()
            .bg(color(tokens::SURFACE))
            .text_color(color(tokens::TEXT))
            .text_size(px(UI_FONT_SIZE))
            .on_drag_move(cx.listener(
                |this, e: &DragMoveEvent<DraggedSidebar>, window, cx| {
                    let w = clamp_sidebar_width(
                        f32::from(e.event.position.x),
                        f32::from(window.viewport_size().width),
                    );
                    this.live_width = Some(w);
                    cx.notify();
                },
            ))
            .on_drop(cx.listener(|this, _: &DraggedSidebar, _, cx| this.finish_drag(cx)))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _, cx| this.finish_drag(cx)),
            )
            .on_action(cx.listener(|this, _: &ToggleSidebar, _, cx| this.toggle_sidebar(cx)))
            .on_action(cx.listener(|this, _: &AddProject, _, cx| {
                this.app_state.update(cx, |s, cx| s.add_project_via_picker(cx));
            }))
            .when(has_target, |root| {
                root.on_action(cx.listener(|this, _: &NewSession, _, cx| this.new_session(cx)))
                    .on_action(cx.listener(|this, _: &NewTerminal, _, cx| this.new_terminal(cx)))
            })
            .when_some(turn, |root, id| {
                root.on_action(cx.listener(move |this, _: &StopTurn, _, cx| {
                    this.app_state.update(cx, |s, cx| {
                        if let Some(session) = s.session_entity(&id, cx) {
                            session.update(cx, |e, cx| e.stop_turn(cx));
                        }
                    });
                }))
            })
            .child(div().track_focus(&self.focus))
            .child(title_bar)
            .children(banner)
            .child(body)
            .when(quitting, |root| {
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
