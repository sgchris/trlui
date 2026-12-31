use std::cell::RefCell;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use gpui::{AppContext as _, Entity, TestAppContext, VisualTestContext};
use trlui_code::watch::Changes;
use trlui_core::TrluiPaths;

use super::document::{Content, DiskState, Document};
use super::documents::{Close, Documents, DocumentsEvent};
use super::editor;
use super::state::CodeState;
use super::test_support::{FakeSource, worktree};

/// Draws the active editor, so that keys and actions reach it.
struct Shown {
    docs: Entity<Documents>,
    _observe: gpui::Subscription,
}

impl Shown {
    fn new(docs: Entity<Documents>, cx: &mut gpui::Context<Self>) -> Self {
        let observe = cx.observe(&docs, |_, _, cx| cx.notify());
        Self {
            docs,
            _observe: observe,
        }
    }
}

impl gpui::Render for Shown {
    fn render(
        &mut self,
        _: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) -> impl gpui::IntoElement {
        use gpui::{ParentElement as _, Styled as _};
        let active = self.docs.read(cx).active().map(|d| d.read(cx));
        let editor = active.and_then(|d| Some(editor::view(d.editor()?, d.language, 13.0, None)));
        gpui::div().size_full().children(editor)
    }
}

/// Two worktrees on disk, with the same files, and the documents on the first.
pub(crate) struct Fixture<'a> {
    pub cx: &'a mut VisualTestContext,
    pub docs: Entity<Documents>,
    pub state: Entity<CodeState>,
    pub source: FakeSource,
    pub root: PathBuf,
    pub other: PathBuf,
    pub paths: TrluiPaths,
    pub events: Rc<RefCell<Vec<DocumentsEvent>>>,
    pub dir: tempfile::TempDir,
}

pub(crate) fn open(cx: &mut TestAppContext) -> Fixture<'_> {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    let root = plain(&base.join("one"));
    let other = plain(&base.join("two"));
    for root in [&root, &other] {
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(root.join("a.rs"), "fn a() {}\n").unwrap();
        fs::write(root.join("b.rs"), "fn b() {}\n").unwrap();
        fs::write(root.join("src/c.rs"), "fn c() {}\n").unwrap();
    }
    cx.update(gpui_component::init);
    let source = FakeSource::new(
        vec![
            worktree("p", "one", root.to_str().unwrap()),
            worktree("p", "two", other.to_str().unwrap()),
        ],
        None,
        cx,
    );
    let paths = TrluiPaths::from_base(dir.path().join(".trlui"));
    start(cx, source, paths, root, other, dir)
}

/// Without the `\\?\` that canonicalizing adds on Windows.
fn plain(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    text.strip_prefix(r"\\?\").unwrap_or(&text).into()
}

/// A window on what `paths` and `source` already hold.
pub(crate) fn start<'a>(
    cx: &'a mut TestAppContext,
    source: FakeSource,
    paths: TrluiPaths,
    root: PathBuf,
    other: PathBuf,
    dir: tempfile::TempDir,
) -> Fixture<'a> {
    let events = Rc::new(RefCell::new(Vec::new()));
    let mut built = None;
    let (_, cx) = cx.add_window_view(|window, cx| {
        let handed = Rc::new(source.clone());
        let state = cx.new(|cx| CodeState::new(paths.clone(), handed, cx));
        let docs = cx.new(|cx| Documents::new(state.clone(), window, cx));
        let seen = events.clone();
        cx.subscribe(&docs, move |_, _, event: &DocumentsEvent, _| {
            seen.borrow_mut().push(event.clone());
        })
        .detach();
        built = Some((state, docs));
        let docs = built
            .as_ref()
            .map(|(_, docs): &(_, Entity<Documents>)| docs.clone());
        let shown = cx.new(|cx| Shown::new(docs.unwrap(), cx));
        gpui_component::Root::new(shown, window, cx)
    });
    cx.run_until_parked();
    let (state, docs) = built.unwrap();
    Fixture {
        cx,
        docs,
        state,
        source,
        root,
        other,
        paths,
        events,
        dir,
    }
}

impl Fixture<'_> {
    pub fn file(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }

    /// Let background work finish, and draw what it changed.
    pub fn park(&mut self) {
        self.cx.run_until_parked();
        self.cx.update(|window, cx| window.draw(cx).clear(cx));
        self.cx.run_until_parked();
    }

    /// Time for a new editor to be drawn and scrolled.
    pub fn laid_out(&mut self) {
        for _ in 0..4 {
            self.cx.executor().advance_clock(Duration::from_millis(20));
            self.park();
        }
    }

    pub fn open(&mut self, name: &str) -> PathBuf {
        let path = self.file(name);
        self.open_path(&path);
        path
    }

    pub fn open_path(&mut self, path: &Path) {
        let (docs, path) = (self.docs.clone(), path.to_path_buf());
        self.cx.update(|window, cx| {
            docs.update(cx, |d, cx| d.open(path, None, window, cx));
        });
        self.park();
    }

    pub fn doc(&mut self, name: &str) -> Entity<Document> {
        let path = self.file(name);
        self.doc_at(&path)
    }

    pub fn doc_at(&mut self, path: &Path) -> Entity<Document> {
        self.docs
            .read_with(self.cx, |d, _| d.get(path).cloned())
            .unwrap_or_else(|| panic!("{} isn't open", path.display()))
    }

    pub fn text(&mut self, name: &str) -> String {
        let doc = self.doc(name);
        self.cx.update(|_, cx| {
            let editor = doc.read(cx).editor().expect("not loaded").clone();
            editor.read(cx).value().to_string()
        })
    }

    pub fn caret(&mut self, name: &str) -> usize {
        let doc = self.doc(name);
        self.cx.update(|_, cx| {
            let editor = doc.read(cx).editor().expect("not loaded").clone();
            editor.read(cx).cursor()
        })
    }

    /// Put `text` where the caret is, as typing would.
    pub fn type_into(&mut self, name: &str, at: usize, text: &str) {
        let doc = self.doc(name);
        let text = text.to_string();
        self.cx.update(|window, cx| {
            let editor = doc.read(cx).editor().expect("not loaded").clone();
            editor.update(cx, |e, cx| {
                e.set_selected_range(at..at, cx);
                e.replace(text, window, cx);
            });
        });
        self.park();
    }

    pub fn dirty(&mut self, name: &str) -> bool {
        let doc = self.doc(name);
        self.cx.update(|_, cx| doc.read(cx).is_dirty(cx))
    }

    pub fn disk(&mut self, name: &str) -> DiskState {
        let doc = self.doc(name);
        self.cx.update(|_, cx| doc.read(cx).disk)
    }

    pub fn save(&mut self, name: &str, force: bool) -> bool {
        let (docs, path) = (self.docs.clone(), self.file(name));
        let saved = self
            .cx
            .update(|_, cx| docs.update(cx, |d, cx| d.save(&path, force, cx)));
        self.park();
        self.cx.foreground_executor().block_test(saved)
    }

    /// Names of the tabs, in order.
    pub fn tabs(&mut self) -> Vec<String> {
        let root = self.root.clone();
        let other = self.other.clone();
        self.docs.read_with(self.cx, |d, _| {
            d.order()
                .iter()
                .map(|p| {
                    let rel = p.strip_prefix(&root).or_else(|_| p.strip_prefix(&other));
                    rel.unwrap_or(p).to_string_lossy().replace('\\', "/")
                })
                .collect()
        })
    }

    pub fn active(&mut self) -> Option<String> {
        self.docs.read_with(self.cx, |d, cx| {
            d.active()
                .map(|doc| doc.read(cx).path().file_name().unwrap())
                .map(|n| n.to_string_lossy().into_owned())
        })
    }

    pub fn changed_on_disk(&mut self, names: &[&str]) {
        let files = names.iter().map(|n| self.file(n)).collect();
        let changes = Changes {
            files,
            ..Default::default()
        };
        let docs = self.docs.clone();
        self.cx
            .update(|_, cx| docs.update(cx, |d, cx| d.disk_changed(&changes, cx)));
        self.park();
    }

    pub fn close(&mut self, which: Close) {
        let docs = self.docs.clone();
        self.cx.update(|window, cx| {
            docs.update(cx, |d, cx| d.close(which, window, cx));
        });
        self.park();
    }

    pub fn select_worktree(&mut self, path: &Path) {
        let (state, path) = (self.state.clone(), path.to_path_buf());
        self.cx
            .update(|_, cx| state.update(cx, |s, cx| s.select(&path, cx)));
        self.park();
    }

    pub fn toasts(&self) -> Vec<String> {
        self.events
            .borrow()
            .iter()
            .filter_map(|e| match e {
                DocumentsEvent::Toast(t) => Some(t.message.to_string()),
                _ => None,
            })
            .collect()
    }
}

#[gpui::test]
fn a_file_is_opened_edited_and_saved(cx: &mut TestAppContext) {
    let mut f = open(cx);
    let path = f.open("a.rs");
    assert_eq!(f.text("a.rs"), "fn a() {}\n");
    assert_eq!(f.active().as_deref(), Some("a.rs"));
    assert!(!f.dirty("a.rs"));
    f.type_into("a.rs", 0, "// ");
    assert!(f.dirty("a.rs"));
    assert!(f.save("a.rs", false));
    assert!(!f.dirty("a.rs"));
    assert_eq!(fs::read_to_string(path).unwrap(), "// fn a() {}\n");
    assert!(
        f.events
            .borrow()
            .iter()
            .any(|e| matches!(e, DocumentsEvent::Saved(_)))
    );
}

#[gpui::test]
fn undoing_back_to_the_saved_text_is_clean(cx: &mut TestAppContext) {
    let mut f = open(cx);
    f.open("a.rs");
    f.type_into("a.rs", 0, "x");
    assert!(f.dirty("a.rs"));
    let doc = f.doc("a.rs");
    f.cx.update(|window, cx| {
        let editor = doc.read(cx).editor().unwrap().clone();
        editor.update(cx, |e, cx| e.focus(window, cx));
    });
    f.cx.dispatch_action(gpui_component::input::Undo);
    f.park();
    assert_eq!(f.text("a.rs"), "fn a() {}\n");
    assert!(!f.dirty("a.rs"));
}

#[gpui::test]
fn late_load_does_not_take_over(cx: &mut TestAppContext) {
    let mut f = open(cx);
    let (docs, a, b) = (f.docs.clone(), f.file("a.rs"), f.file("b.rs"));
    f.cx.update(|window, cx| {
        docs.update(cx, |d, cx| {
            d.open(a.clone(), None, window, cx);
            // The tab is there at once.
            assert_eq!(d.order(), std::slice::from_ref(&a));
            d.open(b.clone(), None, window, cx);
        });
    });
    f.park();
    assert_eq!(f.active().as_deref(), Some("b.rs"));
    assert_eq!(f.tabs(), ["a.rs", "b.rs"]);
    // Both loaded, the first one behind.
    assert_eq!(f.text("a.rs"), "fn a() {}\n");
}

#[gpui::test]
fn typing_during_a_save_stays_unsaved(cx: &mut TestAppContext) {
    let mut f = open(cx);
    let path = f.open("a.rs");
    f.type_into("a.rs", 0, "1");
    let (docs, doc) = (f.docs.clone(), f.doc("a.rs"));
    let saved = f.cx.update(|window, cx| {
        let saved = docs.update(cx, |d, cx| d.save(&path, false, cx));
        let editor = doc.read(cx).editor().unwrap().clone();
        editor.update(cx, |e, cx| {
            e.set_selected_range(0..0, cx);
            e.replace("2", window, cx);
        });
        saved
    });
    f.park();
    assert!(f.cx.foreground_executor().block_test(saved));
    assert_eq!(fs::read_to_string(&path).unwrap(), "1fn a() {}\n");
    assert!(f.dirty("a.rs"));
}

#[gpui::test]
fn save_never_overwrites_an_outside_change(cx: &mut TestAppContext) {
    let mut f = open(cx);
    let path = f.open("a.rs");
    f.type_into("a.rs", 0, "mine ");
    fs::write(&path, "theirs\n").unwrap();
    assert!(!f.save("a.rs", false));
    assert_eq!(fs::read_to_string(&path).unwrap(), "theirs\n");
    assert_eq!(f.disk("a.rs"), DiskState::Changed);
    let doc = f.doc("a.rs");
    assert!(f.cx.update(|_, cx| doc.read(cx).refused));
    assert!(f.dirty("a.rs"));
    // Overwrite is the user's say-so.
    assert!(f.save("a.rs", true));
    assert_eq!(fs::read_to_string(&path).unwrap(), "mine fn a() {}\n");
    assert_eq!(f.disk("a.rs"), DiskState::Same);
}

#[gpui::test]
fn a_clean_file_reloads_and_keeps_the_caret_on_its_line(cx: &mut TestAppContext) {
    let mut f = open(cx);
    fs::write(f.file("a.rs"), "one\ntwo\nthree\n").unwrap();
    let path = f.open("a.rs");
    let doc = f.doc("a.rs");
    f.cx.update(|_, cx| {
        let editor = doc.read(cx).editor().unwrap().clone();
        editor.update(cx, |e, cx| e.set_selected_range(5..5, cx));
    });
    fs::write(&path, "zero\none\ntwo\nthree\n").unwrap();
    f.changed_on_disk(&["a.rs"]);
    assert_eq!(f.text("a.rs"), "zero\none\ntwo\nthree\n");
    assert_eq!(f.caret("a.rs"), 10);
    assert!(!f.dirty("a.rs"));
    assert_eq!(f.disk("a.rs"), DiskState::Same);
}

#[gpui::test]
fn a_dirty_file_shows_the_bar_and_can_reload_or_keep(cx: &mut TestAppContext) {
    let mut f = open(cx);
    let path = f.open("a.rs");
    f.type_into("a.rs", 0, "mine ");
    fs::write(&path, "theirs\n").unwrap();
    f.changed_on_disk(&["a.rs"]);
    assert_eq!(f.disk("a.rs"), DiskState::Changed);
    assert_eq!(f.text("a.rs"), "mine fn a() {}\n");

    // Keep mine: the next save is allowed.
    let docs = f.docs.clone();
    f.cx.update(|_, cx| docs.update(cx, |d, cx| d.keep_mine(&path, cx)));
    f.park();
    assert_eq!(f.disk("a.rs"), DiskState::Same);
    assert!(f.dirty("a.rs"));
    assert!(f.save("a.rs", false));
    assert_eq!(fs::read_to_string(&path).unwrap(), "mine fn a() {}\n");

    f.type_into("a.rs", 0, "more ");
    fs::write(&path, "theirs\n").unwrap();
    f.changed_on_disk(&["a.rs"]);
    f.cx.update(|_, cx| docs.update(cx, |d, cx| d.reload(&path, cx)));
    f.park();
    assert_eq!(f.text("a.rs"), "theirs\n");
    assert!(!f.dirty("a.rs"));
    assert_eq!(f.disk("a.rs"), DiskState::Same);
}

#[gpui::test]
fn own_saves_cause_no_reload(cx: &mut TestAppContext) {
    let mut f = open(cx);
    f.open("a.rs");
    f.type_into("a.rs", 0, "x");
    f.cx.update(|_, _| {});
    assert!(f.save("a.rs", false));
    f.type_into("a.rs", 0, "y");
    f.changed_on_disk(&["a.rs"]);
    assert_eq!(f.text("a.rs"), "yxfn a() {}\n");
    assert_eq!(f.disk("a.rs"), DiskState::Same);
}

#[gpui::test]
fn a_deleted_file_closes_when_clean_and_stays_when_dirty(cx: &mut TestAppContext) {
    let mut f = open(cx);
    let a = f.open("a.rs");
    let b = f.open("b.rs");
    f.type_into("b.rs", 0, "x");
    fs::remove_file(&a).unwrap();
    fs::remove_file(&b).unwrap();
    f.changed_on_disk(&["a.rs", "b.rs"]);
    assert_eq!(f.tabs(), ["b.rs"]);
    assert_eq!(f.disk("b.rs"), DiskState::Deleted);
    assert!(!f.save("b.rs", false));
    assert!(!b.exists());
    // Save anyway.
    assert!(f.save("b.rs", true));
    assert_eq!(fs::read_to_string(&b).unwrap(), "xfn b() {}\n");
}

#[gpui::test]
fn renaming_a_parent_folder_moves_the_document(cx: &mut TestAppContext) {
    let mut f = open(cx);
    let from = f.open("src/c.rs");
    f.type_into("src/c.rs", 0, "x");
    fs::rename(f.file("src"), f.file("lib")).unwrap();
    let (docs, a, b) = (f.docs.clone(), f.file("src"), f.file("lib"));
    f.cx.update(|_, cx| docs.update(cx, |d, cx| d.renamed(&a, &b, cx)));
    f.park();
    f.changed_on_disk(&["src"]);
    assert_eq!(f.tabs(), ["lib/c.rs"]);
    assert!(f.dirty("lib/c.rs"));
    assert_eq!(f.disk("lib/c.rs"), DiskState::Same);
    assert!(f.save("lib/c.rs", false));
    assert!(!from.exists());
}

#[gpui::test]
fn a_crlf_file_differs_in_the_edited_line_only(cx: &mut TestAppContext) {
    let mut f = open(cx);
    fs::write(f.file("a.rs"), "\u{feff}one\r\ntwo\r\nthree\r\n").unwrap();
    let path = f.open("a.rs");
    assert_eq!(f.text("a.rs"), "one\ntwo\nthree\n");
    f.type_into("a.rs", 4, "new\nline ");
    assert!(f.save("a.rs", false));
    assert_eq!(
        fs::read(path).unwrap(),
        "\u{feff}one\r\nnew\r\nline two\r\nthree\r\n".as_bytes()
    );
}

#[gpui::test]
fn what_cannot_be_shown_says_why(cx: &mut TestAppContext) {
    let mut f = open(cx);
    fs::write(f.file("x.bin"), b"a\0b").unwrap();
    f.open("x.bin");
    let doc = f.doc("x.bin");
    let message = f.cx.update(|_, cx| match &doc.read(cx).content {
        Content::Failed(message) => message.to_string(),
        other => panic!("{other:?}"),
    });
    assert_eq!(message, "This file can't be shown as text");
    f.open("nope.rs");
    let doc = f.doc("nope.rs");
    assert!(f.cx.update(|_, cx| matches!(&doc.read(cx).content, Content::Failed(_))));
}

#[gpui::test]
fn the_same_file_by_two_spellings_gives_one_tab(cx: &mut TestAppContext) {
    let mut f = open(cx);
    f.open("src/c.rs");
    f.open("a.rs");
    let spelt = f.root.join("src").join(".").join("c.rs");
    f.open_path(&spelt);
    assert_eq!(f.tabs(), ["src/c.rs", "a.rs"]);
    assert_eq!(f.active().as_deref(), Some("c.rs"));
    if cfg!(any(windows, target_os = "macos")) {
        let spelt = f.root.join("SRC/C.RS");
        f.open("a.rs");
        f.open_path(&spelt);
        assert_eq!(f.tabs(), ["src/c.rs", "a.rs"]);
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(f.file("a.rs"), f.file("link.rs")).unwrap();
        f.open("src/c.rs");
        f.open("link.rs");
        assert_eq!(f.tabs(), ["src/c.rs", "a.rs"]);
        assert_eq!(f.active().as_deref(), Some("a.rs"));
    }
}

#[gpui::test]
fn closing_picks_the_neighbour(cx: &mut TestAppContext) {
    let mut f = open(cx);
    for name in ["1", "2", "3", "4", "5"] {
        fs::write(f.file(name), name).unwrap();
        f.open(name);
    }
    let one = f.file("1");
    let docs = f.docs.clone();
    f.cx.update(|window, cx| {
        docs.update(cx, |d, cx| d.activate(&one, window, cx));
    });
    f.park();
    // The first: its right neighbour.
    f.close(Close::One(f.file("1")));
    assert_eq!(f.active().as_deref(), Some("2"));
    // A background tab: nothing changes.
    f.close(Close::One(f.file("4")));
    assert_eq!(f.active().as_deref(), Some("2"));
    assert_eq!(f.tabs(), ["2", "3", "5"]);
    // A middle one.
    let three = f.file("3");
    f.open_path(&three);
    f.close(Close::One(three));
    assert_eq!(f.active().as_deref(), Some("5"));
    // The last: the one on its left.
    f.close(Close::One(f.file("5")));
    assert_eq!(f.active().as_deref(), Some("2"));
}

#[gpui::test]
fn a_new_tab_goes_after_the_active_one(cx: &mut TestAppContext) {
    let mut f = open(cx);
    f.open("a.rs");
    f.open("b.rs");
    f.open("a.rs");
    f.open("src/c.rs");
    assert_eq!(f.tabs(), ["a.rs", "src/c.rs", "b.rs"]);
    let docs = f.docs.clone();
    f.cx.update(|_, cx| docs.update(cx, |d, cx| d.move_tab(0, 2, cx)));
    assert_eq!(f.tabs(), ["src/c.rs", "b.rs", "a.rs"]);
    f.cx.update(|_, cx| docs.update(cx, |d, cx| d.move_tab(2, 0, cx)));
    assert_eq!(f.tabs(), ["a.rs", "src/c.rs", "b.rs"]);
}

#[gpui::test]
fn each_way_of_closing_takes_its_own(cx: &mut TestAppContext) {
    let mut f = open(cx);
    let open_all = |f: &mut Fixture| {
        for name in ["a.rs", "b.rs", "src/c.rs"] {
            f.open(name);
        }
    };
    open_all(&mut f);
    f.close(Close::Others(f.file("b.rs")));
    assert_eq!(f.tabs(), ["b.rs"]);
    f.close(Close::All);
    assert!(f.tabs().is_empty());
    open_all(&mut f);
    f.close(Close::ToTheRight(f.file("a.rs")));
    assert_eq!(f.tabs(), ["a.rs"]);
    f.close(Close::All);
    open_all(&mut f);
    f.type_into("b.rs", 0, "x");
    f.close(Close::Saved);
    assert_eq!(f.tabs(), ["b.rs"]);
}

#[gpui::test]
fn a_closed_file_opens_again_where_it_was(cx: &mut TestAppContext) {
    let mut f = open(cx);
    f.open("a.rs");
    f.open("b.rs");
    let doc = f.doc("a.rs");
    f.cx.update(|_, cx| {
        let editor = doc.read(cx).editor().unwrap().clone();
        editor.update(cx, |e, cx| e.set_selected_range(3..3, cx));
    });
    f.close(Close::One(f.file("a.rs")));
    let docs = f.docs.clone();
    f.cx.update(|window, cx| {
        docs.update(cx, |d, cx| d.reopen_closed(window, cx));
    });
    f.park();
    assert_eq!(f.active().as_deref(), Some("a.rs"));
    assert_eq!(f.caret("a.rs"), 3);
    // Nothing left to reopen.
    f.cx.update(|window, cx| {
        docs.update(cx, |d, cx| d.reopen_closed(window, cx));
    });
    f.park();
    assert_eq!(f.tabs().len(), 2);
}

#[gpui::test]
fn restored_tabs_load_only_the_active_file(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("one");
    fs::create_dir_all(&root).unwrap();
    let mut open_files = Vec::new();
    for n in 0..50 {
        fs::write(root.join(format!("f{n}.rs")), "x").unwrap();
        open_files.push(format!(r#"{{"path":"f{n}.rs","caret":1}}"#));
    }
    let paths = TrluiPaths::from_base(dir.path().join(".trlui"));
    fs::create_dir_all(paths.base()).unwrap();
    let json = format!(
        r#"{{"worktrees":[{{"path":{},"open":[{}],"active":"f7.rs"}}]}}"#,
        serde_json::to_string(&root).unwrap(),
        open_files.join(",")
    );
    fs::write(paths.base().join("code.json"), json).unwrap();
    cx.update(gpui_component::init);
    let source = FakeSource::new(vec![worktree("p", "one", root.to_str().unwrap())], None, cx);
    let mut f = start(cx, source, paths, root.clone(), root, dir);
    assert_eq!(f.tabs().len(), 50);
    assert_eq!(f.active().as_deref(), Some("f7.rs"));
    let docs = f.docs.clone();
    let loaded = f.cx.update(|_, cx| {
        let docs = docs.read(cx);
        docs.order()
            .iter()
            .filter(|p| docs.get(p).unwrap().read(cx).editor().is_some())
            .count()
    });
    assert_eq!(loaded, 1);
    assert_eq!(f.caret("f7.rs"), 1);
}

#[gpui::test]
fn tabs_order_and_carets_come_back_after_a_restart(cx: &mut TestAppContext) {
    let mut other = cx.clone();
    let mut f = open(cx);
    f.open("a.rs");
    f.open("b.rs");
    let docs = f.docs.clone();
    f.cx.update(|_, cx| docs.update(cx, |d, cx| d.move_tab(0, 1, cx)));
    let doc = f.doc("b.rs");
    f.cx.update(|_, cx| {
        let editor = doc.read(cx).editor().unwrap().clone();
        editor.update(cx, |e, cx| e.set_selected_range(3..3, cx));
    });
    f.park();
    let state = f.state.clone();
    f.cx.update(|_, cx| {
        docs.update(cx, |d, cx| d.remember_now(cx));
        state.update(cx, |s, _| s.flush_sync());
    });
    let (source, paths, root, two, dir) = (f.source, f.paths, f.root, f.other, f.dir);
    let mut again = start(&mut other, source, paths, root, two, dir);
    assert_eq!(again.tabs(), ["b.rs", "a.rs"]);
    assert_eq!(again.active().as_deref(), Some("b.rs"));
    assert_eq!(again.caret("b.rs"), 3);
}

#[gpui::test]
fn two_worktrees_stay_apart(cx: &mut TestAppContext) {
    let mut f = open(cx);
    let (root, other) = (f.root.clone(), f.other.clone());
    f.open("a.rs");
    f.open("b.rs");
    f.type_into("a.rs", 0, "one ");
    f.select_worktree(&other);
    assert!(f.tabs().is_empty());
    f.open_path(&other.join("a.rs"));
    assert_eq!(f.tabs(), ["a.rs"]);
    let there = f.doc_at(&other.join("a.rs"));
    assert!(!f.cx.update(|_, cx| there.read(cx).is_dirty(cx)));
    // The hidden unsaved file still counts; the clean one was let go.
    let docs = f.docs.clone();
    f.cx.update(|_, cx| {
        let docs = docs.read(cx);
        assert_eq!(docs.dirty_paths(cx), [root.join("a.rs")]);
        assert_eq!(docs.dirty_roots(cx), [root.clone()].into());
        assert!(
            docs.get(&root.join("a.rs"))
                .unwrap()
                .read(cx)
                .editor()
                .is_some()
        );
        assert!(
            docs.get(&root.join("b.rs"))
                .unwrap()
                .read(cx)
                .editor()
                .is_none()
        );
    });
    f.select_worktree(&root);
    assert_eq!(f.tabs(), ["a.rs", "b.rs"]);
    assert_eq!(f.text("a.rs"), "one fn a() {}\n");
    assert_eq!(f.text("b.rs"), "fn b() {}\n");
    // Its undo came back with it.
    let doc = f.doc("a.rs");
    f.open("a.rs");
    f.cx.update(|window, cx| {
        let editor = doc.read(cx).editor().unwrap().clone();
        editor.update(cx, |e, cx| e.focus(window, cx));
    });
    f.cx.dispatch_action(gpui_component::input::Undo);
    f.park();
    assert_eq!(f.text("a.rs"), "fn a() {}\n");
}

#[gpui::test]
fn a_deleted_worktree_offers_no_save_and_creates_no_folder(cx: &mut TestAppContext) {
    let mut f = open(cx);
    let (root, other) = (f.root.clone(), f.other.clone());
    let a = f.open("a.rs");
    f.type_into("a.rs", 0, "x");
    f.select_worktree(&other);
    fs::remove_dir_all(&root).unwrap();
    f.source.change(f.cx, |list| {
        list.remove(0);
    });
    assert!(!f.save("../one/a.rs", true) || !root.exists());
    let docs = f.docs.clone();
    let saved =
        f.cx.update(|_, cx| docs.update(cx, |d, cx| d.save(&a, true, cx)));
    f.park();
    assert!(!f.cx.foreground_executor().block_test(saved));
    assert!(!root.exists());
    f.cx.update(|_, cx| {
        assert!(docs.read(cx).is_root_gone(&root));
        assert_eq!(docs.read(cx).dirty_paths(cx), std::slice::from_ref(&a));
    });
}

#[gpui::test]
fn save_all_saves_every_worktree_and_names_what_failed(cx: &mut TestAppContext) {
    let mut f = open(cx);
    let (root, other) = (f.root.clone(), f.other.clone());
    f.open("a.rs");
    f.open("b.rs");
    f.open("src/c.rs");
    f.type_into("a.rs", 0, "1");
    f.type_into("b.rs", 0, "2");
    fs::write(f.file("b.rs"), "theirs\n").unwrap();
    f.select_worktree(&other);
    f.open_path(&other.join("a.rs"));
    let there = f.doc_at(&other.join("a.rs"));
    f.cx.update(|window, cx| {
        let editor = there.read(cx).editor().unwrap().clone();
        editor.update(cx, |e, cx| e.replace("3", window, cx));
    });
    f.park();
    let docs = f.docs.clone();
    let all = f.cx.update(|_, cx| docs.update(cx, |d, cx| d.save_all(cx)));
    f.park();
    assert!(!f.cx.foreground_executor().block_test(all));
    assert_eq!(
        fs::read_to_string(root.join("a.rs")).unwrap(),
        "1fn a() {}\n"
    );
    assert_eq!(
        fs::read_to_string(other.join("a.rs")).unwrap(),
        "3fn a() {}\n"
    );
    assert_eq!(fs::read_to_string(root.join("b.rs")).unwrap(), "theirs\n");
    assert_eq!(f.toasts(), ["Couldn't save b.rs. It is still unsaved."]);
}

#[gpui::test]
fn edits_are_applied_as_one_undoable_step(cx: &mut TestAppContext) {
    let mut f = open(cx);
    let path = f.open("a.rs");
    let docs = f.docs.clone();
    f.cx.update(|window, cx| {
        docs.update(cx, |d, cx| {
            let edits = vec![(0..2, "pub fn".to_string()), (3..4, "(".to_string())];
            d.apply_edits(&path, edits, window, cx);
        });
    });
    f.park();
    assert_eq!(f.text("a.rs"), "pub fn (() {}\n");
    assert!(f.dirty("a.rs"));
    let doc = f.doc("a.rs");
    f.cx.update(|window, cx| {
        let editor = doc.read(cx).editor().unwrap().clone();
        editor.update(cx, |e, cx| e.focus(window, cx));
    });
    f.cx.dispatch_action(gpui_component::input::Undo);
    f.park();
    assert_eq!(f.text("a.rs"), "fn a() {}\n");
}

#[gpui::test]
fn suggestions_index_is_rebuilt_after_a_pause(cx: &mut TestAppContext) {
    let mut f = open(cx);
    f.open("a.rs");
    f.type_into("a.rs", 0, "zebra ");
    let doc = f.doc("a.rs");
    assert_eq!(f.cx.update(|_, cx| doc.read(cx).words.count("zebra")), 0);
    f.cx.executor().advance_clock(Duration::from_millis(400));
    f.park();
    assert_eq!(f.cx.update(|_, cx| doc.read(cx).words.count("zebra")), 1);
}

#[gpui::test]
fn renaming_onto_an_unsaved_deleted_file_keeps_its_text(cx: &mut TestAppContext) {
    let mut f = open(cx);
    let a = f.open("a.rs");
    let b = f.open("b.rs");
    f.type_into("a.rs", 0, "precious ");
    fs::remove_file(&a).unwrap();
    f.changed_on_disk(&["a.rs"]);
    fs::rename(&b, &a).unwrap();
    let docs = f.docs.clone();
    f.cx.update(|_, cx| docs.update(cx, |d, cx| d.renamed(&b, &a, cx)));
    f.park();
    assert_eq!(f.text("a.rs"), "precious fn a() {}\n");
    assert!(f.dirty("a.rs"));
}

#[gpui::test]
fn a_rename_seen_first_by_the_watcher_still_ends_as_a_rename(cx: &mut TestAppContext) {
    let mut f = open(cx);
    let a = f.open("a.rs");
    f.type_into("a.rs", 0, "x");
    let moved = f.file("z.rs");
    fs::rename(&a, &moved).unwrap();
    f.changed_on_disk(&["a.rs", "z.rs"]);
    assert_eq!(f.disk("a.rs"), DiskState::Deleted);
    let docs = f.docs.clone();
    f.cx.update(|_, cx| docs.update(cx, |d, cx| d.renamed(&a, &moved, cx)));
    f.park();
    assert_eq!(f.disk("z.rs"), DiskState::Same);
    assert!(f.save("z.rs", false));
}

#[gpui::test]
fn a_large_file_opens_without_colours_or_words(cx: &mut TestAppContext) {
    let mut f = open(cx);
    let line = "let zebra_crossing = 1;\n";
    fs::write(f.file("big.rs"), line.repeat(3 * 1024 * 1024 / line.len())).unwrap();
    f.open("big.rs");
    let doc = f.doc("big.rs");
    f.cx.update(|_, cx| {
        let doc = doc.read(cx);
        assert!(doc.large);
        assert_eq!(doc.words.count("zebra_crossing"), 0);
        let editor = doc.editor().unwrap().read(cx);
        assert_eq!(editor.language_name(), "text");
    });
}

#[gpui::test]
fn the_scroll_comes_back_with_the_file(cx: &mut TestAppContext) {
    let mut f = open(cx);
    let text: String = (0..500).map(|n| format!("line {n}\n")).collect();
    fs::write(f.file("long.rs"), &text).unwrap();
    f.open("long.rs");
    let doc = f.doc("long.rs");
    let editor = f.cx.update(|_, cx| doc.read(cx).editor().unwrap().clone());
    let offset = text.find("line 400").unwrap();
    f.cx.update(|_, cx| editor.update(cx, |e, cx| e.set_selected_range(offset..offset, cx)));
    f.park();
    let first = |f: &mut Fixture, name: &str| {
        let doc = f.doc(name);
        f.cx.update(|_, cx| {
            let editor = doc.read(cx).editor().unwrap().read(cx);
            f32::from(editor.scroll_offset().y)
        })
    };
    // Put the caret in the middle of the view, clear of its edges.
    f.cx.update(|_, cx| editor.update(cx, |e, cx| e.set_scroll_y_f64(-380.0 * 20.0, cx)));
    f.park();
    let before = first(&mut f, "long.rs");
    assert!(before < -1000.0, "{before}");
    f.close(Close::All);
    let docs = f.docs.clone();
    f.cx.update(|window, cx| {
        docs.update(cx, |d, cx| d.reopen_closed(window, cx));
    });
    f.laid_out();
    // Back to the same line, at its top.
    let after = first(&mut f, "long.rs");
    assert!((after - before).abs() < 24.0, "{after} {before}");
    f.close(Close::All);
    f.cx.update(|window, cx| {
        docs.update(cx, |d, cx| d.reopen_closed(window, cx));
    });
    f.laid_out();
    assert_eq!(first(&mut f, "long.rs"), after, "no drift");
}

#[gpui::test]
fn text_typed_while_the_close_dialog_saves_is_not_dropped(cx: &mut TestAppContext) {
    let mut f = open(cx);
    let a = f.open("a.rs");
    f.type_into("a.rs", 0, "x");
    let docs = f.docs.clone();
    let doc = f.doc_at(&a);
    f.cx.update(|window, cx| {
        docs.update(cx, |d, cx| {
            d.save_and_close(vec![a.clone()], vec![a.clone()], window, cx);
        });
        let editor = doc.read(cx).editor().unwrap().clone();
        editor.update(cx, |e, cx| e.replace("late", window, cx));
    });
    f.park();
    f.cx.update(|_, cx| {
        assert_eq!(docs.read(cx).dirty_paths(cx), std::slice::from_ref(&a));
    });
}

#[gpui::test]
fn undo_after_a_reload_keeps_the_files_line_endings(cx: &mut TestAppContext) {
    let mut f = open(cx);
    fs::write(f.file("a.rs"), "one\r\ntwo\r\n").unwrap();
    let a = f.open("a.rs");
    // A tool adds a line with a lone `\n`.
    fs::write(&a, "one\r\ntwo\r\nthree\n").unwrap();
    let docs = f.docs.clone();
    f.cx.update(|_, cx| docs.update(cx, |d, cx| d.reload(&a, cx)));
    f.park();
    let doc = f.doc_at(&a);
    f.cx.update(|window, cx| {
        let editor = doc.read(cx).editor().unwrap().clone();
        let focus = gpui::Focusable::focus_handle(editor.read(cx), cx);
        window.focus(&focus, cx);
        window.draw(cx).clear(cx);
    });
    f.cx.dispatch_action(gpui_component::input::Undo);
    f.park();
    assert!(f.save("a.rs", false));
    assert_eq!(fs::read(&a).unwrap(), b"one\r\ntwo\r\n");
}

#[gpui::test]
fn recent_files_are_latest_first_and_remembered(cx: &mut TestAppContext) {
    let mut f = open(cx);
    for name in ["a.rs", "b.rs", "a.rs"] {
        f.open(name);
    }
    let recent = |f: &mut Fixture| f.docs.read_with(f.cx, |d, _| d.recent().to_vec());
    assert_eq!(recent(&mut f), [f.file("a.rs"), f.file("b.rs")]);
    // A renamed file keeps its place, a deleted one leaves the list.
    let (from, to) = (f.file("b.rs"), f.file("d.rs"));
    fs::rename(&from, &to).unwrap();
    f.cx.update(|_, cx| f.docs.update(cx, |d, cx| d.renamed(&from, &to, cx)));
    f.park();
    assert_eq!(recent(&mut f), [f.file("a.rs"), to.clone()]);
    let a = f.file("a.rs");
    fs::remove_file(&a).unwrap();
    f.cx.update(|_, cx| f.docs.update(cx, |d, cx| d.removed(&a, cx)));
    f.park();
    assert_eq!(recent(&mut f), [to]);
    f.cx.update(|_, cx| f.docs.update(cx, |d, cx| d.remember_now(cx)));
    let memory = f.state.read_with(f.cx, |s, _| s.memory().cloned().unwrap());
    assert_eq!(memory.recent, [PathBuf::from("d.rs")]);
}

#[gpui::test]
fn opening_a_match_selects_it(cx: &mut TestAppContext) {
    let mut f = open(cx);
    let path = f.file("a.rs");
    for range in [3..4, 0..2] {
        let (docs, path) = (f.docs.clone(), path.clone());
        f.cx.update(|window, cx| {
            docs.update(cx, |d, cx| {
                d.open_selecting(path, range.clone(), true, window, cx)
            });
        });
        f.laid_out();
        let doc = f.doc("a.rs");
        let selected =
            f.cx.update(|_, cx| doc.read(cx).editor().unwrap().read(cx).selected_range());
        assert_eq!(selected, range);
    }
}

impl Fixture<'_> {
    fn select(&mut self, name: &str, range: std::ops::Range<usize>) {
        let doc = self.doc(name);
        self.cx.update(|_, cx| {
            let editor = doc.read(cx).editor().expect("not loaded").clone();
            editor.update(cx, |e, cx| e.set_selected_range(range, cx));
        });
        self.park();
    }

    /// The places marked as the same word as the selected one.
    fn similar(&mut self, name: &str) -> Vec<std::ops::Range<usize>> {
        let doc = self.doc(name);
        self.cx.update(|_, cx| {
            let doc = doc.read(cx);
            doc.marks.as_ref().map_or_else(Vec::new, |m| m.similar_ranges(cx))
        })
    }
}

#[gpui::test]
fn selecting_a_word_marks_its_other_places(cx: &mut TestAppContext) {
    let mut f = open(cx);
    let text = "let value = value_2 + value; // value\n";
    fs::write(f.file("a.rs"), text).unwrap();
    f.open("a.rs");
    f.laid_out();
    assert!(f.similar("a.rs").is_empty());
    f.select("a.rs", 4..9);
    assert_eq!(f.similar("a.rs"), [22..27, 32..37]);
    for range in [4..7, 4..4] {
        f.select("a.rs", range);
        assert!(f.similar("a.rs").is_empty());
    }
    // Typing changes the text under the same kind of selection.
    f.select("a.rs", 4..9);
    f.type_into("a.rs", 22, "new_");
    assert!(f.similar("a.rs").is_empty());
    f.select("a.rs", 4..9);
    assert_eq!(f.similar("a.rs").as_slice(), std::slice::from_ref(&(36..41)));
}

#[gpui::test]
fn every_edit_is_told(cx: &mut TestAppContext) {
    let mut f = open(cx);
    let path = f.open("a.rs");
    f.events.borrow_mut().clear();
    f.type_into("a.rs", 0, "x");
    f.park();
    f.type_into("a.rs", 0, "y");
    f.park();
    let edited = f
        .events
        .borrow()
        .iter()
        .filter(|e| matches!(e, DocumentsEvent::Edited(p) if *p == path))
        .count();
    assert_eq!(edited, 2);
}

#[gpui::test]
fn save_anyway_never_replaces_a_file_made_again(cx: &mut TestAppContext) {
    let mut f = open(cx);
    let path = f.open("a.rs");
    f.type_into("a.rs", 0, "mine ");
    fs::remove_file(&path).unwrap();
    f.changed_on_disk(&["a.rs"]);
    assert_eq!(f.disk("a.rs"), DiskState::Deleted);
    // Made again, and not yet heard of.
    fs::write(&path, "theirs\n").unwrap();
    assert!(!f.save("a.rs", true));
    assert_eq!(fs::read_to_string(&path).unwrap(), "theirs\n");
    assert_eq!(f.disk("a.rs"), DiskState::Changed);
    // Now it has been told, so it may be written over.
    assert!(f.save("a.rs", true));
    assert_eq!(fs::read_to_string(&path).unwrap(), "mine fn a() {}\n");
}

#[gpui::test]
fn overwrite_never_replaces_a_second_change(cx: &mut TestAppContext) {
    let mut f = open(cx);
    let path = f.open("a.rs");
    f.type_into("a.rs", 0, "mine ");
    fs::write(&path, "first\n").unwrap();
    f.changed_on_disk(&["a.rs"]);
    fs::write(&path, "second\n").unwrap();
    assert!(!f.save("a.rs", true));
    assert_eq!(fs::read_to_string(&path).unwrap(), "second\n");
}

#[gpui::test]
fn a_file_grown_large_loses_its_colours(cx: &mut TestAppContext) {
    let mut f = open(cx);
    let path = f.open("a.rs");
    let line = "x".repeat(1024) + "\n";
    let large = "fn a() {}\n".to_string() + &line.repeat(3 * 1024);
    fs::write(&path, &large).unwrap();
    f.changed_on_disk(&["a.rs"]);
    f.park();
    assert_eq!(f.text("a.rs").len(), large.len());
    let doc = f.doc("a.rs");
    assert!(f.cx.update(|_, cx| doc.read(cx).large));
}

#[gpui::test]
fn a_file_unreadable_for_a_moment_comes_back(cx: &mut TestAppContext) {
    let mut f = open(cx);
    let path = f.open("a.rs");
    fs::write(&path, [0xff, 0xfe, 0x00]).unwrap();
    f.changed_on_disk(&["a.rs"]);
    fs::write(&path, "fn back() {}\n").unwrap();
    f.changed_on_disk(&["a.rs"]);
    assert_eq!(f.text("a.rs"), "fn back() {}\n");
}

#[gpui::test]
fn a_reload_asked_for_during_a_save_shows_what_was_saved(cx: &mut TestAppContext) {
    let mut f = open(cx);
    let path = f.open("a.rs");
    f.type_into("a.rs", 0, "mine ");
    fs::write(&path, "theirs\n").unwrap();
    f.changed_on_disk(&["a.rs"]);
    let docs = f.docs.clone();
    f.cx.update(|_, cx| {
        docs.update(cx, |d, cx| {
            d.save(&path, true, cx).detach();
            d.reload(&path, cx);
        });
    });
    f.park();
    assert_eq!(f.text("a.rs"), fs::read_to_string(&path).unwrap());
}

#[gpui::test]
fn remembered_paths_outside_the_worktree_are_not_opened(cx: &mut TestAppContext) {
    let mut again = cx.clone();
    let mut f = open(cx);
    f.open("a.rs");
    let outside = f.dir.path().join("outside.txt");
    fs::write(&outside, "secret").unwrap();
    let root = f.root.clone();
    f.cx.update(|_, cx| {
        f.state.update(cx, |state, cx| {
            state.remember_at(
                &root,
                |memory| {
                    for path in [PathBuf::from("../outside.txt"), outside.clone(), "".into()] {
                        memory.open.push(trlui_code::store::OpenFile {
                            path,
                            ..Default::default()
                        });
                    }
                },
                cx,
            );
        });
    });
    f.park();
    let (source, paths, root, other) = (
        f.source.clone(),
        f.paths.clone(),
        f.root.clone(),
        f.other.clone(),
    );
    let state = f.state.clone();
    f.cx.update(|_, cx| state.update(cx, |s, _| s.flush_sync()));
    let dir = f.dir;
    let mut f = start(&mut again, source, paths, root, other, dir);
    assert_eq!(f.tabs(), ["a.rs"]);
}

#[gpui::test]
fn the_same_file_of_two_worktrees_saves_each_its_own_text(cx: &mut TestAppContext) {
    let mut f = open(cx);
    let (root, other) = (f.root.clone(), f.other.clone());
    f.open("a.rs");
    f.type_into("a.rs", 0, "1");
    f.select_worktree(&other);
    f.open_path(&other.join("a.rs"));
    let docs = f.docs.clone();
    let doc = f.doc_at(&other.join("a.rs"));
    f.cx.update(|window, cx| {
        let editor = doc.read(cx).editor().unwrap().clone();
        editor.update(cx, |e, cx| e.replace("2", window, cx));
    });
    f.park();
    let saved = f.cx.update(|_, cx| docs.update(cx, |d, cx| d.save_all(cx)));
    f.park();
    assert!(f.cx.foreground_executor().block_test(saved));
    let read = |root: &Path| fs::read_to_string(root.join("a.rs")).unwrap();
    assert_eq!(read(&root), "1fn a() {}\n");
    assert_eq!(read(&other), "2fn a() {}\n");
}

#[gpui::test]
fn a_hidden_worktree_that_is_deleted_does_not_come_back(cx: &mut TestAppContext) {
    let mut f = open(cx);
    let (root, other) = (f.root.clone(), f.other.clone());
    f.select_worktree(&other);
    f.open_path(&other.join("src/c.rs"));
    let docs = f.docs.clone();
    let doc = f.doc_at(&other.join("src/c.rs"));
    f.cx.update(|window, cx| {
        let editor = doc.read(cx).editor().unwrap().clone();
        editor.update(cx, |e, cx| e.replace("x", window, cx));
    });
    f.park();
    f.select_worktree(&root);
    fs::remove_dir_all(&other).unwrap();
    let saved = f.cx.update(|_, cx| docs.update(cx, |d, cx| d.save_all(cx)));
    f.park();
    assert!(!f.cx.foreground_executor().block_test(saved));
    assert!(!other.exists());
    let unsaved = f.cx.update(|_, cx| docs.read(cx).dirty_paths(cx).len());
    assert_eq!(unsaved, 1);
}
