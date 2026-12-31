//! The Database tab, as the window frame sees it.

use std::rc::Rc;

use gpui::{AnyView, App, AppContext as _, Entity, SharedString, Task, Window};
use gpui_kit_assets::IconName;
use trlui_core::TrluiPaths;

use super::claude::ClaudeHost;
use super::state::DbState;
use super::view::DatabaseView;
use crate::shell::{Screen, UnfinishedWork};

pub const DATABASE_ID: &str = "database";

/// The work a chat's unfinished answers are.
fn answers(count: usize) -> Option<UnfinishedWork> {
    let text = match count {
        0 => return None,
        1 => "1 AI answer is still being written".to_string(),
        n => format!("{n} AI answers are still being written"),
    };
    Some(UnfinishedWork {
        text,
        warning: None,
    })
}

/// What quitting would interrupt.
pub fn unfinished(queries: usize, exports: usize, transactions: usize) -> Vec<UnfinishedWork> {
    let counted = |n: usize, one: &str, many: &str| {
        (n > 0).then(|| format!("{n} {}", if n == 1 { one } else { many }))
    };
    let work = |text, warning: Option<&str>| UnfinishedWork {
        text,
        warning: warning.map(Into::into),
    };
    [
        counted(queries, "query is still running", "queries are still running")
            .map(|t| work(t, None)),
        counted(exports, "download is not finished", "downloads are not finished")
            .map(|t| work(t, None)),
        counted(transactions, "transaction is open", "transactions are open")
            .map(|t| work(t, Some("Uncommitted changes will be lost."))),
    ]
    .into_iter()
    .flatten()
    .collect()
}

pub struct DatabaseScreen {
    db: Entity<DbState>,
    view: Entity<DatabaseView>,
}

impl DatabaseScreen {
    pub fn new(
        paths: TrluiPaths,
        claude: Rc<dyn ClaudeHost>,
        window: &mut Window,
        cx: &mut App,
    ) -> Self {
        let db = cx.new(|cx| DbState::new(paths, cx));
        let view = {
            let db = db.clone();
            cx.new(|cx| DatabaseView::new(db, claude, window, cx))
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

    fn unfinished_work(&self, cx: &App) -> Vec<UnfinishedWork> {
        let db = self.db.read(cx);
        let (queries, exports, transactions) = db.unfinished_counts(cx);
        let mut work = unfinished(queries, exports, transactions);
        work.extend(answers(db.answering(cx)));
        work
    }

    fn shutdown(&self, cx: &mut App) -> Task<()> {
        self.db.update(cx, |db, cx| db.shutdown(cx))
    }

    fn kill(&self, cx: &mut App) {
        self.db.update(cx, |db, cx| db.kill_all(cx));
    }

    fn flush(&self, cx: &mut App) {
        self.db.update(cx, |db, _| {
            db.flush_sync();
            db.delete_spools();
        });
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::time::{Duration, Instant};

    use gpui::{App, Entity, TestAppContext, VisualTestContext};
    use trlui_core::TrluiPaths;
    use trlui_core::config::WindowBounds;
    use trlui_core::ids::{ConnectionId, TabId};

    use super::*;
    use crate::database::session::{Activity, DbSession, ExportFormat, Exported};
    use crate::database::test_support::{FakeClaude, sqlite, tab};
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

    #[test]
    fn unfinished_texts() {
        let texts = |q, e, t| -> Vec<(String, Option<String>)> {
            unfinished(q, e, t)
                .into_iter()
                .map(|w| (w.text, w.warning))
                .collect()
        };
        assert!(texts(0, 0, 0).is_empty());
        let lost = Some("Uncommitted changes will be lost.".to_string());
        assert_eq!(
            texts(1, 1, 1),
            [
                ("1 query is still running".to_string(), None),
                ("1 download is not finished".to_string(), None),
                ("1 transaction is open".to_string(), lost.clone()),
            ]
        );
        assert_eq!(
            texts(2, 2, 2),
            [
                ("2 queries are still running".to_string(), None),
                ("2 downloads are not finished".to_string(), None),
                ("2 transactions are open".to_string(), lost),
            ]
        );
    }

    const ROWS: &str = "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c LIMIT 2000) SELECT x FROM c";
    const ENDLESS: &str = "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c) SELECT count(*) FROM c";

    /// A window with only the Database tab, and one SQLite connection.
    struct Quitting<'a> {
        shell: Entity<Shell>,
        screen: Rc<dyn Screen>,
        db: Entity<DbState>,
        session: Entity<DbSession>,
        id: ConnectionId,
        tab: TabId,
        paths: TrluiPaths,
        cx: &'a mut VisualTestContext,
        dir: tempfile::TempDir,
    }

    fn quitting(cx: &mut TestAppContext) -> Quitting<'_> {
        cx.executor().allow_parking();
        let dir = tempfile::tempdir().unwrap();
        let paths = TrluiPaths::from_base(dir.path().join(".trlui"));
        cx.update(gpui_component::init);
        let mut built = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let claude = Rc::new(FakeClaude::new(dir.path()));
            let screen = DatabaseScreen::new(paths.clone(), claude, window, cx);
            let db = screen.db.clone();
            let screen: Rc<dyn Screen> = Rc::new(screen);
            let screens = vec![screen.clone()];
            let shell = cx.new(|cx| Shell::new(screens, Rc::new(Prefs::default()), window, cx));
            built = Some((shell.clone(), screen, db));
            gpui_component::Root::new(shell, window, cx)
        });
        let (shell, screen, db) = built.unwrap();
        let config = sqlite("a", dir.path().join("a.db"));
        let (id, tab) = (config.id.clone(), tab(&config));
        let session = db.update(cx, |db, cx| {
            db.save_connection(config, cx);
            db.select(&id, cx);
            db.session(&tab, cx).unwrap()
        });
        Quitting {
            shell,
            screen,
            db,
            session,
            id,
            tab,
            paths,
            cx,
            dir,
        }
    }

    impl Quitting<'_> {
        fn step(&mut self) {
            self.cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(2));
            self.cx.executor().advance_clock(Duration::from_millis(10));
        }

        fn run(&mut self, sql: &str) {
            self.session
                .update(self.cx, |s, cx| s.run_now(sql.into(), 0, cx));
            let started = Instant::now();
            while !self
                .session
                .read_with(self.cx, |s, _| matches!(s.activity(), Activity::Idle))
            {
                assert!(started.elapsed() < Duration::from_secs(5), "timed out");
                self.step();
            }
        }

        fn work(&mut self) -> Vec<String> {
            let screen = self.screen.clone();
            self.cx.update(|_, cx| {
                screen
                    .unfinished_work(cx)
                    .into_iter()
                    .map(|w| w.text)
                    .collect()
            })
        }

        /// Quit and wait, within the 6 s the frame has.
        fn quit(&mut self) {
            let shell = self.shell.clone();
            self.cx
                .update(|_, cx| shell.update(cx, |s, cx| s.begin_quit(cx)));
            let started = Instant::now();
            while !self.cx.update(|_, cx| shell.read(cx).quit_finished()) {
                assert!(started.elapsed() < Duration::from_secs(6), "quit never finished");
                self.step();
            }
        }
    }

    #[gpui::test]
    fn quit_cancels_export_and_removes_part_file(cx: &mut TestAppContext) {
        let mut q = quitting(cx);
        q.run(ROWS);
        let target = q.dir.path().join("out.csv");
        let out = target.clone();
        q.session.update(q.cx, |s, cx| {
            s.export(out, ExportFormat::Csv, cx).unwrap();
        });
        assert_eq!(q.work(), ["1 download is not finished"]);
        q.quit();
        assert!(!target.exists() && !q.dir.path().join("out.csv.part").exists());
    }

    #[gpui::test]
    fn quit_with_an_endless_query_finishes_in_time(cx: &mut TestAppContext) {
        let mut q = quitting(cx);
        q.run("begin");
        q.session
            .update(q.cx, |s, cx| s.run_now(ENDLESS.into(), 0, cx));
        for _ in 0..20 {
            q.step();
        }
        assert_eq!(q.work(), ["1 query is still running", "1 transaction is open"]);
        q.quit();
        q.session.update(q.cx, |s, cx| {
            assert!(matches!(s.activity(), Activity::Idle));
            // Nothing new starts once quitting.
            s.run_now("select 1".into(), 0, cx);
            assert!(matches!(s.activity(), Activity::Idle));
        });
    }

    #[gpui::test]
    fn quit_deletes_spool_files(cx: &mut TestAppContext) {
        let mut q = quitting(cx);
        q.run("create table t (x)");
        q.run(&format!("insert into t {ROWS} returning x"));
        let spooled = || {
            std::fs::read_dir(q.paths.db_tmp_dir())
                .into_iter()
                .flatten()
                .count()
        };
        assert_eq!(spooled(), 1);
        let paths = q.paths.clone();
        q.quit();
        assert_eq!(
            std::fs::read_dir(paths.db_tmp_dir())
                .into_iter()
                .flatten()
                .count(),
            0
        );
    }

    #[gpui::test]
    fn emergency_stop_keeps_the_text(cx: &mut TestAppContext) {
        let q = quitting(cx);
        let tab = q.tab.clone();
        q.db.update(q.cx, |db, cx| db.set_query(&tab, "select 42".into(), 0, 0, cx));
        q.session
            .update(q.cx, |s, cx| s.run_now(ENDLESS.into(), 0, cx));
        q.cx.run_until_parked();
        let shell = q.shell.clone();
        q.cx.update(|_, cx| shell.update(cx, |s, cx| s.emergency_stop(cx)));
        assert_eq!(
            trlui_db::store::load_query(&q.paths, &q.tab).unwrap(),
            "select 42"
        );
    }

    #[gpui::test]
    fn deleting_a_connection_ends_its_download_aloud(cx: &mut TestAppContext) {
        let mut q = quitting(cx);
        q.run(ROWS);
        let done = Rc::new(RefCell::new(Vec::new()));
        let seen = done.clone();
        let session = q.session.clone();
        q.cx.update(|_, cx| {
            cx.subscribe(&session, move |_, event: &Exported, _| {
                seen.borrow_mut().push(event.result.clone());
            })
            .detach();
        });
        let target = q.dir.path().join("out.csv");
        let out = target.clone();
        q.session.update(q.cx, |s, cx| {
            s.export(out, ExportFormat::Csv, cx).unwrap();
        });
        let id = q.id.clone();
        q.db.update(q.cx, |db, cx| db.delete_connection(&id, cx));
        q.step();
        assert_eq!(*done.borrow(), [Err("Download cancelled.".to_string())]);
        assert!(!target.exists() && !q.dir.path().join("out.csv.part").exists());
    }

    #[gpui::test]
    fn database_works_without_ai_sessions(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let dir = tempfile::tempdir().unwrap();
        let paths = TrluiPaths::from_base(dir.path().join(".trlui"));
        cx.update(gpui_component::init);
        let mut built = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let claude = Rc::new(FakeClaude::new(dir.path()));
            let screens: Vec<Rc<dyn Screen>> =
                vec![Rc::new(DatabaseScreen::new(paths.clone(), claude, window, cx))];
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
