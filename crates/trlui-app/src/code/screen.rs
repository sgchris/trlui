//! The Code tab, as the window frame sees it.

use std::path::Path;
use std::rc::Rc;

use gpui::{AnyView, App, AppContext as _, Entity, SharedString, Task, Window};
use gpui_kit_assets::IconName;
use trlui_core::TrluiPaths;

use super::documents::Documents;
use super::state::CodeState;
use super::view::CodeView;
use super::worktrees::WorktreeSource;
use crate::shell::{Screen, UnfinishedWork};

pub const CODE_ID: &str = "code";

/// Chooses the worktree of the tab by its path.
pub type Opener = Rc<dyn Fn(&Path, &mut App)>;

pub struct CodeScreen {
    state: Entity<CodeState>,
    view: Entity<CodeView>,
}

impl CodeScreen {
    /// Call once: it also installs the tab's keys.
    pub fn new(
        paths: TrluiPaths,
        source: Rc<dyn WorktreeSource>,
        window: &mut Window,
        cx: &mut App,
    ) -> Self {
        super::grammars::install();
        super::top_bar::bind_keys(cx);
        super::tree_view::bind_keys(cx);
        super::editor::install(cx);
        super::quick_open::bind_keys(cx);
        super::editor::bind_find_keys(cx);
        super::search_view::bind_keys(cx);
        let state = cx.new(|cx| CodeState::new(paths, source, cx));
        let view = {
            let state = state.clone();
            cx.new(|cx| CodeView::new(state, window, cx))
        };
        Self { state, view }
    }
}

impl CodeScreen {
    /// Chooses the worktree of this tab, for whoever holds its path. A path
    /// that isn't listed or is missing on disk changes nothing.
    pub fn opener(&self) -> Opener {
        let state = self.state.clone();
        Rc::new(move |path, cx| state.update(cx, |state, cx| state.select(path, cx)))
    }

    fn documents<'a>(&self, cx: &'a App) -> &'a Entity<Documents> {
        self.view.read(cx).documents()
    }
}

impl Screen for CodeScreen {
    fn id(&self) -> &'static str {
        CODE_ID
    }

    fn title(&self) -> SharedString {
        "Code".into()
    }

    fn icon(&self) -> IconName {
        IconName::CodeXml
    }

    fn view(&self) -> AnyView {
        self.view.clone().into()
    }

    fn focus(&self, window: &mut Window, cx: &mut App) {
        let handle = self.view.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
    }

    fn shown(&self, _window: &mut Window, cx: &mut App) {
        self.state.update(cx, |state, cx| state.shown(cx));
    }

    fn unfinished_work(&self, cx: &App) -> Vec<UnfinishedWork> {
        let mut work = self.documents(cx).read(cx).unfinished_work(cx);
        if self.view.read(cx).is_replacing(cx) {
            work.push(UnfinishedWork {
                text: "A replacement in files is running".into(),
                warning: Some("Files may be left unchanged, without Undo.".into()),
            });
        }
        work
    }

    /// Waits for running saves and replacements; nothing is saved by itself.
    fn shutdown(&self, cx: &mut App) -> Task<()> {
        let replacing = self.view.read(cx).stop(cx);
        let documents = self.documents(cx).clone();
        let saving = documents.update(cx, |documents, cx| documents.finish_saving(cx));
        cx.background_spawn(async move {
            saving.await;
            replacing.await;
        })
    }

    fn kill(&self, _cx: &mut App) {}

    fn flush(&self, cx: &mut App) {
        let documents = self.documents(cx).clone();
        documents.update(cx, |documents, cx| documents.remember_now(cx));
        self.state.update(cx, |state, _| state.flush_sync());
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::time::{Duration, Instant};

    use gpui::TestAppContext;
    use trlui_code::store::{self, Loaded};
    use trlui_core::config::WindowBounds;

    use super::*;
    use crate::code::test_support::{FakeSource, worktree};
    use crate::shell::{Shell, ShellPrefs};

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
    fn the_tab_remembers_its_worktree_and_quits_at_once(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        let dir = tempfile::tempdir().unwrap();
        let paths = TrluiPaths::from_base(dir.path().join(".trlui"));
        let source = Rc::new(FakeSource::new(
            vec![worktree("trlui", "master", "/a")],
            None,
            cx,
        ));
        let mut built = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let screen = CodeScreen::new(paths.clone(), source, window, cx);
            assert_eq!((screen.id(), screen.title().as_ref()), ("code", "Code"));
            let screens: Vec<Rc<dyn Screen>> = vec![Rc::new(screen)];
            let shell = cx.new(|cx| Shell::new(screens, Rc::new(Prefs::default()), window, cx));
            built = Some(shell.clone());
            gpui_component::Root::new(shell, window, cx)
        });
        cx.run_until_parked();
        let shell = built.unwrap();
        cx.update(|_, cx| shell.update(cx, |s, cx| s.begin_quit(cx)));
        let started = Instant::now();
        while !cx.update(|_, cx| shell.read(cx).quit_finished()) {
            assert!(
                started.elapsed() < Duration::from_secs(5),
                "quit never finished"
            );
            std::thread::sleep(Duration::from_millis(5));
            cx.run_until_parked();
        }
        // Written by the flush, without waiting for the delay.
        let Loaded::Ok(config) = store::load(&paths).unwrap() else {
            panic!("no code.json");
        };
        assert_eq!(config.worktree, Some("/a".into()));
    }
}
