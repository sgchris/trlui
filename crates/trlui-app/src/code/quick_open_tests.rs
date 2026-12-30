//! Quick open, driven by the keys.

use std::fs;
use std::time::Duration;

use gpui::{Modifiers, TestAppContext, point, px};
use trlui_code::watch::Changes;

use super::editor_tests::{Fixture, open};
use super::test_support::worktree;

const FILES: [(&str, &str); 4] = [
    ("a.rs", "one\ntwo\nthree\nfour\n"),
    ("b.rs", "b\n"),
    ("src/lib.rs", "lib\n"),
    ("src/sessions_screen.rs", "s\n"),
];

fn line(f: &mut Fixture) -> u32 {
    let state = f.state();
    f.cx.update(|_, cx| state.read(cx).cursor_position().line)
}

#[gpui::test]
fn open_type_and_enter(cx: &mut TestAppContext) {
    let mut f = open(cx, &FILES);
    f.command("p");
    assert!(f.shows("code-quick"));
    f.type_text("sesscr");
    f.enter();
    assert!(!f.shows("code-quick"));
    assert_eq!(f.active().as_deref(), Some("sessions_screen.rs"));
    // The editor has the focus.
    f.type_text("x");
    assert_eq!(f.text(), "xs\n");
}

#[gpui::test]
fn enter_at_once_goes_back_to_the_previous_file(cx: &mut TestAppContext) {
    let mut f = open(cx, &FILES);
    f.open("a.rs");
    f.open("b.rs");
    f.command("p");
    f.enter();
    assert_eq!(f.active().as_deref(), Some("a.rs"));
    f.command("p");
    f.enter();
    assert_eq!(f.active().as_deref(), Some("b.rs"));
}

#[gpui::test]
fn enter_waits_for_the_current_text(cx: &mut TestAppContext) {
    let mut f = open(cx, &FILES);
    f.command("p");
    f.type_text("lib");
    let quick = f.cx.update(|_, cx| f.view.read(cx).quick_open().clone());
    let input = f.cx.update(|_, cx| quick.read(cx).input().clone());
    f.cx.update(|window, cx| {
        input.update(cx, |input, cx| {
            input.set_selected_range(0..3, cx);
            input.replace("b.rs", window, cx);
        });
    });
    // The ranking of the new text hasn't run yet.
    f.cx.update(|window, cx| quick.update(cx, |q, cx| q.confirm(window, cx)));
    f.draw();
    assert_eq!(f.active().as_deref(), Some("b.rs"));
}

#[gpui::test]
fn escape_gives_the_focus_back(cx: &mut TestAppContext) {
    let mut f = open(cx, &FILES);
    f.open("b.rs");
    f.command("p");
    f.press("escape");
    assert!(!f.shows("code-quick"));
    f.type_text("x");
    assert_eq!(f.text(), "xb\n");
    // The same key again closes it too, and so does a click outside.
    f.command("p");
    f.command("p");
    assert!(!f.shows("code-quick"));
    f.command("p");
    f.cx.simulate_click(point(px(5.0), px(300.0)), Modifiers::default());
    f.draw();
    assert!(!f.shows("code-quick"));
}

#[gpui::test]
fn a_line_may_be_named(cx: &mut TestAppContext) {
    let mut f = open(cx, &FILES);
    f.open("a.rs");
    f.command("p");
    f.type_text(":3");
    f.enter();
    assert_eq!((f.active().as_deref(), line(&mut f)), (Some("a.rs"), 2));
    // `Ctrl+G` starts with the colon.
    f.press("ctrl-g");
    f.type_text("2");
    f.enter();
    assert_eq!(line(&mut f), 1);
    f.open("b.rs");
    f.command("p");
    f.type_text("a.rs:4");
    f.enter();
    assert_eq!((f.active().as_deref(), line(&mut f)), (Some("a.rs"), 3));
}

#[gpui::test]
fn arrows_choose_among_the_rows(cx: &mut TestAppContext) {
    let mut f = open(cx, &FILES);
    f.command("p");
    f.type_text("rs");
    f.press("down");
    let quick = f.cx.update(|_, cx| f.view.read(cx).quick_open().clone());
    let second = f.cx.update(|_, cx| quick.read(cx).paths()[1].clone());
    f.enter();
    assert!(second.ends_with(f.active().unwrap().as_str()), "{second}");
}

#[gpui::test]
fn the_list_follows_the_disk(cx: &mut TestAppContext) {
    let mut f = open(cx, &FILES);
    let new = f.root.join("zebra.rs");
    fs::write(&new, "z\n").unwrap();
    let quick = f.cx.update(|_, cx| f.view.read(cx).quick_open().clone());
    f.cx.update(|_, cx| {
        let changes = Changes {
            files: [new.clone()].into(),
            ..Default::default()
        };
        quick.update(cx, |q, cx| q.disk_changed(&changes, cx));
    });
    f.command("p");
    f.type_text("zebra");
    f.enter();
    assert_eq!(f.active().as_deref(), Some("zebra.rs"));
}

#[gpui::test]
fn enter_works_after_the_list_changed_under_an_empty_box(cx: &mut TestAppContext) {
    let mut f = open(cx, &FILES);
    f.open("a.rs");
    f.open("b.rs");
    f.command("p");
    let new = f.root.join("zebra.rs");
    fs::write(&new, "z\n").unwrap();
    let quick = f.cx.update(|_, cx| f.view.read(cx).quick_open().clone());
    f.cx.update(|_, cx| {
        let changes = Changes {
            files: [new.clone()].into(),
            ..Default::default()
        };
        quick.update(cx, |q, cx| q.disk_changed(&changes, cx));
    });
    f.draw();
    f.enter();
    assert_eq!(f.active().as_deref(), Some("a.rs"));
}

#[gpui::test]
fn a_letter_typed_and_taken_back_leaves_the_text_that_is_there(cx: &mut TestAppContext) {
    let mut f = open(cx, &FILES);
    f.command("p");
    f.type_text("b.r");
    let quick = f.cx.update(|_, cx| f.view.read(cx).quick_open().clone());
    let input = f.cx.update(|_, cx| quick.read(cx).input().clone());
    // Before the ranking of the longer text has run.
    for text in ["a.rs", "b.r"] {
        f.cx.update(|window, cx| {
            input.update(cx, |input, cx| {
                let end = input.value().len();
                input.set_selected_range(0..end, cx);
                input.replace(text, window, cx);
            });
        });
    }
    f.draw();
    f.enter();
    assert_eq!(f.active().as_deref(), Some("b.rs"));
}

#[gpui::test]
fn a_box_left_behind_does_not_take_the_focus(cx: &mut TestAppContext) {
    let mut f = open(cx, &FILES);
    let other = f.root.with_file_name("two");
    fs::create_dir_all(&other).unwrap();
    f.source.change(f.cx, |list| {
        list.push(worktree("p", "two", other.to_str().unwrap()));
    });
    f.draw();
    // Opened from the tree, then the focus goes elsewhere.
    let tree =
        f.cx.update(|_, cx| f.view.read(cx).tree().read(cx).focus_handle());
    f.cx.update(|window, cx| window.focus(&tree, cx));
    f.draw();
    f.command("p");
    let view = f.cx.update(|_, cx| f.view.read(cx).focus_handle(cx));
    f.cx.update(|window, cx| window.focus(&view, cx));
    f.draw();
    let state = f.cx.update(|_, cx| f.view.read(cx).state().clone());
    f.cx.update(|_, cx| state.update(cx, |s, cx| s.select(&other, cx)));
    f.draw();
    assert!(f.cx.update(|window, _| view.is_focused(window)));
}

#[gpui::test]
fn a_storm_of_changes_walks_the_tree_once_more_not_once_each(cx: &mut TestAppContext) {
    let f = open(cx, &FILES);
    let quick = f.cx.update(|_, cx| f.view.read(cx).quick_open().clone());
    let indexer = f.cx.update(|_, cx| quick.read(cx).indexer().clone());
    let before = f.cx.update(|_, cx| indexer.read(cx).builds());
    for _ in 0..10 {
        f.cx.update(|_, cx| {
            let changes = Changes {
                everything: true,
                ..Default::default()
            };
            indexer.update(cx, |i, cx| i.disk_changed(&changes, cx));
        });
        f.cx.executor().advance_clock(Duration::from_millis(150));
        f.cx.run_until_parked();
    }
    let during = f.cx.update(|_, cx| indexer.read(cx).builds()) - before;
    assert!(during <= 2, "{during} walks");
    // And what was asked for last is still walked.
    f.cx.executor().advance_clock(Duration::from_secs(10));
    f.cx.run_until_parked();
    let after = f.cx.update(|_, cx| indexer.read(cx).builds()) - before;
    assert!(after > during || during == 2);
}

/// Open quick open with `text` typed, and list what it shows.
fn rows(f: &mut Fixture, text: &str) -> Vec<String> {
    f.command("p");
    f.type_text(text);
    let quick = f.cx.update(|_, cx| f.view.read(cx).quick_open().clone());
    let rows = f.cx.update(|_, cx| quick.read(cx).paths());
    f.press("escape");
    rows
}

#[gpui::test]
fn recent_matches_come_first_newest_first(cx: &mut TestAppContext) {
    let files = [
        ("pick.rs", "1"),
        ("src/a_pick_helper.rs", "2"),
        ("src/another_pick.rs", "3"),
        ("other.rs", "4"),
    ];
    let mut f = open(cx, &files);
    // Nothing opened yet: the best match leads.
    assert_eq!(rows(&mut f, "pick")[0], "pick.rs");
    f.open("src/a_pick_helper.rs");
    f.open("src/another_pick.rs");
    f.open("other.rs");
    let found = rows(&mut f, "pick");
    assert_eq!(
        found,
        ["src/another_pick.rs", "src/a_pick_helper.rs", "pick.rs"],
        "each once"
    );
}

#[gpui::test]
fn only_the_last_twenty_files_are_put_first(cx: &mut TestAppContext) {
    let names: Vec<String> = (0..20).map(|i| format!("f{i:02}.rs")).collect();
    let mut files: Vec<(&str, &str)> = names.iter().map(|n| (n.as_str(), "x")).collect();
    files.extend([("zz_pick.rs", "old"), ("pick.rs", "new"), ("here.rs", "h")]);
    let mut f = open(cx, &files);
    f.open("zz_pick.rs");
    for name in &names[..19] {
        f.open(name);
    }
    f.open("here.rs");
    assert_eq!(rows(&mut f, "pick")[0], "zz_pick.rs", "the 20th before this one");
    f.open(&names[19]);
    f.open("here.rs");
    assert_eq!(rows(&mut f, "pick")[0], "pick.rs", "the 21st is like any other");
    assert_eq!(rows(&mut f, "").len(), 20);
}

#[gpui::test]
fn a_recent_file_that_is_gone_is_not_listed(cx: &mut TestAppContext) {
    let mut f = open(cx, &[("pick_me.rs", "x"), ("a.rs", "a")]);
    f.open("pick_me.rs");
    f.open("a.rs");
    fs::remove_file(f.root.join("pick_me.rs")).unwrap();
    assert!(rows(&mut f, "pick").is_empty());
}

#[gpui::test]
fn the_list_starts_at_its_top_again(cx: &mut TestAppContext) {
    let names: Vec<String> = (0..18).map(|i| format!("f{i:02}.rs")).collect();
    let files: Vec<(&str, &str)> = names.iter().map(|n| (n.as_str(), "x")).collect();
    let mut f = open(cx, &files);
    for name in &names {
        f.open(name);
    }
    f.command("p");
    let top = f.cx.debug_bounds("code-quick-row-0").expect("painted");
    for _ in 0..15 {
        f.press("down");
    }
    assert!(f.cx.debug_bounds("code-quick-row-0").unwrap().top() < top.top());
    f.press("escape");
    f.command("p");
    assert_eq!(f.cx.debug_bounds("code-quick-row-0").unwrap().top(), top.top());
}
