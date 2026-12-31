//! The tab as a whole, driven by its keys and the mouse.

use std::cell::Cell;
use std::fs;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use gpui::{
    AppContext as _, ClipboardItem, Entity, KeyBinding, Modifiers, MouseButton, TestAppContext,
    VisualTestContext, actions, point, px, size,
};
use gpui_component::{Root, WindowExt as _};
use trlui_core::TrluiPaths;

use super::documents::{Close, Documents};
use super::state::CodeState;
use super::test_support::{FakeSource, worktree};
use super::view::CodeView;
use super::{editor, quick_open, search_view, tree_view};

actions!(editor_tests, [Elsewhere]);

pub(super) struct Fixture<'a> {
    pub cx: &'a mut VisualTestContext,
    pub view: Entity<CodeView>,
    pub docs: Entity<Documents>,
    pub source: FakeSource,
    pub root: PathBuf,
    /// How often a key reached the app-wide action.
    elsewhere: Rc<Cell<usize>>,
    _dir: tempfile::TempDir,
}

const MOD: &str = if cfg!(target_os = "macos") {
    "cmd"
} else {
    "ctrl"
};

pub(super) fn open<'a>(cx: &'a mut TestAppContext, files: &[(&str, &str)]) -> Fixture<'a> {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    let base = base.to_string_lossy();
    let root = PathBuf::from(base.strip_prefix(r"\\?\").unwrap_or(&base)).join("one");
    fs::create_dir_all(&root).unwrap();
    for (name, text) in files {
        let path = root.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    let elsewhere = Rc::new(Cell::new(0));
    let count = elsewhere.clone();
    cx.update(|cx| {
        gpui_component::init(cx);
        // As the app binds its own keys, before this tab's.
        let mac = cfg!(target_os = "macos");
        let close = if mac { "cmd-w" } else { "ctrl-w" };
        let reopen = if mac { "cmd-shift-t" } else { "ctrl-shift-t" };
        cx.bind_keys([
            KeyBinding::new(close, Elsewhere, None),
            KeyBinding::new(reopen, Elsewhere, None),
        ]);
        cx.on_action(move |_: &Elsewhere, _| count.set(count.get() + 1));
        tree_view::bind_keys(cx);
        editor::install(cx);
        quick_open::bind_keys(cx);
        editor::bind_find_keys(cx);
        search_view::bind_keys(cx);
        cx.set_reduce_motion(true);
    });
    // The watcher wakes the test from a thread of its own.
    cx.executor().allow_parking();
    let source = FakeSource::new(vec![worktree("p", "one", root.to_str().unwrap())], None, cx);
    let paths = TrluiPaths::from_base(dir.path().join(".trlui"));
    let mut built = None;
    let handed = Rc::new(source.clone());
    let (_, cx) = cx.add_window_view(|window, cx| {
        let state = cx.new(|cx| CodeState::new(paths, handed, cx));
        let view = cx.new(|cx| CodeView::new(state, window, cx));
        built = Some(view.clone());
        Root::new(view, window, cx)
    });
    let view = built.unwrap();
    cx.update(|window, cx| {
        // As the window frame does when what had the focus goes away.
        view.update(cx, |_, cx| {
            cx.on_focus_lost(window, |this, window, cx| {
                window.focus(&this.focus_handle(cx), cx);
            })
            .detach();
        });
        window.activate_window();
        let focus = view.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
    });
    let docs = cx.update(|_, cx| view.read(cx).documents().clone());
    let mut f = Fixture {
        cx,
        view,
        docs,
        source,
        root,
        elsewhere,
        _dir: dir,
    };
    f.draw();
    f
}

impl Fixture<'_> {
    pub fn draw(&mut self) {
        for _ in 0..3 {
            self.cx.run_until_parked();
            self.cx.update(|window, cx| window.draw(cx).clear(cx));
        }
        self.cx.run_until_parked();
    }

    pub fn press(&mut self, keys: &str) {
        self.cx.simulate_keystrokes(keys);
        self.draw();
    }

    /// `Enter` down and up: a focused button clicks on the way up.
    pub fn enter(&mut self) {
        self.press("enter");
        self.cx.simulate_event(gpui::KeyUpEvent {
            keystroke: gpui::Keystroke::parse("enter").unwrap(),
        });
        self.draw();
    }

    pub fn command(&mut self, key: &str) {
        self.press(&format!("{MOD}-{key}"));
    }

    pub fn type_text(&mut self, text: &str) {
        for c in text.chars() {
            self.cx.simulate_input(&c.to_string());
            self.draw();
        }
    }

    pub fn open(&mut self, name: &str) {
        let (docs, path) = (self.docs.clone(), self.root.join(name));
        self.cx.update(|window, cx| {
            docs.update(cx, |d, cx| d.open(path, None, window, cx));
        });
        self.draw();
    }

    pub fn state(&mut self) -> Entity<gpui_component::input::EditorState> {
        let docs = self.docs.clone();
        self.cx.update(|_, cx| {
            let doc = docs.read(cx).active().expect("nothing open");
            doc.read(cx).editor().expect("not loaded").clone()
        })
    }

    pub fn text(&mut self) -> String {
        let state = self.state();
        self.cx.update(|_, cx| state.read(cx).value().to_string())
    }

    pub fn select(&mut self, range: std::ops::Range<usize>) {
        let state = self.state();
        self.cx
            .update(|_, cx| state.update(cx, |s, cx| s.set_selected_range(range, cx)));
        self.draw();
    }

    pub fn search_open(&mut self) -> bool {
        let state = self.state();
        self.cx.update(|_, cx| state.read(cx).search_session().open)
    }

    pub fn current_match(&mut self) -> usize {
        let state = self.state();
        self.cx.update(|_, cx| {
            state
                .read(cx)
                .search_session()
                .matcher
                .current_match_index()
        })
    }

    pub fn selections(&mut self) -> Vec<std::ops::Range<usize>> {
        let state = self.state();
        self.cx.update(|_, cx| {
            state
                .read(cx)
                .selections()
                .into_iter()
                .map(|(range, _)| range)
                .collect()
        })
    }

    pub fn clipboard(&mut self) -> String {
        self.cx
            .read_from_clipboard()
            .and_then(|c| c.text())
            .unwrap_or_default()
    }

    pub fn active(&mut self) -> Option<String> {
        let docs = self.docs.clone();
        self.cx.update(|_, cx| {
            docs.read(cx)
                .active_path()
                .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
        })
    }

    pub fn tabs(&mut self) -> usize {
        self.docs.read_with(self.cx, |d, _| d.order().len())
    }

    pub fn on_disk(&self, name: &str) -> String {
        fs::read_to_string(self.root.join(name)).unwrap()
    }

    pub fn click(&mut self, selector: &'static str) {
        let bounds = self
            .cx
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("no {selector}"));
        self.cx
            .simulate_click(bounds.center(), Modifiers::default());
        self.draw();
    }

    pub fn shows(&mut self, selector: &'static str) -> bool {
        self.cx.debug_bounds(selector).is_some()
    }

    pub fn dialog_open(&mut self) -> bool {
        self.cx.update(|window, cx| window.has_active_dialog(cx))
    }

    pub fn list(&mut self) -> Vec<String> {
        let state = self.state();
        self.cx.update(|_, cx| {
            let menu = state.read(cx).completion_menu_state();
            if !menu.open {
                return Vec::new();
            }
            menu.items.iter().map(|i| i.label.clone()).collect()
        })
    }

    /// The words of the file are collected a moment after the last edit.
    pub fn wait_for_words(&mut self) {
        self.cx.executor().advance_clock(Duration::from_millis(400));
        self.draw();
    }
}

#[gpui::test]
fn comment_and_move_keys(cx: &mut TestAppContext) {
    let mut f = open(cx, &[("a.rs", "one\ntwo\n")]);
    f.open("a.rs");
    f.command("/");
    assert_eq!(f.text(), "// one\ntwo\n");
    f.command("/");
    assert_eq!(f.text(), "one\ntwo\n");
    f.press("alt-down");
    assert_eq!(f.text(), "two\none\n");
    f.press("alt-up");
    assert_eq!(f.text(), "one\ntwo\n");
    f.command("shift-d");
    assert_eq!(f.text(), "one\none\ntwo\n");
    f.command("shift-k");
    assert_eq!(f.text(), "one\ntwo\n");
}

#[gpui::test]
fn each_command_is_one_undo_step(cx: &mut TestAppContext) {
    let mut f = open(cx, &[("a.rs", "one\ntwo\nthree\n")]);
    f.open("a.rs");
    f.select(0..11);
    for keys in ["/", "shift-d", "shift-k"] {
        let before = f.text();
        f.command(keys);
        assert_ne!(f.text(), before, "{keys}");
        f.command("z");
        assert_eq!(f.text(), before, "{keys}");
        f.select(0..11);
    }
    let before = f.text();
    f.press("alt-down");
    f.command("z");
    assert_eq!(f.text(), before);
}

#[gpui::test]
fn mod_d_twice_then_typing(cx: &mut TestAppContext) {
    let mut f = open(cx, &[("a.rs", "foo bar foo\n")]);
    f.open("a.rs");
    f.command("d");
    assert_eq!(f.selections(), std::slice::from_ref(&(0..3)));
    f.command("d");
    assert_eq!(f.selections().len(), 2);
    f.type_text("x");
    assert_eq!(f.text(), "x bar x\n");
}

#[gpui::test]
fn save_keys(cx: &mut TestAppContext) {
    let mut f = open(cx, &[("a.rs", "a\n"), ("b.rs", "b\n"), ("c.rs", "c\n")]);
    f.open("a.rs");
    f.type_text("1");
    f.command("s");
    assert_eq!(f.on_disk("a.rs"), "1a\n");
    f.type_text("2");
    f.open("b.rs");
    f.type_text("3");
    f.open("c.rs");
    let untouched = fs::metadata(f.root.join("c.rs"))
        .unwrap()
        .modified()
        .unwrap();
    f.command("shift-s");
    assert_eq!(f.on_disk("a.rs"), "12a\n");
    assert_eq!(f.on_disk("b.rs"), "3b\n");
    assert_eq!(
        fs::metadata(f.root.join("c.rs"))
            .unwrap()
            .modified()
            .unwrap(),
        untouched
    );
}

#[gpui::test]
fn mod_w_closes_the_file_and_else_is_left_alone(cx: &mut TestAppContext) {
    let mut f = open(cx, &[("a.rs", "a\n")]);
    f.open("a.rs");
    f.command("w");
    assert_eq!(f.tabs(), 0);
    assert_eq!(f.elsewhere.get(), 0);
    f.command("w");
    assert_eq!(f.elsewhere.get(), 1);
}

#[gpui::test]
fn reopening_wins_over_the_apps_key_only_in_this_tab(cx: &mut TestAppContext) {
    let mut f = open(cx, &[("a.rs", "a\n")]);
    f.open("a.rs");
    f.command("w");
    f.command("shift-t");
    assert_eq!(f.tabs(), 1);
    assert_eq!(f.elsewhere.get(), 0);
    // In AI Sessions, whose focus is elsewhere, the app's key works as before.
    let keys: &'static str = if cfg!(target_os = "macos") {
        "cmd-shift-t"
    } else {
        "ctrl-shift-t"
    };
    let first = |f: &mut Fixture, contexts: &[&str]| {
        let stack: Vec<gpui::KeyContext> = contexts
            .iter()
            .map(|c| gpui::KeyContext::parse(c).unwrap())
            .collect();
        let typed = [gpui::Keystroke::parse(keys).unwrap()];
        f.cx.update(|_, cx| {
            let keymap = cx.key_bindings();
            let (found, _) = keymap.borrow().bindings_for_input(&typed, &stack);
            found[0].action().name()
        })
    };
    let app = gpui::Action::name(&Elsewhere);
    assert_eq!(first(&mut f, &["Root"]), app);
    assert_eq!(first(&mut f, &["Root", "Terminal"]), app);
    for focused in [
        &["Root", "Code"][..],
        &["Root", "Code", "CodeEditor", "Input"],
        &["Root", "Code", "CodeTree"],
    ] {
        assert_ne!(first(&mut f, focused), app, "{focused:?}");
    }
}

#[gpui::test]
fn tab_keys_go_round(cx: &mut TestAppContext) {
    let mut f = open(cx, &[("a.rs", "a"), ("b.rs", "b"), ("c.rs", "c")]);
    for name in ["a.rs", "b.rs", "c.rs"] {
        f.open(name);
    }
    f.press("ctrl-tab");
    assert_eq!(f.active().as_deref(), Some("a.rs"));
    f.press("ctrl-shift-tab");
    assert_eq!(f.active().as_deref(), Some("c.rs"));
    f.press("ctrl-shift-tab");
    assert_eq!(f.active().as_deref(), Some("b.rs"));
}

#[gpui::test]
fn copy_and_cut_take_the_line_without_a_selection(cx: &mut TestAppContext) {
    let mut f = open(cx, &[("a.rs", "one\ntwo\n")]);
    f.open("a.rs");
    f.select(5..5);
    f.command("c");
    assert_eq!(f.clipboard(), "two\n");
    assert_eq!(f.text(), "one\ntwo\n");
    f.command("x");
    assert_eq!(f.clipboard(), "two\n");
    assert_eq!(f.text(), "one\n");
    f.command("z");
    assert_eq!(f.text(), "one\ntwo\n");
    // With a selection the component's own copy and cut.
    f.select(0..2);
    f.command("c");
    assert_eq!(f.clipboard(), "on");
    f.command("x");
    assert_eq!(f.text(), "e\ntwo\n");
}

#[gpui::test]
fn indentation_follows_the_file_and_the_language(cx: &mut TestAppContext) {
    let mut f = open(
        cx,
        &[
            ("a.py", "def f():"),
            ("a.go", "func f() {"),
            ("a.rs", ""),
            ("a.txt", ""),
        ],
    );
    f.open("a.py");
    f.select(8..8);
    f.press("enter");
    f.type_text("x");
    assert_eq!(f.text(), "def f():\n    x");
    f.open("a.go");
    f.select(10..10);
    f.press("enter");
    f.type_text("x");
    assert_eq!(f.text(), "func f() {\n\tx");
    // A quote starts a lifetime in Rust, so it isn't closed there.
    f.open("a.rs");
    f.type_text("'a(");
    assert_eq!(f.text(), "'a()");
}

#[gpui::test]
fn sql_gets_colours_of_its_own(cx: &mut TestAppContext) {
    let mut f = open(cx, &[("a.sql", "select 1;\n")]);
    f.open("a.sql");
    f.command("/");
    assert_eq!(f.text(), "-- select 1;\n");
}

#[gpui::test]
fn enter_accepts_a_suggestion_and_else_adds_a_line(cx: &mut TestAppContext) {
    let mut f = open(cx, &[("a.rs", "zebra_crossing\n")]);
    f.open("a.rs");
    f.select(15..15);
    f.type_text("z");
    // One character opens nothing.
    assert!(f.list().is_empty());
    f.type_text("e");
    assert_eq!(f.list(), ["zebra_crossing"]);
    f.press("enter");
    assert_eq!(f.text(), "zebra_crossing\nzebra_crossing");
    assert!(f.list().is_empty());
    f.press("enter");
    assert_eq!(f.text(), "zebra_crossing\nzebra_crossing\n");
    f.type_text("zc");
    f.press("tab");
    assert_eq!(f.text(), "zebra_crossing\nzebra_crossing\nzebra_crossing");
    // Tab indents when nothing is listed.
    f.press("enter");
    f.press("tab");
    assert!(f.text().ends_with("\n    "), "{:?}", f.text());
}

#[gpui::test]
fn ctrl_space_lists_from_nothing_and_escape_closes(cx: &mut TestAppContext) {
    let mut f = open(cx, &[("a.rs", "zebra\n"), ("b.rs", "yonder\n")]);
    f.open("a.rs");
    f.open("b.rs");
    f.select(7..7);
    f.press("ctrl-space");
    let listed = f.list();
    // Words of this file, of the other one, and keywords.
    for wanted in ["yonder", "fn"] {
        assert!(listed.iter().any(|l| l == wanted), "{wanted}: {listed:?}");
    }
    f.press("escape");
    assert!(f.list().is_empty());
    f.type_text("zeb");
    assert_eq!(f.list(), ["zebra"]);
}

#[gpui::test]
fn new_words_are_offered_after_a_pause_and_pasting_opens_nothing(cx: &mut TestAppContext) {
    let mut f = open(cx, &[("a.rs", "")]);
    f.open("a.rs");
    f.type_text("giraffe ");
    f.wait_for_words();
    f.type_text("gi");
    assert_eq!(f.list(), ["giraffe"]);
    f.press("escape");
    f.cx.write_to_clipboard(ClipboardItem::new_string(" gi".into()));
    f.command("v");
    assert!(f.list().is_empty());
}

#[gpui::test]
fn the_close_dialog_saves_on_enter_and_cancels_on_escape(cx: &mut TestAppContext) {
    let mut f = open(cx, &[("a.rs", "a\n")]);
    f.open("a.rs");
    f.type_text("x");
    f.command("w");
    assert!(f.dialog_open());
    f.press("escape");
    assert!(!f.dialog_open());
    assert_eq!(f.tabs(), 1);
    assert_eq!(f.on_disk("a.rs"), "a\n");
    f.command("w");
    f.enter();
    assert!(!f.dialog_open());
    assert_eq!(f.tabs(), 0);
    assert_eq!(f.on_disk("a.rs"), "xa\n");
}

#[gpui::test]
fn several_unsaved_files_are_asked_about_once(cx: &mut TestAppContext) {
    let mut f = open(cx, &[("a.rs", "a\n"), ("b.rs", "b\n"), ("c.rs", "c\n")]);
    f.open("a.rs");
    f.type_text("1");
    f.open("b.rs");
    f.type_text("2");
    f.open("c.rs");
    let docs = f.docs.clone();
    let close_all = |f: &mut Fixture| {
        let docs = docs.clone();
        f.cx.update(|window, cx| {
            docs.update(cx, |d, cx| d.close(Close::All, window, cx));
        });
        f.draw();
    };
    close_all(&mut f);
    f.click("close-cancel");
    assert_eq!(f.tabs(), 3);
    // One save fails: that file stays open and the others close.
    fs::write(f.root.join("b.rs"), "theirs\n").unwrap();
    close_all(&mut f);
    f.click("close-save");
    assert!(!f.dialog_open());
    assert_eq!(f.tabs(), 1);
    assert_eq!(f.active().as_deref(), Some("b.rs"));
    assert_eq!(f.on_disk("a.rs"), "1a\n");
    assert_eq!(f.on_disk("b.rs"), "theirs\n");
    // Don't save: the text goes.
    close_all(&mut f);
    f.click("close-discard");
    assert_eq!(f.tabs(), 0);
    assert_eq!(f.on_disk("b.rs"), "theirs\n");
}

#[gpui::test]
fn quitting_lists_unsaved_files(cx: &mut TestAppContext) {
    let mut f = open(cx, &[("a.rs", "a\n"), ("b.rs", "b\n")]);
    let docs = f.docs.clone();
    let work = |f: &mut Fixture| {
        let docs = docs.clone();
        f.cx.update(|_, cx| docs.read(cx).unfinished_work(cx))
    };
    f.open("a.rs");
    assert!(work(&mut f).is_empty());
    f.type_text("x");
    assert_eq!(work(&mut f)[0].text, "1 file has unsaved changes");
    f.open("b.rs");
    f.type_text("y");
    let found = work(&mut f);
    assert_eq!(found[0].text, "2 files have unsaved changes");
    assert_eq!(
        found[0].warning.as_deref(),
        Some("Unsaved changes will be lost.")
    );
}

#[gpui::test]
fn the_bars_follow_the_file(cx: &mut TestAppContext) {
    let mut f = open(cx, &[("a.rs", "a\n"), ("bin", "a\0")]);
    assert!(!f.shows("code-status"));
    f.open("a.rs");
    for selector in [
        "code-status",
        "code-breadcrumb",
        "code-file-tabs",
        "code-editor",
    ] {
        assert!(f.shows(selector), "{selector}");
    }
    assert!(!f.shows("code-change-bar"));
    f.type_text("x");
    fs::write(f.root.join("a.rs"), "theirs\n").unwrap();
    f.command("s");
    assert!(f.shows("code-bar-overwrite"));
    assert!(!f.shows("code-bar-keep"));
    f.click("code-bar-reload");
    assert_eq!(f.text(), "theirs\n");
    assert!(!f.shows("code-change-bar"));
    f.type_text("x");
    fs::remove_file(f.root.join("a.rs")).unwrap();
    f.command("s");
    f.click("code-bar-save-anyway");
    // The caret stayed where it was through the reload.
    assert_eq!(f.on_disk("a.rs"), "txheirs\n");
    f.open("bin");
    assert!(f.shows("code-unreadable"));
    assert!(!f.shows("code-status"));
}

#[gpui::test]
fn a_deleted_worktree_keeps_unsaved_text_within_reach(cx: &mut TestAppContext) {
    let mut f = open(cx, &[("a.rs", "a\n"), ("b.rs", "b\n")]);
    f.open("b.rs");
    f.open("a.rs");
    f.type_text("x");
    fs::remove_dir_all(&f.root).unwrap();
    f.source.change(f.cx, |list| list.clear());
    f.draw();
    assert!(f.shows("code-bar-copy"));
    assert!(!f.shows("code-bar-save-anyway"));
    f.click("code-bar-copy");
    assert_eq!(f.clipboard(), "xa\n");
    f.command("s");
    assert!(!f.root.exists());
    f.click("code-bar-close");
    assert!(f.dialog_open());
    assert!(!f.shows("close-save"));
    f.click("confirm-ok");
    assert!(f.shows("code-empty-none"));
}

fn many() -> Vec<(String, String)> {
    (0..50)
        .map(|n| (format!("file_number_{n:02}.rs"), format!("{n}\n")))
        .collect()
}

fn open_many(cx: &mut TestAppContext) -> Fixture<'_> {
    let files = many();
    let files: Vec<(&str, &str)> = files.iter().map(|(a, b)| (&a[..], &b[..])).collect();
    let mut f = open(cx, &files);
    f.cx.simulate_resize(size(px(900.0), px(600.0)));
    f.draw();
    for (name, _) in &files {
        f.open(name);
    }
    f
}

/// Whether the active tab lies within the row.
fn active_in_view(f: &mut Fixture) -> bool {
    let docs = f.docs.clone();
    let at = f.cx.update(|_, cx| {
        let docs = docs.read(cx);
        let active = docs.active_path().unwrap();
        docs.order().iter().position(|p| p == active).unwrap()
    });
    let selector: &'static str = format!("code-tab-{at}").leak();
    let tab = f.cx.debug_bounds(selector).expect("no tab");
    let bar = f.cx.debug_bounds("code-file-tabs").unwrap();
    tab.left() >= bar.left() - px(1.0) && tab.right() <= bar.right() + px(1.0)
}

fn scroll_of(f: &mut Fixture) -> f32 {
    let view = f.view.clone();
    f.cx.update(|_, cx| {
        let tabs = view.read(cx).file_tabs_view().read(cx);
        f32::from(tabs.scroll.offset().x)
    })
}

#[gpui::test]
fn the_active_tab_is_brought_into_view(cx: &mut TestAppContext) {
    let mut f = open_many(cx);
    assert!(active_in_view(&mut f), "the last one opened");
    f.press("ctrl-tab");
    assert_eq!(f.active().as_deref(), Some("file_number_00.rs"));
    assert!(active_in_view(&mut f), "ctrl-tab");
    f.press("ctrl-shift-tab");
    assert!(active_in_view(&mut f), "ctrl-shift-tab");
    f.open("file_number_20.rs");
    assert!(active_in_view(&mut f), "open");
    f.command("w");
    assert!(active_in_view(&mut f), "closing a neighbour");
    f.cx.simulate_resize(size(px(700.0), px(500.0)));
    f.draw();
    assert!(active_in_view(&mut f), "resize");
}

#[gpui::test]
fn scrolling_away_by_hand_sticks(cx: &mut TestAppContext) {
    let mut f = open_many(cx);
    let at_end = scroll_of(&mut f);
    assert!(at_end < 0.0);
    let bar = f.cx.debug_bounds("code-file-tabs").unwrap();
    f.cx.simulate_mouse_move(bar.center(), None, Modifiers::default());
    f.draw();
    f.cx.simulate_event(gpui::ScrollEvent {
        position: bar.center(),
        // A mouse wheel reports lines.
        delta: gpui::ScrollDelta::Lines(point(0.0, 10.0)),
        ..Default::default()
    });
    f.draw();
    let moved = scroll_of(&mut f);
    assert!(
        moved > at_end,
        "the wheel scrolls sideways: {moved} {at_end}"
    );
    // Typing redraws, and the row stays where it was put.
    f.type_text("x");
    assert_eq!(scroll_of(&mut f), moved);
}

#[gpui::test]
fn the_overflow_menu_appears_only_when_needed(cx: &mut TestAppContext) {
    let mut f = open(cx, &[("a.rs", "a")]);
    f.open("a.rs");
    assert!(!f.shows("code-tabs-more"));
    drop(f);
}

#[gpui::test]
fn the_overflow_menu_lists_every_file(cx: &mut TestAppContext) {
    let mut f = open_many(cx);
    assert!(f.shows("code-tabs-more"));
    let view = f.view.clone();
    let rows =
        f.cx.update(|_, cx| view.read(cx).file_tabs_view().read(cx).menu_rows(cx));
    assert_eq!(rows.len(), 50);
    assert!(rows[49].active);
    assert_eq!(rows[0].name, "file_number_00.rs");
}

#[gpui::test]
fn the_mouse_chooses_and_closes_tabs(cx: &mut TestAppContext) {
    let mut f = open(cx, &[("a.rs", "a"), ("b.rs", "b"), ("c.rs", "c")]);
    for name in ["a.rs", "b.rs", "c.rs"] {
        f.open(name);
    }
    f.click("code-tab-0");
    assert_eq!(f.active().as_deref(), Some("a.rs"));
    // Closing another tab doesn't choose it.
    let second = f.cx.debug_bounds("code-tab-1").unwrap().center();
    f.cx.simulate_mouse_move(second, None, Modifiers::default());
    f.draw();
    f.click("code-tab-close-1");
    assert_eq!(f.tabs(), 2);
    assert_eq!(f.active().as_deref(), Some("a.rs"));
    let second = f.cx.debug_bounds("code-tab-1").unwrap().center();
    f.cx.simulate_mouse_down(second, MouseButton::Middle, Modifiers::default());
    f.cx.simulate_mouse_up(second, MouseButton::Middle, Modifiers::default());
    f.draw();
    assert_eq!(f.tabs(), 1);
    // Neither way of closing took the focus from the editor.
    // A dirty file shows a dot.
    assert!(!f.shows("code-tab-dot-0"));
    f.type_text("x");
    assert!(f.shows("code-tab-dot-0"));
}

#[gpui::test]
fn find_and_replace_keys_and_f3(cx: &mut TestAppContext) {
    let mut f = open(cx, &[("a.rs", "ab x ab x ab\n")]);
    f.open("a.rs");
    f.command("f");
    assert!(f.search_open());
    f.type_text("ab");
    f.press("f3");
    let first = f.current_match();
    f.press("f3");
    let second = f.current_match();
    assert_ne!(first, second);
    f.press("shift-f3");
    assert_eq!(f.current_match(), first);
    f.press("escape");
    assert!(!f.search_open());
    f.command("h");
    assert!(f.search_open());
    assert_eq!(f.text(), "ab x ab x ab\n");
}

#[gpui::test]
fn unsaved_text_of_a_deleted_hidden_worktree_can_still_be_reached(cx: &mut TestAppContext) {
    let mut f = open(cx, &[("a.rs", "a\n")]);
    let other = f.root.with_file_name("two");
    fs::create_dir_all(&other).unwrap();
    let listed = worktree("p", "two", other.to_str().unwrap());
    f.source.change(f.cx, |list| list.push(listed));
    f.open("a.rs");
    f.type_text("x");
    f.click("code-worktree-selector");
    f.click(leak(format!("code-worktree-{}", other.display())));
    fs::remove_dir_all(&f.root).unwrap();
    f.source.change(f.cx, |list| {
        list.remove(0);
    });
    f.draw();
    f.click("code-worktree-selector");
    f.click(leak(format!("code-worktree-{}", f.root.display())));
    assert!(f.shows("code-bar-copy"));
    f.click("code-bar-copy");
    assert_eq!(f.clipboard(), "xa\n");
    // Once it is given up, the worktree leaves the menu.
    f.click("code-bar-close");
    f.click("confirm-ok");
    f.click("code-worktree-selector");
    assert!(!f.shows(leak(format!("code-worktree-{}", f.root.display()))));
}

fn leak(text: String) -> &'static str {
    Box::leak(text.into_boxed_str())
}

#[gpui::test]
fn save_anyway_makes_a_deleted_folder_again(cx: &mut TestAppContext) {
    let mut f = open(cx, &[]);
    fs::create_dir_all(f.root.join("src")).unwrap();
    fs::write(f.root.join("src/a.rs"), "a\n").unwrap();
    f.open("src/a.rs");
    f.type_text("x");
    fs::remove_dir_all(f.root.join("src")).unwrap();
    f.command("s");
    f.click("code-bar-save-anyway");
    assert_eq!(f.on_disk("src/a.rs"), "xa\n");
}

#[gpui::test]
fn line_keys_leave_the_document_alone_in_the_find_box(cx: &mut TestAppContext) {
    let mut f = open(cx, &[("a.txt", "one\ntwo\n")]);
    f.open("a.txt");
    f.command("f");
    assert!(f.search_open());
    f.type_text("tw");
    f.command("a");
    f.command("x");
    assert_eq!(f.clipboard(), "tw");
    assert_eq!(f.text(), "one\ntwo\n");
    f.command("shift-k");
    f.press("alt-down");
    f.command("/");
    assert_eq!(f.text(), "one\ntwo\n");
}

#[gpui::test]
fn the_text_keeps_clear_of_the_right_edge(cx: &mut TestAppContext) {
    let mut f = open(cx, &[("a.rs", "fn a() {}\n")]);
    f.open("a.rs");
    f.draw();
    let pane = f.cx.debug_bounds("code-editor").expect("no editor");
    let state = f.state();
    let text = f.cx.update(|_, cx| state.read(cx).input_bounds());
    let gap = f32::from(pane.right() - text.right());
    // The component keeps 10 px of its own.
    assert_eq!(gap.round(), 10.0 + crate::theme::EDITOR_PAD_RIGHT);
}

/// 200 lines with `needle` on lines 120 and 160.
fn needles() -> String {
    (0..200)
        .map(|n| match n {
            120 | 160 => "let needle = 1;\n".to_string(),
            _ => format!("line {n}\n"),
        })
        .collect()
}

fn line_of(f: &mut Fixture, offset: usize) -> usize {
    f.text()[..offset].matches('\n').count()
}

fn rows_in_view(f: &mut Fixture) -> std::ops::Range<usize> {
    let state = f.state();
    f.cx.update(|_, cx| state.read(cx).visible_row_range().expect("painted"))
}

/// The find box open on `needle`, with the second match shown.
fn find_needle(cx: &mut TestAppContext) -> Fixture<'_> {
    let text = needles();
    let mut f = open(cx, &[("a.rs", &text)]);
    f.open("a.rs");
    f.select(0..0);
    f.command("f");
    f.type_text("needle");
    f.press("f3");
    assert!(rows_in_view(&mut f).contains(&160), "{:?}", rows_in_view(&mut f));
    f
}

#[gpui::test]
fn escape_in_find_stays_on_the_shown_match(cx: &mut TestAppContext) {
    let mut f = find_needle(cx);
    let rows = rows_in_view(&mut f);
    f.press("escape");
    assert!(!f.search_open());
    let selected = f.selections()[0].clone();
    assert_eq!(&f.text()[selected.clone()], "needle");
    assert_eq!(line_of(&mut f, selected.start), 160);
    // Closing the box gives more rows; the first stays.
    assert_eq!(rows_in_view(&mut f).start, rows.start, "the view stays put");
    // The keys are the editor's again.
    f.press("end");
    f.type_text("!");
    assert!(f.text().contains("let needle = 1;!"));
}

#[gpui::test]
fn escape_in_the_text_closes_find_too(cx: &mut TestAppContext) {
    let mut f = find_needle(cx);
    let state = f.state();
    f.cx.update(|window, cx| state.update(cx, |s, cx| s.focus(window, cx)));
    f.draw();
    // The caret was left far above, out of sight.
    f.press("escape");
    assert!(!f.search_open());
    let selected = f.selections()[0].clone();
    assert_eq!(line_of(&mut f, selected.start), 160);
}

#[gpui::test]
fn escape_leaves_the_view_when_the_match_is_scrolled_away(cx: &mut TestAppContext) {
    let mut f = find_needle(cx);
    let state = f.state();
    f.cx.update(|_, cx| state.update(cx, |s, cx| s.set_scroll_y_f64(0.0, cx)));
    f.draw();
    let rows = rows_in_view(&mut f);
    f.press("escape");
    assert!(!f.search_open());
    assert_eq!(f.selections(), std::slice::from_ref(&(0..0)));
    assert_eq!(rows_in_view(&mut f).start, rows.start);
}

#[gpui::test]
fn the_next_and_previous_keys_walk_the_matches(cx: &mut TestAppContext) {
    let mut f = open(cx, &[("a.rs", "ab x ab x ab\n")]);
    f.open("a.rs");
    f.command("f");
    f.type_text("ab");
    let first = f.current_match();
    f.command("g");
    let second = f.current_match();
    assert_ne!(first, second);
    f.command("shift-g");
    assert_eq!(f.current_match(), first);
    // From the text too.
    let state = f.state();
    f.cx.update(|window, cx| state.update(cx, |s, cx| s.focus(window, cx)));
    f.draw();
    f.command("g");
    assert_eq!(f.current_match(), second);
    assert!(f.search_open());
}

/// Elsewhere than on macOS the key is also Go to line.
#[cfg(not(target_os = "macos"))]
#[gpui::test]
fn ctrl_g_goes_to_a_line_while_find_is_closed(cx: &mut TestAppContext) {
    let mut f = open(cx, &[("a.rs", "one\ntwo\nthree\n")]);
    f.open("a.rs");
    f.command("f");
    f.type_text("two");
    f.press("escape");
    f.press("ctrl-g");
    f.type_text("3");
    f.enter();
    assert_eq!(f.selections(), std::slice::from_ref(&(8..8)));
}

#[cfg(target_os = "macos")]
#[gpui::test]
fn cmd_g_selects_the_next_match_after_find_is_closed(cx: &mut TestAppContext) {
    let mut f = open(cx, &[("a.rs", "ab x ab x ab\n")]);
    f.open("a.rs");
    f.command("f");
    f.type_text("ab");
    f.press("escape");
    f.command("g");
    assert_eq!(f.selections(), std::slice::from_ref(&(5..7)));
    f.command("shift-g");
    assert_eq!(f.selections(), std::slice::from_ref(&(0..2)));
}
