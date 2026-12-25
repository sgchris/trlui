//! Entry point of every user-initiated Quit (`Cmd+Q`, `Cmd+W`, menu, close button).

use std::rc::Rc;

use gpui::{App, Entity, Window};

use crate::state::AppState;
use crate::state::quit::{QuitDecision, quit_decision};
use crate::ui::modals::confirm::{ConfirmSpec, open_confirm};

/// Quit at once when no Claude turn is running, otherwise ask first.
pub fn request_quit(state: &Entity<AppState>, window: &mut Window, cx: &mut App) {
    let decision = {
        let s = state.read(cx);
        quit_decision(s.working_sessions(), s.quit_prompt_open(), s.is_quitting())
    };
    match decision {
        QuitDecision::Ignore => {}
        QuitDecision::Surface => window.activate_window(),
        QuitDecision::Start => state.update(cx, |s, cx| s.begin_quit(cx)),
        QuitDecision::Prompt(body) => {
            // The dialog owns the token, so any way of dismissing it drops it.
            let token = Rc::new(());
            state.update(cx, |s, _| s.set_quit_prompt(Rc::downgrade(&token)));
            let state = state.clone();
            // A dialog in a minimized window would make Cmd+Q look dead.
            window.activate_window();
            open_confirm(
                ConfirmSpec {
                    title: "Quit Trlui?".into(),
                    body: body.into(),
                    items: vec![],
                    confirm_label: "Quit".into(),
                    destructive: true,
                },
                move |_, cx| {
                    let _open = &token;
                    state.update(cx, |s, cx| s.begin_quit(cx));
                },
                window,
                cx,
            );
        }
    }
}
