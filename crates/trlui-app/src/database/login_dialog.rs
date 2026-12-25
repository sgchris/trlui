//! Asking for a username and password after a rejected login.

use std::cell::Cell;

use gpui::{
    App, AppContext as _, Context, Entity, Focusable as _, IntoElement, ParentElement as _, Render,
    Styled as _, Window, div, px,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::{Input, InputState};
use gpui_component::switch::Switch;
use gpui_component::{WindowExt as _, h_flex, v_flex};
use trlui_db::model::{Password, Target};

use super::session::{ConnState, DbSession};
use super::state::DbState;
use crate::theme::{META_FONT_SIZE, Status, color, tokens};

pub struct LoginForm {
    session: Entity<DbSession>,
    db: Entity<DbState>,
    username: Entity<InputState>,
    password: Entity<InputState>,
    save_password: bool,
}

pub fn open_login(session: Entity<DbSession>, db: Entity<DbState>, window: &mut Window, cx: &mut App) {
    show(session, db, window, cx);
}

pub(super) fn show(
    session: Entity<DbSession>,
    db: Entity<DbState>,
    window: &mut Window,
    cx: &mut App,
) -> Entity<LoginForm> {
    let known = match &session.read(cx).config().target {
        Target::Postgres(pg) => (pg.username.clone().unwrap_or_default(), pg.save_password),
        Target::Sqlite(_) => (String::new(), true),
    };
    let form = cx.new(|cx| LoginForm {
        username: cx.new(|cx| InputState::new(window, cx).default_value(known.0.clone())),
        password: cx.new(|cx| InputState::new(window, cx).masked(true)),
        save_password: known.1,
        session,
        db,
    });
    let first = Cell::new(true);
    let shown = form.clone();
    window.open_dialog(cx, move |dialog, window, cx| {
        if first.replace(false) {
            let handle = shown.read(cx).username.focus_handle(cx);
            window.focus(&handle, cx);
        }
        let connect = shown.clone();
        dialog
            .title("Log in")
            .on_ok(move |_, window, cx| {
                connect.update(cx, |form, cx| form.connect(window, cx));
                false
            })
            .child(shown.clone())
    });
    form
}

impl LoginForm {
    #[cfg(test)]
    pub fn username(&self) -> &Entity<InputState> {
        &self.username
    }

    fn connect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let username = self.username.read(cx).value().trim().to_string();
        let password = self.password.read(cx).value().to_string();
        let username = (!username.is_empty()).then_some(username);
        let password = (!password.is_empty()).then(|| Password::new(password));
        let id = self.session.read(cx).config().id.clone();
        let save = self.save_password;
        let (name, secret) = (username.clone(), password.clone());
        self.db
            .update(cx, |db, cx| db.set_login(&id, name, secret, save, cx));
        self.session
            .update(cx, |s, cx| s.set_login(username, password, cx));
        window.close_dialog(cx);
    }
}

impl Render for LoginForm {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let error = match self.session.read(cx).conn() {
            ConnState::Failed(e) => Some(e.message.clone()),
            _ => None,
        };
        let labelled = |label: &'static str, input: Input| {
            v_flex()
                .gap_1()
                .child(
                    div()
                        .text_size(px(META_FONT_SIZE))
                        .text_color(color(tokens::TEXT_MUTED))
                        .child(label),
                )
                .child(input)
        };
        v_flex()
            .gap_3()
            .children(error.map(|e| div().text_color(color(Status::Error.hex())).child(e)))
            .child(labelled("Username", Input::new(&self.username)))
            .child(labelled("Password", Input::new(&self.password).mask_toggle()))
            .child(
                Switch::new("login-save")
                    .label("Save password")
                    .checked(self.save_password)
                    .on_click(cx.listener(|this, on: &bool, _, cx| {
                        this.save_password = *on;
                        cx.notify();
                    })),
            )
            .child(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(
                        Button::new("login-cancel")
                            .label("Cancel")
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        Button::new("login-connect")
                            .label("Connect")
                            .primary()
                            .on_click(cx.listener(|this, _, window, cx| this.connect(window, cx))),
                    ),
            )
    }
}
