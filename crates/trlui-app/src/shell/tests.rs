//! The frame, driven through fake screens.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{
    AnyView, App, AppContext as _, Context, Entity, FocusHandle, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, SharedString, Styled as _, Task, TestAppContext,
    VisualTestContext, Window, actions, div,
};
use gpui_kit_assets::IconName;
use trlui_core::config::WindowBounds;

use super::quit::quit_question;
use super::{Screen, Shell, ShellPrefs, UnfinishedWork};

actions!(shell_tests, [Ping]);

type Log = Rc<RefCell<Vec<String>>>;

struct FakeView {
    id: &'static str,
    log: Log,
    root: FocusHandle,
    inner: FocusHandle,
}

impl Render for FakeView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .track_focus(&self.root)
            .on_action(cx.listener(|this, _: &Ping, _, _| {
                this.log.borrow_mut().push(format!("ping {}", this.id));
            }))
            .child(div().track_focus(&self.inner))
    }
}

#[derive(Clone)]
struct FakeScreen {
    id: &'static str,
    log: Log,
    view: Entity<FakeView>,
    hang: bool,
}

impl FakeScreen {
    fn note(&self, what: &str) {
        self.log.borrow_mut().push(format!("{what} {}", self.id));
    }
}

impl Screen for FakeScreen {
    fn id(&self) -> &'static str {
        self.id
    }
    fn title(&self) -> SharedString {
        self.id.into()
    }
    fn icon(&self) -> IconName {
        IconName::Database
    }
    fn view(&self) -> AnyView {
        self.view.clone().into()
    }
    fn focus(&self, window: &mut Window, cx: &mut App) {
        let handle = self.view.read(cx).root.clone();
        window.focus(&handle, cx);
    }
    fn shutdown(&self, cx: &mut App) -> Task<()> {
        self.note("shutdown");
        if self.hang {
            cx.spawn(async |_| std::future::pending::<()>().await)
        } else {
            Task::ready(())
        }
    }
    fn kill(&self, _: &mut App) {
        self.note("kill");
    }
    fn flush(&self, _: &mut App) {
        self.note("flush");
    }
}

#[derive(Clone, Default)]
struct FakePrefs(Rc<RefCell<String>>);

impl ShellPrefs for FakePrefs {
    fn active_tab(&self, _: &App) -> String {
        self.0.borrow().clone()
    }
    fn set_active_tab(&self, id: &str, _: &mut App) {
        *self.0.borrow_mut() = id.into();
    }
    fn set_window_bounds(&self, _: WindowBounds, _: &mut App) {}
}

struct Fixture<'a> {
    shell: Entity<Shell>,
    screens: Vec<FakeScreen>,
    log: Log,
    prefs: FakePrefs,
    cx: &'a mut VisualTestContext,
}

fn open<'a>(cx: &'a mut TestAppContext, ids: &[(&'static str, bool)], saved: &str) -> Fixture<'a> {
    let log = Log::default();
    let prefs = FakePrefs::default();
    *prefs.0.borrow_mut() = saved.into();
    cx.update(|cx| {
        gpui_component::init(cx);
        super::bind_keys(cx);
    });
    let mut built = None;
    let (_, cx) = cx.add_window_view(|window, cx| {
        let screens: Vec<FakeScreen> = ids
            .iter()
            .map(|&(id, hang)| FakeScreen {
                id,
                log: log.clone(),
                view: cx.new(|cx| FakeView {
                    id,
                    log: log.clone(),
                    root: cx.focus_handle(),
                    inner: cx.focus_handle(),
                }),
                hang,
            })
            .collect();
        let dynamic = screens.iter().map(|s| Rc::new(s.clone()) as Rc<dyn Screen>).collect();
        let prefs = Rc::new(prefs.clone());
        let shell = cx.new(|cx| Shell::new(dynamic, prefs, window, cx));
        built = Some((shell.clone(), screens));
        gpui_component::Root::new(shell, window, cx)
    });
    cx.run_until_parked();
    let (shell, screens) = built.unwrap();
    Fixture { shell, screens, log, prefs, cx }
}

impl Fixture<'_> {
    fn activate(&mut self, id: &str) {
        let shell = self.shell.clone();
        self.cx.update(|window, cx| shell.update(cx, |s, cx| s.activate(id, window, cx)));
        self.cx.run_until_parked();
    }

    fn active(&mut self) -> &'static str {
        let shell = self.shell.clone();
        self.cx.update(|_, cx| shell.read(cx).active_id())
    }

    fn entries(&self) -> Vec<String> {
        self.log.borrow().clone()
    }

    fn finish_quit(&mut self) {
        let shell = self.shell.clone();
        let started = Instant::now();
        while !self.cx.update(|_, cx| shell.read(cx).quit_finished()) {
            assert!(started.elapsed() < Duration::from_secs(5), "quit never finished");
            std::thread::sleep(Duration::from_millis(5));
            self.cx.run_until_parked();
        }
    }
}

fn work(text: &str, warning: Option<&str>) -> UnfinishedWork {
    UnfinishedWork {
        text: text.into(),
        warning: warning.map(Into::into),
    }
}

#[test]
fn quit_question_texts() {
    assert_eq!(quit_question(&[]), None);
    assert_eq!(
        quit_question(&[work("1 Claude session is still working", None)]).unwrap(),
        "1 Claude session is still working. Quit anyway?"
    );
    let lost = "Uncommitted changes will be lost.";
    assert_eq!(
        quit_question(&[work("A", None), work("B", Some(lost)), work("C", Some(lost))]).unwrap(),
        "A, B and C. Uncommitted changes will be lost. Quit anyway?"
    );
}

#[gpui::test]
fn switching_keeps_screens_alive_and_restores_focus(cx: &mut TestAppContext) {
    let mut f = open(cx, &[("a", false), ("b", false)], "a");
    let a = f.screens[0].view.clone();
    let b = f.screens[1].view.clone();
    f.cx.update(|window, cx| {
        let inner = a.read(cx).inner.clone();
        window.focus(&inner, cx);
    });
    f.cx.run_until_parked();
    f.activate("b");
    assert!(f.cx.update(|window, cx| b.read(cx).root.is_focused(window)));
    f.activate("a");
    assert!(f.cx.update(|window, cx| a.read(cx).inner.is_focused(window)));
    assert_eq!(f.prefs.0.borrow().as_str(), "a");
}

#[gpui::test]
fn unknown_saved_tab_opens_the_first(cx: &mut TestAppContext) {
    let mut f = open(cx, &[("a", false), ("b", false)], "gone");
    assert_eq!(f.active(), "a");
    assert_eq!(f.prefs.0.borrow().as_str(), "gone", "saved only when the user switches");
    f.activate("nowhere");
    assert_eq!(f.active(), "a");
}

#[gpui::test]
fn number_keys_switch_tabs(cx: &mut TestAppContext) {
    let mut f = open(cx, &[("a", false), ("b", false)], "a");
    let key = if cfg!(target_os = "macos") { "cmd-2" } else { "ctrl-2" };
    f.cx.simulate_keystrokes(key);
    assert_eq!(f.active(), "b");
}

#[gpui::test]
fn one_screen_has_no_tab_bar(cx: &mut TestAppContext) {
    let f = open(cx, &[("a", false)], "a");
    assert!(f.cx.debug_bounds("window-tabs").is_none());
}

#[gpui::test]
fn two_screens_have_a_tab_bar(cx: &mut TestAppContext) {
    let f = open(cx, &[("a", false), ("b", false)], "a");
    assert!(f.cx.debug_bounds("window-tabs").is_some());
}

#[gpui::test]
fn hidden_screen_gets_no_actions(cx: &mut TestAppContext) {
    let mut f = open(cx, &[("a", false), ("b", false)], "a");
    f.activate("b");
    f.cx.dispatch_action(Ping);
    assert_eq!(f.entries(), ["ping b"]);
}

#[gpui::test]
fn quit_shuts_down_flushes_and_only_then_finishes(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let mut f = open(cx, &[("a", false), ("b", false)], "a");
    let shell = f.shell.clone();
    f.cx.update(|_, cx| {
        shell.update(cx, |s, cx| s.begin_quit(cx));
        assert!(shell.read(cx).is_quitting());
        assert!(!shell.read(cx).quit_finished());
    });
    f.finish_quit();
    assert_eq!(f.entries(), ["shutdown a", "shutdown b", "flush a", "flush b"]);
}

#[gpui::test]
fn a_hanging_screen_is_killed_and_others_still_flush(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let mut f = open(cx, &[("a", true), ("b", false)], "a");
    let shell = f.shell.clone();
    f.cx.update(|_, cx| {
        shell.update(cx, |s, cx| {
            s.set_deadlines(Duration::from_millis(30), Duration::from_millis(60));
            s.begin_quit(cx);
        })
    });
    f.finish_quit();
    assert_eq!(
        f.entries(),
        ["shutdown a", "shutdown b", "kill a", "kill b", "flush a", "flush b"]
    );
}

#[gpui::test]
fn emergency_stop_flushes_every_screen(cx: &mut TestAppContext) {
    let f = open(cx, &[("a", false), ("b", false)], "a");
    let shell = f.shell.clone();
    f.cx.update(|_, cx| shell.update(cx, |s, cx| s.emergency_stop(cx)));
    assert_eq!(f.entries(), ["kill a", "kill b", "flush a", "flush b"]);
}
