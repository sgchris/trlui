//! The Database tab, as the window frame sees it.

use gpui::{AnyView, App, AppContext as _, Entity, SharedString, Task, Window};
use gpui_kit_assets::IconName;
use trlui_core::TrluiPaths;

use super::state::DbState;
use super::view::DatabaseView;
use crate::shell::Screen;

pub const DATABASE_ID: &str = "database";

pub struct DatabaseScreen {
    db: Entity<DbState>,
    view: Entity<DatabaseView>,
}

impl DatabaseScreen {
    pub fn new(paths: TrluiPaths, window: &mut Window, cx: &mut App) -> Self {
        let db = cx.new(|cx| DbState::new(paths, cx));
        let view = {
            let db = db.clone();
            cx.new(|cx| DatabaseView::new(db, window, cx))
        };
        Self { db, view }
    }
}

impl Screen for DatabaseScreen {
    fn id(&self) -> &'static str {
        DATABASE_ID
    }

    fn title(&self) -> SharedString {
        "Database".into()
    }

    fn icon(&self) -> IconName {
        IconName::Database
    }

    fn view(&self) -> AnyView {
        self.view.clone().into()
    }

    fn focus(&self, window: &mut Window, cx: &mut App) {
        let handle = self.view.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
    }

    fn shown(&self, window: &mut Window, cx: &mut App) {
        self.view.update(cx, |view, cx| view.shown(window, cx));
    }

    fn shutdown(&self, cx: &mut App) -> Task<()> {
        self.db.update(cx, |db, cx| db.drop_sessions(cx));
        Task::ready(())
    }

    fn kill(&self, cx: &mut App) {
        self.db.update(cx, |db, cx| db.drop_sessions(cx));
    }

    fn flush(&self, cx: &mut App) {
        self.db.update(cx, |db, _| db.flush_sync());
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::time::{Duration, Instant};

    use gpui::{App, TestAppContext};
    use trlui_core::TrluiPaths;
    use trlui_core::config::WindowBounds;

    use super::*;
    use crate::shell::{Screen, Shell, ShellPrefs};

    #[derive(Default)]
    struct Prefs(RefCell<String>);

    impl ShellPrefs for Prefs {
        fn active_tab(&self, _: &App) -> String {
            self.0.borrow().clone()
        }
        fn set_active_tab(&self, id: &str, _: &mut App) {
            *self.0.borrow_mut() = id.into();
        }
        fn set_window_bounds(&self, _: WindowBounds, _: &mut App) {}
    }

    #[gpui::test]
    fn database_works_without_ai_sessions(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let dir = tempfile::tempdir().unwrap();
        let paths = TrluiPaths::from_base(dir.path().join(".trlui"));
        cx.update(gpui_component::init);
        let mut built = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let screens: Vec<Rc<dyn Screen>> =
                vec![Rc::new(DatabaseScreen::new(paths.clone(), window, cx))];
            let shell = cx.new(|cx| Shell::new(screens, Rc::new(Prefs::default()), window, cx));
            built = Some(shell.clone());
            gpui_component::Root::new(shell, window, cx)
        });
        cx.run_until_parked();
        let shell = built.unwrap();
        cx.update(|window, cx| {
            shell.update(cx, |s, cx| {
                s.activate("sessions", window, cx);
                assert_eq!(s.active_id(), "database");
                s.begin_quit(cx);
            })
        });
        let started = Instant::now();
        while !cx.update(|_, cx| shell.read(cx).quit_finished()) {
            assert!(started.elapsed() < Duration::from_secs(5), "quit never finished");
            std::thread::sleep(Duration::from_millis(5));
            cx.run_until_parked();
        }
    }
}
