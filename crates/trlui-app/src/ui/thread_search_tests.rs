//! Searching all threads, from the sidebar to the match on screen.

use std::time::Duration;

use chrono::Utc;
use gpui::{AppContext as _, Entity, Modifiers, TestAppContext, VisualTestContext};
use trlui_core::TrluiPaths;
use trlui_core::config::{Config, Project, Session, Worktree};
use trlui_core::ids::{ProjectId, SessionId, WorktreeId};
use trlui_core::transcript::{TranscriptRecord, TranscriptWriter};

use crate::state::{ActiveView, AppState};
use crate::ui::workspace::WorkspaceView;

fn session(title: &str, archived: bool) -> Session {
    let mut s = crate::state::registry::new_empty_session(Utc::now());
    s.title = title.into();
    s.archived = archived;
    s
}

fn write(paths: &TrluiPaths, id: &SessionId, records: Vec<TranscriptRecord>) {
    let mut writer = TranscriptWriter::open(paths.session_transcript_path(id)).unwrap();
    records.into_iter().for_each(|r| writer.append(r).unwrap());
}

fn user(text: &str) -> TranscriptRecord {
    TranscriptRecord::User { text: text.into() }
}

fn reply(id: usize, text: &str) -> TranscriptRecord {
    TranscriptRecord::Assistant {
        message_id: format!("m{id}"),
        text: text.into(),
        parent_tool_use_id: None,
    }
}

/// Enough turns that only a few fit on screen, `needle` in the one at `at`.
fn long(needle: &str, at: usize) -> Vec<TranscriptRecord> {
    (0..40)
        .flat_map(|n| {
            let text = if n == at {
                format!("Line one.\n\nHere is the **{needle}** you asked about.\n\nLast line.")
            } else {
                format!("Reply number {n}.\n\nWith a second paragraph.")
            };
            [user(&format!("question {n}")), reply(n, &text)]
        })
        .collect()
}

struct Fixture<'a> {
    state: Entity<AppState>,
    view: Entity<WorkspaceView>,
    cx: &'a mut VisualTestContext,
    ids: Vec<SessionId>,
    _dir: tempfile::TempDir,
}

fn open<'a>(cx: &'a mut TestAppContext) -> Fixture<'a> {
    cx.executor().allow_parking();
    let dir = tempfile::tempdir().unwrap();
    let paths = TrluiPaths::from_base(dir.path().join(".trlui"));
    let sessions = vec![session("Current work", false), session("Old Webhook hunt", true)];
    let ids: Vec<SessionId> = sessions.iter().map(|s| s.id.clone()).collect();
    write(&paths, &ids[0], long("retry budget", 17));
    write(&paths, &ids[1], vec![user("why does the webhook time out"), reply(0, "The connection is slow.")]);
    let worktree = Worktree {
        id: WorktreeId::new(),
        path: dir.path().to_path_buf(),
        is_main: true,
        created_by_trlui: false,
        owns_branch: false,
        show_archived: false,
        collapsed: false,
        sessions,
    };
    let config = Config {
        projects: vec![Project {
            id: ProjectId::new(),
            name: "shop".into(),
            root_path: dir.path().to_path_buf(),
            base_remote: None,
            default_branch: None,
            worktrees: vec![worktree],
            last_settings: Default::default(),
        }],
        ..Config::default()
    };
    cx.update(|cx| {
        gpui_component::init(cx);
        cx.set_reduce_motion(true);
        crate::ui::sidebar::bind_keys(cx);
        crate::ui::sidebar::search::bind_keys(cx);
    });
    let state = cx.new(|cx| AppState::new(paths, config, cx));
    let mut view = None;
    let (_, cx) = cx.add_window_view(|window, cx| {
        let workspace = cx.new(|cx| WorkspaceView::new(state.clone(), window, cx));
        view = Some(workspace.clone());
        gpui_component::Root::new(workspace, window, cx)
    });
    let mut f = Fixture { state, view: view.unwrap(), cx, ids, _dir: dir };
    f.settle();
    f
}

impl Fixture<'_> {
    /// Let background reads, the debounce and a few frames pass.
    fn settle(&mut self) {
        for _ in 0..30 {
            self.cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(2));
            self.cx.executor().advance_clock(Duration::from_millis(20));
            self.cx.update(|window, cx| window.draw(cx).clear(cx));
        }
    }

    fn click(&mut self, selector: &str) {
        let selector: &'static str = Box::leak(selector.to_string().into_boxed_str());
        let at = self.cx.debug_bounds(selector).unwrap_or_else(|| panic!("no {selector}")).center();
        self.cx.simulate_click(at, Modifiers::default());
        self.settle();
    }

    fn shows(&mut self, selector: &str) -> bool {
        self.cx.debug_bounds(Box::leak(selector.to_string().into_boxed_str())).is_some()
    }

    fn keys(&mut self, keys: &str) {
        self.cx.simulate_keystrokes(keys);
        self.settle();
    }

    fn search(&mut self, text: &str) {
        self.click("thread-search-open");
        self.cx.simulate_input(text);
        self.settle();
    }

    fn selected(&mut self) -> Option<SessionId> {
        self.state.read_with(self.cx, |s, _| match s.active_view() {
            ActiveView::Session(id) => Some(id.clone()),
            _ => None,
        })
    }

    /// The marked pieces of the open thread, and how far the match is from
    /// the middle of the transcript.
    fn found(&mut self, thread: usize) -> Option<(Vec<String>, f32)> {
        let id = self.ids[thread].clone();
        let chat = self.view.read_with(self.cx, |v, _| v.chat(&id))?;
        chat.read_with(self.cx, |c, cx| c.found(cx))
    }
}

#[gpui::test]
fn a_result_opens_its_thread_with_the_match_in_the_middle(cx: &mut TestAppContext) {
    let mut f = open(cx);
    f.search("retry budgte");
    assert!(f.shows("thread-search-hit-0"), "no result for a typo");
    f.click("thread-search-hit-0");
    assert_eq!(f.selected(), Some(f.ids[0].clone()));
    let (marked, off_centre) = f.found(0).expect("nothing marked");
    assert_eq!(marked, ["retry", "budget"]);
    assert!(off_centre.abs() < 60.0, "{off_centre} px from the middle");
}

#[gpui::test]
fn archived_threads_are_searched_and_the_keys_work(cx: &mut TestAppContext) {
    let mut f = open(cx);
    f.search("webhook");
    assert!(f.shows("thread-search-thread-0"));
    // The thread's row, then the prompt's.
    f.keys("down enter");
    assert_eq!(f.selected(), Some(f.ids[1].clone()));
    assert_eq!(f.found(1).unwrap().0, ["webhook"]);
}

#[gpui::test]
fn the_mark_goes_with_the_search(cx: &mut TestAppContext) {
    let mut f = open(cx);
    f.search("webhook");
    f.keys("enter");
    f.keys("down enter");
    assert!(f.found(1).is_some());
    f.keys("escape");
    assert!(!f.shows("thread-search"), "the tree is back");
    assert_eq!(f.found(1), None);
}

#[gpui::test]
fn switches_and_errors(cx: &mut TestAppContext) {
    let mut f = open(cx);
    f.search("Webhook");
    f.click("thread-search-case");
    assert!(!f.shows("thread-search-hit-0"), "only the title has the capital");
    assert!(f.shows("thread-search-thread-0"));
    f.click("thread-search-regex");
    f.cx.simulate_input("(");
    f.settle();
    assert!(!f.shows("thread-search-thread-0"));
    assert!(f.shows("thread-search-error"));
}
