use std::cell::RefCell;
use std::fs;
use std::time::{Duration, Instant};

use gpui::{Modifiers, MouseButton, TestAppContext, VisualTestContext};
use trlui_core::TrluiPaths;

use super::*;
use crate::code::test_support::{FakeSource, worktree};

/// Two worktrees on disk and the tree on the first.
struct Fixture {
    source: FakeSource,
    state: Entity<CodeState>,
    view: Entity<TreeView>,
    events: Rc<RefCell<Vec<TreeEvent>>>,
    root: PathBuf,
    other: PathBuf,
    paths: TrluiPaths,
    unsaved: Rc<RefCell<Vec<String>>>,
    _dir: tempfile::TempDir,
}

fn open(cx: &mut TestAppContext) -> (Fixture, &mut VisualTestContext) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("one");
    let other = dir.path().join("two");
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join("src/a.rs"), "a").unwrap();
    fs::write(root.join("README.md"), "read").unwrap();
    fs::create_dir_all(&other).unwrap();
    fs::write(other.join("other.txt"), "o").unwrap();
    cx.update(|cx| {
        gpui_component::init(cx);
        bind_keys(cx);
    });
    // The watcher wakes the test from a thread of its own.
    cx.executor().allow_parking();
    let source = FakeSource::new(
        vec![
            worktree("p", "one", root.to_str().unwrap()),
            worktree("p", "two", other.to_str().unwrap()),
        ],
        None,
        cx,
    );
    let paths = TrluiPaths::from_base(dir.path().join(".trlui"));
    let events = Rc::new(RefCell::new(Vec::new()));
    let unsaved = Rc::new(RefCell::new(Vec::new()));
    let mut built = None;
    let (_, cx) = cx.add_window_view(|window, cx| {
        let handed = Rc::new(source.clone());
        let state = cx.new(|cx| CodeState::new(paths.clone(), handed, cx));
        let names = unsaved.clone();
        let asked: Unsaved = Rc::new(move |_, _| names.borrow().clone());
        let view = cx.new(|cx| TreeView::new(state.clone(), asked, window, cx));
        let seen = events.clone();
        cx.subscribe(&view, move |_, _, event: &TreeEvent, _| {
            seen.borrow_mut().push(event.clone());
        })
        .detach();
        built = Some((state, view.clone()));
        gpui_component::Root::new(view, window, cx)
    });
    cx.run_until_parked();
    let (state, view) = built.unwrap();
    cx.update(|window, cx| {
        // Focus and blur are only reported in the active window.
        window.activate_window();
        let focus = view.read(cx).focus_handle();
        window.focus(&focus, cx);
    });
    cx.run_until_parked();
    let fixture = Fixture {
        source,
        state,
        view,
        events,
        root,
        other,
        paths,
        unsaved,
        _dir: dir,
    };
    (fixture, cx)
}

/// The bounds of the row for `below`, a path below the worktree with `/`.
fn row(cx: &mut VisualTestContext, below: &str) -> Option<gpui::Bounds<gpui::Pixels>> {
    let selector: &'static str = Box::leak(format!("code-row-{below}").into_boxed_str());
    cx.debug_bounds(selector)
}

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let at = cx.debug_bounds(selector).unwrap().center();
    cx.simulate_click(at, Modifiers::default());
    cx.run_until_parked();
}

fn keys(cx: &mut VisualTestContext, keys: &str) {
    cx.simulate_keystrokes(keys);
    cx.run_until_parked();
}

/// A dialog's button acts on the key's release.
fn press_and_release(cx: &mut VisualTestContext, key: &'static str) {
    let keystroke = gpui::Keystroke::parse(key).unwrap();
    cx.simulate_event(gpui::KeyDownEvent {
        keystroke: keystroke.clone(),
        is_held: false,
        prefer_character_input: false,
    });
    cx.simulate_event(gpui::KeyUpEvent { keystroke });
    cx.run_until_parked();
}

fn typed(cx: &mut VisualTestContext, text: &str) {
    cx.simulate_input(text);
    cx.run_until_parked();
}

fn selected(f: &Fixture, cx: &mut VisualTestContext) -> Option<String> {
    let path = f
        .view
        .read_with(cx, |v, _| v.selected().map(Path::to_path_buf))?;
    let below = path.strip_prefix(&f.root).unwrap_or(&path);
    Some(below.to_string_lossy().replace('\\', "/"))
}

/// The events but for those of the watcher.
fn events(f: &Fixture) -> Vec<String> {
    f.events
        .borrow()
        .iter()
        .filter(|e| !matches!(e, TreeEvent::Changed(_) | TreeEvent::Watching))
        .map(|e| {
            let name = |p: &Path| p.file_name().unwrap().to_string_lossy().into_owned();
            match e {
                TreeEvent::Open { path, keep_focus } => {
                    format!("open {} {keep_focus}", name(path))
                }
                TreeEvent::Renamed { from, to } => format!("renamed {} {}", name(from), name(to)),
                TreeEvent::Deleted(path) => format!("deleted {}", name(path)),
                TreeEvent::Changed(_) | TreeEvent::ShowSearch | TreeEvent::Watching => {
                    unreachable!()
                }
            }
        })
        .collect()
}

/// Wait for the watcher's thread.
fn until(cx: &mut VisualTestContext, what: impl Fn(&mut VisualTestContext) -> bool) {
    let started = Instant::now();
    while !what(cx) {
        assert!(started.elapsed() < Duration::from_secs(5), "never happened");
        std::thread::sleep(Duration::from_millis(10));
        cx.run_until_parked();
    }
}

#[gpui::test]
fn the_worktree_is_listed_folders_first(cx: &mut TestAppContext) {
    let (_f, cx) = open(cx);
    let src = row(cx, "src").unwrap();
    let readme = row(cx, "README.md").unwrap();
    assert!(src.top() < readme.top());
    assert_eq!(f32::from(src.size.height), 28.0);
    assert!(row(cx, "src/a.rs").is_none());
}

#[gpui::test]
fn arrows_and_enter_open_a_file(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    keys(cx, "down");
    assert_eq!(selected(&f, cx).as_deref(), Some("src"));
    keys(cx, "right");
    assert!(row(cx, "src/a.rs").is_some());
    assert_eq!(selected(&f, cx).as_deref(), Some("src"));
    keys(cx, "right");
    assert_eq!(selected(&f, cx).as_deref(), Some("src/a.rs"));
    keys(cx, "enter");
    assert_eq!(events(&f), ["open a.rs false"]);
    // To the parent, then folded.
    keys(cx, "left");
    assert_eq!(selected(&f, cx).as_deref(), Some("src"));
    keys(cx, "left");
    assert!(row(cx, "src/a.rs").is_none());
    keys(cx, "enter down up up up");
    assert!(row(cx, "src/a.rs").is_some());
    assert_eq!(selected(&f, cx).as_deref(), Some("src"));
}

#[gpui::test]
fn a_click_opens_a_file_and_folds_a_folder(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    click(cx, "code-row-src");
    assert!(row(cx, "src/a.rs").is_some());
    click(cx, "code-row-README.md");
    assert_eq!(events(&f), ["open README.md true"]);
    assert_eq!(selected(&f, cx).as_deref(), Some("README.md"));
    click(cx, "code-row-src");
    assert!(row(cx, "src/a.rs").is_none());
}

#[gpui::test]
fn a_new_file_is_created_with_enter_and_opened(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    click(cx, "code-row-src");
    click(cx, "code-new-file");
    // In the selected folder.
    assert!(cx.debug_bounds("code-name").is_some());
    typed(cx, "n.rs");
    keys(cx, "enter");
    assert!(f.root.join("src/n.rs").is_file());
    assert!(cx.debug_bounds("code-name").is_none());
    assert_eq!(selected(&f, cx).as_deref(), Some("src/n.rs"));
    assert_eq!(events(&f), ["open n.rs false"]);
    assert!(row(cx, "src/n.rs").is_some());
}

#[gpui::test]
fn folders_on_the_way_are_created(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    click(cx, "code-new-file");
    typed(cx, "x/y/z.rs");
    keys(cx, "enter");
    assert!(f.root.join("x/y/z.rs").is_file());
    assert_eq!(selected(&f, cx).as_deref(), Some("x/y/z.rs"));
    assert!(row(cx, "x/y/z.rs").is_some());
    click(cx, "code-new-folder");
    typed(cx, "d");
    keys(cx, "enter");
    // Beside the selected file.
    assert!(f.root.join("x/y/d").is_dir());
    assert_eq!(events(&f), ["open z.rs false"]);
}

#[gpui::test]
fn escape_creates_nothing(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    click(cx, "code-new-file");
    typed(cx, "n.rs");
    keys(cx, "escape");
    assert!(cx.debug_bounds("code-name").is_none());
    assert!(!f.root.join("n.rs").exists());
    assert!(events(&f).is_empty());
    // The keys are the tree's again.
    keys(cx, "down");
    assert_eq!(selected(&f, cx).as_deref(), Some("src"));
}

#[gpui::test]
fn leaving_the_name_empty_cancels(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    click(cx, "code-new-file");
    click(cx, "code-row-README.md");
    assert!(cx.debug_bounds("code-name").is_none());
    assert_eq!(fs::read_dir(&f.root).unwrap().count(), 2);
}

#[gpui::test]
fn leaving_a_usable_name_creates_it(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    click(cx, "code-new-file");
    typed(cx, "n.rs");
    click(cx, "code-row-README.md");
    assert!(f.root.join("n.rs").is_file());
    assert!(cx.debug_bounds("code-name").is_none());
}

#[gpui::test]
fn a_bad_name_is_explained_and_kept_open(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    click(cx, "code-new-file");
    assert!(cx.debug_bounds("code-name-problem").is_none());
    typed(cx, "README.md");
    assert!(cx.debug_bounds("code-name-problem").is_some());
    keys(cx, "enter");
    assert!(cx.debug_bounds("code-name").is_some());
    assert_eq!(
        fs::read_to_string(f.root.join("README.md")).unwrap(),
        "read"
    );
    assert!(events(&f).is_empty());
}

#[gpui::test]
fn f2_renames_the_name_and_keeps_the_selection(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    keys(cx, "down down f2");
    assert!(cx.debug_bounds("code-name").is_some());
    // The part before the last dot is selected, so typing replaces only that.
    typed(cx, "NOTES");
    keys(cx, "enter");
    assert!(f.root.join("NOTES.md").is_file());
    assert_eq!(selected(&f, cx).as_deref(), Some("NOTES.md"));
    assert_eq!(events(&f), ["renamed README.md NOTES.md"]);
    keys(cx, "up");
    assert_eq!(selected(&f, cx).as_deref(), Some("src"));
}

#[gpui::test]
fn a_renamed_folder_stays_unfolded(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    keys(cx, "down right f2");
    typed(cx, "lib");
    keys(cx, "enter");
    assert!(f.root.join("lib/a.rs").is_file());
    assert!(row(cx, "lib/a.rs").is_some());
}

#[gpui::test]
fn delete_asks_and_enter_does_not_delete(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    keys(cx, "down");
    let delete = if cfg!(target_os = "macos") {
        "cmd-backspace"
    } else {
        "delete"
    };
    keys(cx, delete);
    assert!(cx.update(|window, cx| window.has_active_dialog(cx)));
    assert!(cx.debug_bounds("confirm-ok").is_some());
    press_and_release(cx, "enter");
    assert!(f.root.join("src/a.rs").exists());
    assert!(!cx.update(|window, cx| window.has_active_dialog(cx)));
    assert!(events(&f).is_empty());
}

#[gpui::test]
#[cfg_attr(target_os = "linux", ignore = "needs a recycle bin")]
fn confirming_moves_it_to_the_bin(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    keys(
        cx,
        if cfg!(target_os = "macos") {
            "down cmd-backspace"
        } else {
            "down delete"
        },
    );
    click(cx, "confirm-ok");
    assert!(!f.root.join("src").exists());
    assert!(row(cx, "src").is_none());
    assert_eq!(events(&f), ["deleted src"]);
    assert_eq!(selected(&f, cx).as_deref(), Some("README.md"));
}

#[gpui::test]
fn the_dialog_tells_what_goes(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    assert_eq!(
        delete_text("src", Some(42), false, &[]).1,
        "It holds 42 files."
    );
    assert_eq!(
        delete_text("src", Some(1), false, &[]).1,
        "It holds 1 file."
    );
    assert_eq!(
        delete_text("src", Some(1001), false, &[]).1,
        "It holds more than 1,000 files."
    );
    let (title, body) = delete_text("a.rs", None, false, &["a.rs".into()]);
    assert!(title.contains("“a.rs”"), "{title}");
    assert!(body.contains("Not saved yet: a.rs"), "{body}");
    assert!(delete_text("l", None, true, &[]).1.contains("link"));
    f.unsaved.borrow_mut().push("a.rs".into());
    let asked = f.view.read_with(cx, |v, cx| v.unsaved_in(&f.root, cx));
    assert_eq!(asked, ["a.rs"]);
}

#[gpui::test]
fn the_menu_key_opens_the_menu(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    keys(cx, "down shift-f10");
    // The first item is New file, here in the selected folder.
    keys(cx, "down enter");
    assert!(cx.debug_bounds("code-name").is_some());
    typed(cx, "m.rs");
    keys(cx, "enter");
    assert!(f.root.join("src/m.rs").is_file());
}

#[gpui::test]
fn a_right_click_selects_and_opens_the_menu(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    let at = row(cx, "README.md").unwrap().center();
    cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::default());
    cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::default());
    cx.run_until_parked();
    assert_eq!(selected(&f, cx).as_deref(), Some("README.md"));
    assert!(f.view.read_with(cx, |v, _| v.has_menu()));
    keys(cx, "escape");
    assert!(!f.view.read_with(cx, |v, _| v.has_menu()));
    keys(cx, "up");
    assert_eq!(selected(&f, cx).as_deref(), Some("src"));
}

#[gpui::test]
fn typing_jumps_to_a_name(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    keys(cx, "r e");
    assert_eq!(selected(&f, cx).as_deref(), Some("README.md"));
    cx.executor().advance_clock(Duration::from_secs(2));
    keys(cx, "s");
    assert_eq!(selected(&f, cx).as_deref(), Some("src"));
}

#[gpui::test]
fn a_followed_file_is_revealed_once_its_worktree_is_shown(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    fs::create_dir_all(f.other.join("in/deeper")).unwrap();
    fs::write(f.other.join("in/deeper/x.rs"), "x").unwrap();
    let path = f.other.join("in/deeper/x.rs");
    f.view.update(cx, |v, cx| v.follow(Some(&path), cx));
    cx.run_until_parked();
    assert_eq!(selected(&f, cx), None);
    let other = f.other.clone();
    f.state.update(cx, |state, cx| state.select(&other, cx));
    until(cx, |cx| row(cx, "in/deeper/x.rs").is_some());
    f.view.read_with(cx, |v, _| assert_eq!(v.selected(), Some(path.as_path())));
    // The same file again leaves the selection where the keys put it.
    keys(cx, "up");
    f.view.update(cx, |v, cx| v.follow(Some(&path), cx));
    cx.run_until_parked();
    f.view.read_with(cx, |v, _| assert_ne!(v.selected(), Some(path.as_path())));
}

#[gpui::test]
fn reveal_unfolds_down_to_the_file(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    let path = f.root.join("src").join("a.rs");
    f.view.update(cx, |v, cx| v.reveal(&path, cx));
    cx.run_until_parked();
    assert!(row(cx, "src/a.rs").is_some());
    assert_eq!(selected(&f, cx).as_deref(), Some("src/a.rs"));
}

#[gpui::test]
fn unfolded_folders_are_remembered(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    click(cx, "code-row-src");
    let remembered = f
        .state
        .read_with(cx, |s, _| s.memory().map(|m| m.expanded.clone()));
    assert_eq!(remembered, Some(vec![PathBuf::from("src")]));
    f.state.update(cx, |s, _| s.flush_sync());
    // A tree made later opens them again.
    let source = Rc::new(f.source.clone());
    let paths = f.paths.clone();
    let again = cx.update(|window, cx| {
        let state = cx.new(|cx| CodeState::new(paths, source, cx));
        cx.new(|cx| TreeView::new(state, Rc::new(|_, _| Vec::new()), window, cx))
    });
    cx.run_until_parked();
    let rows = again.read_with(cx, |v, _| v.row_count());
    assert_eq!(rows, 3);
    click(cx, "code-collapse");
    let remembered = f
        .state
        .read_with(cx, |s, _| s.memory().map(|m| m.expanded.clone()));
    assert_eq!(remembered, Some(vec![]));
}

#[gpui::test]
fn another_worktree_has_its_own_tree(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    let old = f.view.read_with(cx, |v, _| v.generation());
    f.state.update(cx, |s, cx| s.select(&f.other, cx));
    cx.run_until_parked();
    assert!(row(cx, "other.txt").is_some());
    assert!(row(cx, "src").is_none());
    // A listing still on its way for the old one is ignored.
    let other = f.other.clone();
    f.view.update(cx, |v, cx| {
        v.listed(old, other, Ok(Vec::new()), cx);
    });
    cx.run_until_parked();
    assert!(row(cx, "other.txt").is_some());
}

#[gpui::test]
fn without_a_worktree_nothing_is_watched(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    until(cx, |cx| f.view.read_with(cx, |v, _| v.is_watching()));
    f.source.change(cx, |list| {
        list[0].missing = true;
        list[1].missing = true;
    });
    assert!(!f.view.read_with(cx, |v, _| v.is_watching()));
    assert_eq!(f.view.read_with(cx, |v, _| v.row_count()), 0);
}

#[gpui::test]
fn the_tree_follows_changes_made_elsewhere(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    click(cx, "code-row-src");
    until(cx, |cx| f.view.read_with(cx, |v, _| v.is_watching()));
    fs::write(f.root.join("src/from-outside.rs"), "x").unwrap();
    until(cx, |cx| row(cx, "src/from-outside.rs").is_some());
    fs::remove_file(f.root.join("src/from-outside.rs")).unwrap();
    until(cx, |cx| row(cx, "src/from-outside.rs").is_none());
    // Passed on for whoever has the files open.
    let src = f.root.join("src");
    assert!(
        f.events
            .borrow()
            .iter()
            .any(|e| matches!(e, TreeEvent::Changed(c) if c.dirs.contains(&src)))
    );
}

#[gpui::test]
fn a_root_that_is_gone_stops_being_watched(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    until(cx, |cx| f.view.read_with(cx, |v, _| v.is_watching()));
    fs::remove_dir_all(&f.root).unwrap();
    until(cx, |cx| !f.view.read_with(cx, |v, _| v.is_watching()));
    assert_eq!(f.view.read_with(cx, |v, _| v.row_count()), 0);
}

#[gpui::test]
fn folding_away_the_named_row_gives_the_keys_back(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    keys(cx, "down right");
    keys(cx, "right");
    assert_eq!(selected(&f, cx).as_deref(), Some("src/a.rs"));
    keys(cx, "f2");
    assert!(cx.debug_bounds("code-name").is_some());
    click(cx, "code-collapse");
    assert!(cx.debug_bounds("code-name").is_none());
    keys(cx, "down");
    assert_eq!(selected(&f, cx).as_deref(), Some("README.md"));
}

#[gpui::test]
fn a_named_row_deleted_elsewhere_gives_the_keys_back(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    keys(cx, "down down f2");
    until(cx, |cx| f.view.read_with(cx, |v, _| v.is_watching()));
    fs::remove_file(f.root.join("README.md")).unwrap();
    // Its row holds the input, so count the rows.
    until(cx, |cx| f.view.read_with(cx, |v, _| v.row_count() == 1));
    assert!(cx.debug_bounds("code-name").is_none());
    keys(cx, "down");
    assert_eq!(selected(&f, cx).as_deref(), Some("src"));
}

#[gpui::test]
fn a_right_click_in_the_name_stays_there(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    click(cx, "code-new-file");
    typed(cx, "n.rs");
    let at = cx.debug_bounds("code-name").unwrap().center();
    cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::default());
    cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::default());
    cx.run_until_parked();
    assert!(!f.view.read_with(cx, |v, _| v.has_menu()));
    assert!(cx.debug_bounds("code-name").is_some());
    assert!(!f.root.join("n.rs").exists());
}

/// Right-click a row, then take the `item`th entry of its menu.
fn from_menu(cx: &mut VisualTestContext, below: &str, item: usize) {
    let at = row(cx, below).unwrap().center();
    cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::default());
    cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::default());
    cx.run_until_parked();
    for _ in 0..item {
        keys(cx, "down");
    }
    keys(cx, "enter");
}

#[gpui::test]
fn the_menu_renames_and_deletes(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    // New file, New folder, Rename, Delete.
    from_menu(cx, "src", 3);
    typed(cx, "lib");
    keys(cx, "enter");
    assert!(f.root.join("lib/a.rs").is_file());
    from_menu(cx, "README.md", 4);
    assert!(cx.update(|window, cx| window.has_active_dialog(cx)));
    assert!(f.root.join("README.md").exists());
}

#[gpui::test]
fn switching_windows_keeps_the_name_being_typed(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    click(cx, "code-new-file");
    typed(cx, "n");
    cx.deactivate_window();
    cx.run_until_parked();
    assert!(!f.root.join("n").exists());
    assert!(cx.debug_bounds("code-name").is_some());
}

#[gpui::test]
fn scrolling_the_name_out_of_view_creates_nothing(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    for n in 0..200 {
        fs::write(f.root.join(format!("f{n:03}")), "").unwrap();
    }
    until(cx, |cx| row(cx, "f000").is_some());
    click(cx, "code-new-file");
    typed(cx, "n");
    let at = cx.debug_bounds("code-row-f010").unwrap().center();
    cx.simulate_event(gpui::ScrollEvent {
        position: at,
        delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.), gpui::px(-4000.))),
        ..Default::default()
    });
    cx.run_until_parked();
    assert!(row(cx, "f010").is_none(), "didn't scroll");
    assert!(!f.root.join("n").exists());
}

#[gpui::test]
fn enter_presses_a_button_of_the_header(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    keys(cx, "down");
    for _ in 0..12 {
        keys(cx, "tab");
        if cx.update(|window, cx| f.view.read(cx).focus_handle().is_focused(window)) {
            continue;
        }
        press_and_release(cx, "enter");
        if cx.debug_bounds("code-name").is_some() {
            return;
        }
    }
    panic!("no button made a name input appear");
}

#[gpui::test]
fn tab_reaches_the_tree(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    cx.update(|window, cx| window.blur(cx));
    let mut reached = false;
    for _ in 0..12 {
        cx.update(|window, cx| window.focus_next(cx));
        cx.run_until_parked();
        reached |= cx.update(|window, cx| f.view.read(cx).focus_handle().is_focused(window));
    }
    assert!(reached);
}

#[gpui::test]
fn it_says_when_the_watch_has_begun(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    // Open files may have changed before then.
    until(cx, |_| {
        let events = f.events.borrow();
        events.iter().any(|e| matches!(e, TreeEvent::Watching))
    });
}
