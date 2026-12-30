//! The tree reveals the open file, however it came to be open.

use std::fs;

use gpui::{Entity, TestAppContext};

use super::editor_tests::{Fixture, open};
use super::tree_view::TreeView;

const FILES: [(&str, &str); 3] = [
    ("a.rs", "needle\n"),
    ("src/c.rs", "needle\n"),
    ("src/deep/b.rs", "nothing\n"),
];

fn tree(f: &mut Fixture) -> Entity<TreeView> {
    f.cx.update(|_, cx| f.view.read(cx).tree().clone())
}

/// What the tree has selected, below the worktree.
fn selected(f: &mut Fixture) -> Option<String> {
    let tree = tree(f);
    let path = f.cx.update(|_, cx| tree.read(cx).selected().map(|p| p.to_path_buf()))?;
    let below = path.strip_prefix(&f.root).unwrap_or(&path);
    Some(below.to_string_lossy().replace('\\', "/"))
}

/// The file is selected, and its row is on screen.
#[track_caller]
fn reveals(f: &mut Fixture, below: &str) {
    f.draw();
    assert_eq!(selected(f).as_deref(), Some(below));
    let row: &'static str = Box::leak(format!("code-row-{below}").into_boxed_str());
    assert!(f.shows(row), "{below} has no row");
}

#[gpui::test]
fn every_way_to_another_file_reveals_it(cx: &mut TestAppContext) {
    let mut f = open(cx, &FILES);
    f.open("src/deep/b.rs");
    reveals(&mut f, "src/deep/b.rs");
    f.open("a.rs");
    reveals(&mut f, "a.rs");
    f.press("ctrl-tab");
    reveals(&mut f, "src/deep/b.rs");
    f.command("w");
    reveals(&mut f, "a.rs");
    f.command("shift-t");
    reveals(&mut f, "src/deep/b.rs");
    // A search result, with the search staying where it is.
    f.command("shift-f");
    f.type_text("needle");
    f.cx.executor().advance_clock(std::time::Duration::from_millis(200));
    f.draw();
    f.click("code-search-row-3");
    f.draw();
    assert_eq!(selected(&mut f).as_deref(), Some("src/c.rs"));
    assert!(f.shows("code-search"));
    f.click("code-show-files");
    reveals(&mut f, "src/c.rs");
}

#[gpui::test]
fn renaming_and_deleting_the_open_file_keep_the_tree_on_it(cx: &mut TestAppContext) {
    let mut f = open(cx, &FILES);
    f.open("a.rs");
    f.open("src/deep/b.rs");
    let (from, to) = (f.root.join("src/deep/b.rs"), f.root.join("src/deep/e.rs"));
    fs::rename(&from, &to).unwrap();
    let docs = f.docs.clone();
    f.cx.update(|_, cx| docs.update(cx, |d, cx| d.renamed(&from, &to, cx)));
    f.draw();
    assert_eq!(selected(&mut f).as_deref(), Some("src/deep/e.rs"));
    fs::remove_file(&to).unwrap();
    f.cx.update(|_, cx| docs.update(cx, |d, cx| d.removed(&to, cx)));
    reveals(&mut f, "a.rs");
}

#[gpui::test]
fn opening_the_open_file_again_reveals_it_and_typing_leaves_the_tree_alone(
    cx: &mut TestAppContext,
) {
    let mut f = open(cx, &FILES);
    f.open("src/deep/b.rs");
    f.click("code-collapse");
    assert_eq!(selected(&mut f).as_deref(), Some("src"));
    // Nothing else is open: the folders stay folded until the file is asked for.
    let state = f.state();
    f.cx.update(|window, cx| state.update(cx, |s, cx| s.replace("x", window, cx)));
    f.draw();
    assert_eq!(selected(&mut f).as_deref(), Some("src"));
    f.open("src/deep/b.rs");
    reveals(&mut f, "src/deep/b.rs");
}
