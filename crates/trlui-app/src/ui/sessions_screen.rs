//! The AI Sessions tab, as the window frame sees it.

use gpui::{
    AnyElement, AnyView, App, AppContext as _, Entity, IntoElement as _, SharedString, Task, Window,
};
use gpui_kit_assets::IconName;
use trlui_core::config::WindowBounds;

use crate::shell::{Screen, ShellPrefs, UnfinishedWork};
use crate::state::AppState;
use crate::ui::icon_button;
use crate::ui::workspace::WorkspaceView;

pub const SESSIONS_ID: &str = "sessions";

pub struct SessionsScreen {
    state: Entity<AppState>,
    view: Entity<WorkspaceView>,
}

impl SessionsScreen {
    pub fn new(state: Entity<AppState>, window: &mut Window, cx: &mut App) -> Self {
        let view = {
            let state = state.clone();
            cx.new(|cx| WorkspaceView::new(state, window, cx))
        };
        Self { state, view }
    }
}

impl Screen for SessionsScreen {
    fn id(&self) -> &'static str {
        SESSIONS_ID
    }

    fn title(&self) -> SharedString {
        "AI Sessions".into()
    }

    fn icon(&self) -> IconName {
        IconName::MessageSquare
    }

    fn view(&self) -> AnyView {
        self.view.clone().into()
    }

    fn title_bar(&self, _window: &mut Window, _cx: &mut App) -> Option<AnyElement> {
        use gpui_component::button::Button;
        let view = self.view.clone();
        let toggle: Button = icon_button("toggle-sidebar", IconName::PanelLeft)
            .tooltip("Toggle sidebar")
            .on_click(move |_, _, cx| view.update(cx, |v, cx| v.toggle_sidebar(cx)));
        Some(toggle.into_any_element())
    }

    fn focus(&self, window: &mut Window, cx: &mut App) {
        let handle = self.view.read(cx).focus_handle();
        window.focus(&handle, cx);
    }

    fn unfinished_work(&self, cx: &App) -> Vec<UnfinishedWork> {
        let text = match self.state.read(cx).working_sessions() {
            0 => return vec![],
            1 => "1 Claude session is still working".to_string(),
            n => format!("{n} Claude sessions are still working"),
        };
        vec![UnfinishedWork { text, warning: None }]
    }

    fn shutdown(&self, cx: &mut App) -> Task<()> {
        self.state.update(cx, |s, cx| s.shutdown(cx))
    }

    fn kill(&self, cx: &mut App) {
        self.state.update(cx, |s, cx| s.kill_all(cx));
    }

    fn flush(&self, cx: &mut App) {
        self.state.update(cx, |s, cx| s.flush_sync(cx));
    }
}

/// The configuration has one writer, so the frame's settings go through it.
impl ShellPrefs for Entity<AppState> {
    fn active_tab(&self, cx: &App) -> String {
        self.read(cx).config().ui.active_tab.clone()
    }

    fn set_active_tab(&self, id: &str, cx: &mut App) {
        self.update(cx, |s, cx| s.set_active_tab(id, cx));
    }

    fn set_window_bounds(&self, bounds: WindowBounds, cx: &mut App) {
        self.update(cx, |s, cx| s.set_window_bounds(bounds, cx));
    }
}
