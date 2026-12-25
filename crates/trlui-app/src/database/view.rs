//! Everything below the title bar while the Database tab is shown.

use gpui::{
    Context, Entity, FocusHandle, InteractiveElement as _, IntoElement, ParentElement as _, Render,
    Styled as _, Subscription, Window, div,
};
use gpui_component::{WindowExt as _, v_flex};

use super::state::DbState;
use crate::theme::{color, tokens};

pub struct DatabaseView {
    db: Entity<DbState>,
    /// Keeps actions dispatching through this view when nothing else is focused.
    focus: FocusHandle,
    _observe: Subscription,
}

impl DatabaseView {
    pub fn new(db: Entity<DbState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let observe = cx.observe_in(&db, window, |this, _, window, cx| {
            this.drain_notices(window, cx);
            cx.notify();
        });
        // Notifications live on the window root, which wraps this view after `new`.
        cx.defer_in(window, |this, window, cx| this.drain_notices(window, cx));
        Self {
            db,
            focus: cx.focus_handle(),
            _observe: observe,
        }
    }

    pub fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }

    fn drain_notices(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for notice in self.db.update(cx, |db, _| db.take_notices()) {
            window.push_notification(notice.notification(), cx);
        }
    }
}

impl Render for DatabaseView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let locked = self.db.read(cx).locked().map(str::to_string);
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .key_context("Database")
            .track_focus(&self.focus)
            .child(
                div()
                    .text_color(color(tokens::TEXT_MUTED))
                    .child(locked.unwrap_or_else(|| "Connect to a database to run queries".into())),
            )
    }
}
