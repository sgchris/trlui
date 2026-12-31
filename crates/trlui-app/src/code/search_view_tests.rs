//! Find and replace in files, driven by the keys and the mouse.

use std::cell::RefCell;
use std::fs;
use std::rc::Rc;
use std::time::Duration;

use gpui::{Entity, Modifiers, TestAppContext, point, px};
use trlui_code::watch::Changes;

use super::editor_tests::{Fixture, open};
use super::search_view::SearchView;

const FILES: [(&str, &str); 3] = [
    ("a.rs", "let old = 1;\nkeep\nold old\n"),
    ("b.rs", "old\n"),
    ("src/c.rs", "nothing\n"),
];

fn view(f: &mut Fixture) -> Entity<SearchView> {
    f.cx.update(|_, cx| f.view.read(cx).search_view().clone())
}

/// `name:line:matches` of every listed line.
fn listed(f: &mut Fixture) -> Vec<String> {
    let search = view(f);
    f.cx.update(|_, cx| search.read(cx).listed())
}

fn status(f: &mut Fixture) -> String {
    let search = view(f);
    f.cx.update(|_, cx| search.read(cx).status_text(cx))
}

fn wait(f: &mut Fixture) {
    f.cx.executor().advance_clock(Duration::from_millis(200));
    f.draw();
}

/// Open the search and look for `old`.
fn find(f: &mut Fixture) {
    f.command("shift-f");
    f.type_text("old");
    wait(f);
}

/// Show the replace row and type the replacement.
fn replace_with(f: &mut Fixture, with: &str) {
    f.click("code-search-show-replace");
    f.click("code-search-replace");
    f.type_text(with);
}

#[gpui::test]
fn it_searches_a_moment_after_two_characters(cx: &mut TestAppContext) {
    let mut f = open(cx, &FILES);
    f.command("shift-f");
    assert!(f.shows("code-search"));
    f.type_text("o");
    wait(&mut f);
    assert!(listed(&mut f).is_empty());
    f.enter();
    assert!(!listed(&mut f).is_empty());
    f.type_text("ld");
    wait(&mut f);
    assert_eq!(listed(&mut f), ["a.rs:0:1", "a.rs:2:2", "b.rs:0:1"]);
    assert_eq!(status(&mut f), "4 matches in 2 files");
    f.type_text("zz");
    wait(&mut f);
    assert_eq!(status(&mut f), "No results");
    // Back to the tree; the results are still there on return.
    f.click("code-show-files");
    assert!(f.shows("code-new-file"));
    f.click("code-show-search");
    assert_eq!(status(&mut f), "No results");
}

#[gpui::test]
fn the_selection_is_searched_for(cx: &mut TestAppContext) {
    let mut f = open(cx, &FILES);
    f.open("a.rs");
    f.select(4..7);
    f.command("shift-f");
    wait(&mut f);
    assert_eq!(listed(&mut f).len(), 3);
}

#[gpui::test]
fn a_click_selects_the_match_and_f4_goes_on(cx: &mut TestAppContext) {
    let mut f = open(cx, &FILES);
    find(&mut f);
    // The file, then its first line.
    f.click("code-search-row-1");
    assert_eq!(f.active().as_deref(), Some("a.rs"));
    assert_eq!(f.selections(), std::slice::from_ref(&(4..7)));
    f.press("f4");
    assert_eq!(f.selections(), std::slice::from_ref(&(18..21)));
    f.press("f4");
    assert_eq!(f.selections(), std::slice::from_ref(&(22..25)));
    f.press("f4");
    assert_eq!(f.active().as_deref(), Some("b.rs"));
    f.press("shift-f4");
    assert_eq!(f.active().as_deref(), Some("a.rs"));
    assert_eq!(f.selections(), std::slice::from_ref(&(22..25)));
}

#[gpui::test]
fn arrows_and_enter_open_a_result(cx: &mut TestAppContext) {
    let mut f = open(cx, &FILES);
    find(&mut f);
    f.press("down down");
    f.enter();
    assert_eq!(f.active().as_deref(), Some("a.rs"));
    assert_eq!(f.selections(), std::slice::from_ref(&(4..7)));
}

#[gpui::test]
fn an_open_file_is_replaced_in_the_editor_in_one_step(cx: &mut TestAppContext) {
    let mut f = open(cx, &FILES);
    f.open("a.rs");
    find(&mut f);
    replace_with(&mut f, "new");
    f.click("code-search-replace-all");
    assert!(f.dialog_open());
    f.enter();
    assert!(!f.dialog_open());
    // Left unsaved, to be looked at; the closed one is written.
    assert_eq!(f.on_disk("a.rs"), FILES[0].1);
    assert_eq!(f.on_disk("b.rs"), "new\n");
    assert_eq!(f.text(), "let new = 1;\nkeep\nnew new\n");
    assert!(status(&mut f).is_empty() || status(&mut f) == "No results");
    assert!(f.shows("code-search-undo"));
    let docs = f.docs.clone();
    let dirty = f.cx.update(|_, cx| docs.read(cx).dirty_paths(cx).len());
    assert_eq!(dirty, 1);

    f.click("code-search-undo");
    assert_eq!(f.text(), FILES[0].1);
    assert_eq!(f.on_disk("b.rs"), FILES[1].1);
    let dirty = f.cx.update(|_, cx| docs.read(cx).dirty_paths(cx).len());
    assert_eq!(dirty, 0);
}

#[gpui::test]
fn escape_replaces_nothing(cx: &mut TestAppContext) {
    let mut f = open(cx, &FILES);
    find(&mut f);
    replace_with(&mut f, "new");
    f.click("code-search-replace-all");
    f.press("escape");
    assert!(!f.dialog_open());
    assert_eq!(f.on_disk("a.rs"), FILES[0].1);
}

#[gpui::test]
fn a_changed_file_is_searched_again(cx: &mut TestAppContext) {
    let mut f = open(cx, &FILES);
    find(&mut f);
    let search = view(&mut f);
    let a = f.root.join("a.rs");
    fs::write(&a, "// more\nlet old = 1;\nkeep\nold old\n").unwrap();
    f.cx.update(|_, cx| {
        let changes = Changes {
            files: [a.clone()].into(),
            ..Default::default()
        };
        search.update(cx, |s, cx| s.disk_changed(&changes, cx));
    });
    wait(&mut f);
    assert_eq!(listed(&mut f), ["a.rs:1:1", "a.rs:3:2", "b.rs:0:1"]);

    replace_with(&mut f, "new");
    f.click("code-search-replace-all");
    f.enter();
    assert_eq!(f.on_disk("a.rs"), "// more\nlet new = 1;\nkeep\nnew new\n");
}

#[gpui::test]
fn a_file_changed_since_the_search_is_left_and_said(cx: &mut TestAppContext) {
    let mut f = open(cx, &FILES);
    find(&mut f);
    replace_with(&mut f, "new");
    // Behind the back of the search.
    fs::write(f.root.join("b.rs"), "old!\n").unwrap();
    f.click("code-search-replace-all");
    f.enter();
    assert_eq!(f.on_disk("b.rs"), "old!\n");
    assert!(f.shows("code-search-skipped"));
}

#[gpui::test]
fn typing_in_an_open_file_searches_it_again(cx: &mut TestAppContext) {
    let mut f = open(cx, &FILES);
    f.open("b.rs");
    find(&mut f);
    let editor = f.state();
    f.cx.update(|window, cx| {
        editor.update(cx, |editor, cx| {
            editor.set_selected_range(0..0, cx);
            editor.replace("old\n", window, cx);
        });
    });
    f.draw();
    wait(&mut f);
    assert_eq!(listed(&mut f).len(), 4);
}

#[gpui::test]
fn a_row_is_replaced_by_its_button_and_has_no_other(cx: &mut TestAppContext) {
    let mut f = open(cx, &FILES);
    find(&mut f);
    f.click("code-search-show-replace");
    f.click("code-search-replace");
    f.type_text("new");
    // Choose the first line of a.rs, which shows its buttons.
    f.press("down down");
    assert!(!f.shows("code-search-leave-1"));
    f.click("code-search-replace-row-1");
    // Nothing was opened by it.
    assert_eq!(f.on_disk("a.rs"), "let new = 1;\nkeep\nold old\n");
    assert_eq!(f.on_disk("b.rs"), "old\n");
    assert_eq!(f.tabs(), 0);
}

#[gpui::test]
fn many_matches_in_an_open_file_are_replaced_at_once(cx: &mut TestAppContext) {
    let text = "old\n".repeat(5_000);
    let mut f = open(cx, &[("a.rs", text.as_str())]);
    f.open("a.rs");
    find(&mut f);
    replace_with(&mut f, "newer");
    f.click("code-search-replace-all");
    let started = std::time::Instant::now();
    f.enter();
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "{:?}",
        started.elapsed()
    );
    assert_eq!(f.text(), "newer\n".repeat(5_000));
    // One step to take it back.
    let editor = f.state();
    let handle =
        f.cx.update(|_, cx| gpui::Focusable::focus_handle(editor.read(cx), cx));
    f.cx.update(|window, cx| window.focus(&handle, cx));
    f.draw();
    f.command("z");
    assert_eq!(f.text(), text);
}

#[gpui::test]
fn going_to_the_files_and_back_keeps_the_search(cx: &mut TestAppContext) {
    let mut f = open(cx, &FILES);
    f.command("shift-f");
    f.type_text("OLD");
    wait(&mut f);
    // Its selection reads differently from what was typed.
    f.click("code-search-row-1");
    f.click("code-show-files");
    f.click("code-show-search");
    wait(&mut f);
    let search = view(&mut f);
    let query = f.cx.update(|_, cx| search.read(cx).query_text(cx));
    assert_eq!(query, "OLD");
}

#[gpui::test]
fn a_match_that_came_after_the_question_is_not_replaced(cx: &mut TestAppContext) {
    let mut f = open(cx, &FILES);
    f.open("b.rs");
    find(&mut f);
    replace_with(&mut f, "new");
    f.click("code-search-replace-all");
    let editor = f.state();
    f.cx.update(|window, cx| {
        editor.update(cx, |editor, cx| {
            editor.set_selected_range(3..3, cx);
            editor.replace(" old.x()", window, cx);
        });
    });
    f.draw();
    f.enter();
    assert_eq!(f.text(), "old old.x()\n");
    assert!(f.shows("code-search-skipped"));
}

#[gpui::test]
fn old_results_do_not_arrive_under_new_text(cx: &mut TestAppContext) {
    let mut f = open(cx, &FILES);
    f.command("shift-f");
    f.type_text("ol");
    wait(&mut f);
    f.type_text("d");
    let search = view(&mut f);
    let input = f.cx.update(|_, cx| search.read(cx).query().clone());
    // Start the search and type on before it has run.
    f.cx.update(|_, cx| search.update(cx, |s, cx| s.search_now(cx)));
    f.cx.update(|window, cx| {
        input.update(cx, |input, cx| input.replace("zz", window, cx));
    });
    f.draw();
    assert!(listed(&mut f).is_empty());
}

#[gpui::test]
fn a_second_replacement_in_a_file_need_not_wait(cx: &mut TestAppContext) {
    let mut f = open(cx, &FILES);
    find(&mut f);
    f.click("code-search-show-replace");
    f.click("code-search-replace");
    f.type_text("newer");
    f.press("down down");
    f.click("code-search-replace-row-1");
    // At once, before any change is reported.
    f.press("down");
    f.click("code-search-replace-row-1");
    assert_eq!(f.on_disk("a.rs"), "let newer = 1;\nkeep\nnewer newer\n");
    assert!(!f.shows("code-search-skipped"));
}

#[gpui::test]
fn many_changes_under_many_results_are_quick(cx: &mut TestAppContext) {
    let names: Vec<String> = (0..2_000).map(|n| format!("d/{n}.txt")).collect();
    let files: Vec<(&str, &str)> = names.iter().map(|n| (n.as_str(), "old\n")).collect();
    let mut f = open(cx, &files);
    find(&mut f);
    let search = view(&mut f);
    let changes = Changes {
        files: (0..5_000).map(|n| f.root.join(format!("e/{n}"))).collect(),
        ..Default::default()
    };
    let started = std::time::Instant::now();
    f.cx.update(|_, cx| search.update(cx, |s, cx| s.disk_changed(&changes, cx)));
    let took = started.elapsed();
    assert!(took < Duration::from_millis(500), "{took:?}");
}

#[gpui::test]
fn f4_goes_on_after_the_match_was_edited_away(cx: &mut TestAppContext) {
    let mut f = open(cx, &FILES);
    find(&mut f);
    f.click("code-search-row-1");
    f.press("f4");
    // The second line of a.rs with a match, both of which go.
    let docs = f.docs.clone();
    f.cx.update(|window, cx| docs.update(cx, |d, cx| d.focus_active(window, cx)));
    f.select(18..25);
    f.type_text("x");
    wait(&mut f);
    f.press("f4");
    assert_eq!(f.active().as_deref(), Some("b.rs"));
}

#[gpui::test]
fn enter_presses_a_button_of_the_panel(cx: &mut TestAppContext) {
    let mut f = open(cx, &FILES);
    find(&mut f);
    let search = view(&mut f);
    // From the pattern, `Tab` goes over its options to the file filters.
    for tabs in 1..8 {
        f.cx.update(|window, cx| {
            let query = search.read(cx).query().clone();
            query.update(cx, |query, cx| query.focus(window, cx));
        });
        f.draw();
        for _ in 0..tabs {
            f.press("tab");
        }
        f.enter();
        if f.cx.update(|_, cx| search.read(cx).shows_filters()) {
            return;
        }
    }
    panic!("no button showed the file filters");
}

#[cfg(windows)]
#[gpui::test]
fn a_listed_file_that_cannot_be_read_for_a_moment_stays(cx: &mut TestAppContext) {
    use std::os::windows::fs::OpenOptionsExt as _;

    let mut f = open(cx, &FILES);
    find(&mut f);
    let search = view(&mut f);
    let b = f.root.join("b.rs");
    let held = fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(&b)
        .unwrap();
    f.cx.update(|_, cx| {
        let changes = Changes {
            files: [b.clone()].into(),
            ..Default::default()
        };
        search.update(cx, |s, cx| s.disk_changed(&changes, cx));
    });
    wait(&mut f);
    drop(held);
    assert_eq!(listed(&mut f), ["a.rs:0:1", "a.rs:2:2", "b.rs:0:1"]);
}

#[gpui::test]
fn a_replacement_under_way_is_said_and_asked_about_on_quitting(cx: &mut TestAppContext) {
    let mut f = open(cx, &FILES);
    find(&mut f);
    replace_with(&mut f, "new");
    f.click("code-search-replace-all");
    let code = f.view.clone();
    let search = view(&mut f);
    let seen = Rc::new(RefCell::new(Vec::new()));
    let said = seen.clone();
    let _watching = f.cx.update(|_, cx| {
        cx.observe(&search, move |search, cx| {
            let running = code.read(cx).is_replacing(cx);
            said.borrow_mut()
                .push((search.read(cx).status_text(cx), running));
        })
    });
    f.enter();
    assert!(seen.borrow().contains(&("Replacing…".to_string(), true)));
    let code = f.view.clone();
    f.cx.update(|_, cx| assert!(!code.read(cx).is_replacing(cx)));
}

#[gpui::test]
fn tab_never_lands_on_a_button_that_is_not_shown(cx: &mut TestAppContext) {
    let mut f = open(cx, &FILES);
    find(&mut f);
    let search = view(&mut f);
    // No row is selected or pointed at, so no row shows its buttons.
    for tabs in 1..16 {
        f.cx.update(|window, cx| {
            let query = search.read(cx).query().clone();
            query.update(cx, |query, cx| query.focus(window, cx));
        });
        f.draw();
        for _ in 0..tabs {
            f.press("tab");
        }
        f.enter();
        if !f.shows("code-search") {
            f.click("code-show-search");
        }
        assert_eq!(listed(&mut f).len(), 3, "a hidden button, {tabs} tabs on");
    }
}

/// 200 lines with `needle` on the lines given.
fn hay(needles: &[usize], width: usize) -> String {
    (0..200)
        .map(|i| {
            if needles.contains(&i) {
                format!("    needle {i}\n")
            } else {
                format!("    line {i} {}\n", "x ".repeat(width))
            }
        })
        .collect()
}

fn find_needle(f: &mut Fixture) {
    f.command("shift-f");
    f.type_text("needle");
    wait(f);
}

/// Time for the editor to be drawn and scrolled.
fn settle(f: &mut Fixture) {
    for _ in 0..6 {
        f.cx.executor().advance_clock(Duration::from_millis(20));
        f.draw();
    }
}

/// The match the mark of the open file is on.
fn marked(f: &mut Fixture) -> Option<std::ops::Range<usize>> {
    let docs = f.docs.clone();
    f.cx.update(|_, cx| {
        let doc = docs.read(cx).active()?.read(cx);
        doc.marks.as_ref()?.found(cx)
    })
}

/// How many lines the marked match is below the middle of the editor.
fn below_middle(f: &mut Fixture) -> f32 {
    let range = marked(f).expect("no mark");
    let state = f.state();
    f.cx.update(|_, cx| {
        let editor = state.read(cx);
        let found = editor.range_to_bounds(&range).expect("not in view");
        let middle = editor.input_bounds().center().y;
        f32::from(found.center().y - middle) / f32::from(editor.line_height().unwrap())
    })
}

#[gpui::test]
fn a_result_opens_in_the_middle_and_marked(cx: &mut TestAppContext) {
    let text = hay(&[100, 130], 2);
    let mut f = open(cx, &[("long.rs", &text)]);
    find_needle(&mut f);
    f.click("code-search-row-1");
    settle(&mut f);
    let at = text.find("needle 100").unwrap();
    assert_eq!(marked(&mut f), Some(at..at + 6));
    assert_eq!(f.selections(), std::slice::from_ref(&(at..at + 6)));
    assert!(below_middle(&mut f).abs() <= 1.0, "{}", below_middle(&mut f));
    // A match already in view is brought to the middle too.
    f.press("f4");
    settle(&mut f);
    assert!(below_middle(&mut f).abs() <= 1.0, "{}", below_middle(&mut f));
}

#[gpui::test]
fn a_result_near_an_end_of_the_file_goes_as_far_as_the_editor_scrolls(cx: &mut TestAppContext) {
    let text = hay(&[1, 198], 2);
    let mut f = open(cx, &[("long.rs", &text)]);
    find_needle(&mut f);
    f.click("code-search-row-1");
    settle(&mut f);
    assert!(below_middle(&mut f) < -3.0, "nothing scrolls above the first line");
    f.click("code-search-row-2");
    settle(&mut f);
    // The editor scrolls past the last line, so this one reaches the middle.
    assert!(below_middle(&mut f).abs() <= 1.0, "{}", below_middle(&mut f));
}

#[gpui::test]
fn a_wrapped_file_centres_the_match_too(cx: &mut TestAppContext) {
    let text = hay(&[100], 300);
    let mut f = open(cx, &[("long.rs", &text)]);
    f.open("long.rs");
    let view = f.view.clone();
    f.cx.update(|_, cx| {
        let state = view.read(cx).state().clone();
        state.update(cx, |state, cx| state.toggle_wrap(cx));
    });
    settle(&mut f);
    find_needle(&mut f);
    f.click("code-search-row-1");
    settle(&mut f);
    assert!(below_middle(&mut f).abs() <= 1.0, "{}", below_middle(&mut f));
}

#[gpui::test]
fn a_folded_match_is_unfolded(cx: &mut TestAppContext) {
    let mut text = String::from("fn main() {\n");
    text.push_str(&"    let a = 1;\n".repeat(60));
    text.push_str("    needle();\n}\n");
    let mut f = open(cx, &[("long.rs", &text)]);
    f.open("long.rs");
    settle(&mut f);
    let state = f.state();
    f.cx.update(|_, cx| state.update(cx, |s, cx| s.fold_all(cx)));
    settle(&mut f);
    assert!(f.cx.update(|_, cx| state.read(cx).display_map().is_buffer_line_hidden(61)));
    find_needle(&mut f);
    f.click("code-search-row-1");
    settle(&mut f);
    assert!(below_middle(&mut f).abs() <= 1.0, "{}", below_middle(&mut f));
}

#[gpui::test]
fn the_mark_of_a_result_goes_when_it_no_longer_holds(cx: &mut TestAppContext) {
    let mut f = open(cx, &[("a.rs", "needle one\n"), ("b.rs", "needle two\n")]);
    find_needle(&mut f);
    let first = |f: &mut Fixture| {
        f.click("code-search-row-1");
        settle(f);
        assert_eq!(marked(f), Some(0..6));
    };
    // The caret moves.
    first(&mut f);
    f.select(8..8);
    assert_eq!(marked(&mut f), None);
    // The text is edited.
    first(&mut f);
    f.press("left");
    f.click("code-editor");
    f.type_text("x");
    assert_eq!(marked(&mut f), None);
    f.press(if cfg!(target_os = "macos") { "cmd-z" } else { "ctrl-z" });
    // Another result, in another file: the first file keeps nothing.
    first(&mut f);
    f.click("code-search-row-3");
    settle(&mut f);
    assert_eq!(f.active().as_deref(), Some("b.rs"));
    f.open("a.rs");
    assert_eq!(marked(&mut f), None);
    // The search is cleared.
    first(&mut f);
    let search = view(&mut f);
    let query = f.cx.update(|_, cx| search.read(cx).query().clone());
    f.cx.update(|window, cx| query.update(cx, |q, cx| q.set_value("", window, cx)));
    wait(&mut f);
    f.command("shift-f");
    f.type_text("two");
    wait(&mut f);
    f.open("a.rs");
    assert_eq!(marked(&mut f), None);
}

#[gpui::test]
fn a_cut_line_being_replaced_is_told_in_full(cx: &mut TestAppContext) {
    // The row has room for the preview, which starts after the line does.
    let line = "let a_name_here_x = old\n";
    let mut f = open(cx, &[("a.rs", line)]);
    find(&mut f);
    // Replacing with nothing only strikes the match through.
    replace_with(&mut f, "");
    let row = f.cx.debug_bounds("code-search-row-1").expect("painted");
    let at = point(row.left() + px(60.0), row.center().y);
    f.cx.simulate_mouse_move(at, None, Modifiers::default());
    f.cx.executor().advance_clock(Duration::from_secs(1));
    f.draw();
    assert!(f.shows("cut-full"));
}

#[gpui::test]
fn a_file_name_is_shown_whole_before_its_folder(cx: &mut TestAppContext) {
    // A name wider than 160 px, in a folder too long for what it leaves over.
    let path = "a/folder/deep/enough/to/need/cutting/every_time/component_settings_panel.rs";
    let mut f = open(cx, &[(path, "old\n")]);
    // Room for the name, but not for the folder too.
    find(&mut f);
    let edge = f.cx.debug_bounds("code-sidebar").expect("painted").right();
    let from = point(edge, px(400.0));
    let to = point(edge + px(180.0), px(400.0));
    f.cx.simulate_mouse_move(from, None, Modifiers::default());
    f.cx.simulate_mouse_down(from, gpui::MouseButton::Left, Modifiers::default());
    f.draw();
    for x in [edge + px(60.0), to.x] {
        f.cx.simulate_mouse_move(point(x, from.y), gpui::MouseButton::Left, Modifiers::default());
        f.draw();
    }
    f.cx.simulate_mouse_up(to, gpui::MouseButton::Left, Modifiers::default());
    f.draw();
    let row = f.cx.debug_bounds("code-search-row-0").expect("painted");
    let hover = |f: &mut Fixture, x: gpui::Pixels| {
        f.cx.simulate_mouse_move(point(x, row.center().y), None, Modifiers::default());
        f.cx.executor().advance_clock(Duration::from_secs(1));
        f.draw();
        f.shows("cut-full")
    };
    assert!(row.size.width > px(380.0), "{:?}", row.size);
    assert!(!hover(&mut f, row.left() + px(60.0)), "the name is cut");
    assert!(hover(&mut f, row.right() - px(30.0)), "the folder gives way");
}
