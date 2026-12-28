//! Ways to lose text, tried end to end: real `git`, the real watcher and the
//! real dialogs.

use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use gpui::TestAppContext;

use super::document::DiskState;
use super::documents::Close;
use super::editor_tests::{Fixture, open};

const FIVE: [(&str, &str); 5] = [
    ("a.rs", "a on main\n"),
    ("b.rs", "b on main\n"),
    ("c.rs", "c on main\n"),
    ("d.rs", "d on main\n"),
    ("e.rs", "e on main\n"),
];

fn git(root: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@t", "-c", "core.autocrlf=false"])
        .args(args)
        .current_dir(root)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .expect("git");
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn commit(root: &Path, message: &str) {
    git(root, &["add", "-A"]);
    git(root, &["commit", "-qm", message]);
}

/// Draw until the watcher has brought about `done`.
fn until(f: &mut Fixture, what: &str, mut done: impl FnMut(&mut Fixture) -> bool) {
    let started = Instant::now();
    loop {
        f.draw();
        if done(f) {
            return;
        }
        assert!(started.elapsed() < Duration::from_secs(10), "never: {what}");
        std::thread::sleep(Duration::from_millis(20));
        f.cx.executor().advance_clock(Duration::from_millis(200));
    }
}

fn text_of(f: &mut Fixture, name: &str) -> Option<String> {
    let path = f.root.join(name);
    let docs = f.docs.clone();
    f.cx.update(|_, cx| docs.read(cx).text_of(&path, cx))
}

fn disk_of(f: &mut Fixture, name: &str) -> Option<DiskState> {
    let path = f.root.join(name);
    let docs = f.docs.clone();
    f.cx.update(|_, cx| docs.read(cx).get(&path).map(|d| d.read(cx).disk))
}

fn dirty(f: &mut Fixture) -> usize {
    let docs = f.docs.clone();
    f.cx.update(|_, cx| docs.read(cx).dirty_paths(cx).len())
}

/// Put `text` at the start of the open file `name`.
fn change(f: &mut Fixture, name: &str, text: &str) {
    f.open(name);
    f.select(0..0);
    f.type_text(text);
}

fn close(f: &mut Fixture, which: Close) {
    let docs = f.docs.clone();
    f.cx.update(|window, cx| docs.update(cx, |d, cx| d.close(which, window, cx)));
    f.draw();
}

/// Let the watcher start before anything happens on disk.
fn watched(f: &mut Fixture) {
    for _ in 0..10 {
        std::thread::sleep(Duration::from_millis(20));
        f.draw();
    }
}

#[gpui::test]
fn a_checkout_under_five_open_files_keeps_the_unsaved_one(cx: &mut TestAppContext) {
    let mut f = open(cx, &FIVE);
    let root = f.root.clone();
    git(&root, &["init", "-q", "-b", "main"]);
    commit(&root, "main");
    git(&root, &["checkout", "-qb", "other"]);
    for (name, _) in FIVE {
        fs::write(root.join(name), format!("{name} on other\n")).unwrap();
    }
    commit(&root, "other");
    git(&root, &["checkout", "-q", "main"]);
    for (name, _) in FIVE {
        f.open(name);
    }
    change(&mut f, "c.rs", "mine ");
    watched(&mut f);

    git(&root, &["checkout", "-q", "other"]);
    until(&mut f, "the change bar", |f| {
        disk_of(f, "c.rs") == Some(DiskState::Changed)
    });
    for name in ["a.rs", "b.rs", "d.rs", "e.rs"] {
        f.open(name);
        let theirs = format!("{name} on other\n");
        until(&mut f, name, |f| text_of(f, name).as_ref() == Some(&theirs));
    }
    assert_eq!(text_of(&mut f, "c.rs").as_deref(), Some("mine c on main\n"));
    assert_eq!(dirty(&mut f), 1);
    // And saving doesn't write over what was checked out.
    f.open("c.rs");
    f.command("s");
    assert_eq!(f.on_disk("c.rs"), "c.rs on other\n");
}

#[gpui::test]
fn a_folder_renamed_or_deleted_in_a_terminal_keeps_unsaved_text(cx: &mut TestAppContext) {
    let mut f = open(cx, &[("dir/a.rs", "a\n"), ("gone/b.rs", "b\n")]);
    change(&mut f, "dir/a.rs", "mine ");
    change(&mut f, "gone/b.rs", "mine ");
    watched(&mut f);

    fs::rename(f.root.join("dir"), f.root.join("moved")).unwrap();
    fs::remove_dir_all(f.root.join("gone")).unwrap();
    for name in ["dir/a.rs", "gone/b.rs"] {
        until(&mut f, name, |f| {
            disk_of(f, name) == Some(DiskState::Deleted)
        });
    }
    assert_eq!(text_of(&mut f, "dir/a.rs").as_deref(), Some("mine a\n"));
    assert_eq!(text_of(&mut f, "gone/b.rs").as_deref(), Some("mine b\n"));
    // Saving on its own brings neither back.
    f.command("shift-s");
    assert!(!f.root.join("dir").exists());
    assert!(!f.root.join("gone").exists());
}

#[gpui::test]
fn close_all_cancels_saves_or_gives_up_three_files(cx: &mut TestAppContext) {
    let mut f = open(cx, &FIVE);
    for name in ["a.rs", "b.rs", "c.rs"] {
        change(&mut f, name, "1");
    }
    close(&mut f, Close::All);
    assert!(f.dialog_open());
    f.press("escape");
    assert!(!f.dialog_open());
    assert_eq!((f.tabs(), dirty(&mut f)), (3, 3));

    let b = f.root.join("b.rs");
    let mut permissions = fs::metadata(&b).unwrap().permissions();
    permissions.set_readonly(true);
    fs::set_permissions(&b, permissions.clone()).unwrap();
    close(&mut f, Close::All);
    // `Enter` saves all.
    f.enter();
    assert_eq!(f.on_disk("a.rs"), "1a on main\n");
    assert_eq!(f.on_disk("c.rs"), "1c on main\n");
    assert_eq!(f.on_disk("b.rs"), "b on main\n");
    assert_eq!((f.tabs(), dirty(&mut f)), (1, 1));
    assert_eq!(text_of(&mut f, "b.rs").as_deref(), Some("1b on main\n"));

    close(&mut f, Close::All);
    f.click("close-discard");
    assert_eq!(f.tabs(), 0);
    assert_eq!(f.on_disk("b.rs"), "b on main\n");
    #[allow(clippy::permissions_set_readonly_false)]
    permissions.set_readonly(false);
    fs::set_permissions(&b, permissions).unwrap();
}

#[gpui::test]
fn replace_in_files_and_undo_leave_git_clean(cx: &mut TestAppContext) {
    let mut f = open(
        cx,
        &[
            ("a.rs", "\u{feff}old\r\nkeep old\r\n"),
            ("b.rs", "old, no line break"),
            ("src/c.rs", "\told\n\nold\n"),
        ],
    );
    let root = f.root.clone();
    git(&root, &["init", "-q", "-b", "main"]);
    commit(&root, "main");
    // One open and one not.
    f.open("a.rs");
    f.command("shift-f");
    f.type_text("old");
    f.cx.executor().advance_clock(Duration::from_millis(200));
    f.draw();
    f.click("code-search-show-replace");
    f.click("code-search-replace");
    f.type_text("new");
    f.click("code-search-replace-all");
    f.enter();
    assert_ne!(git(&root, &["status", "--porcelain"]), "");
    f.click("code-search-undo");
    f.command("shift-s");
    assert_eq!(dirty(&mut f), 0);
    assert_eq!(git(&root, &["status", "--porcelain"]), "");
}
