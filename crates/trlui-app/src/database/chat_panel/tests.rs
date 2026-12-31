use std::time::{Duration, Instant};

use gpui::{Focusable as _, TestAppContext};

use crate::database::session::Activity;
use crate::database::view::tests::{Fixture, connected, open};

impl Fixture<'_> {
    fn type_question(&mut self, text: &str) {
        self.click("db-chat-composer");
        self.cx.simulate_input(text);
        self.draw();
    }

    fn typed(&mut self) -> String {
        let input = self.view.read_with(self.cx, |v, _| v.chat.input.clone());
        input.read_with(self.cx, |i, _| i.value().to_string())
    }

    /// Wait until `count` prompts have arrived and been answered.
    fn answered(&mut self, count: usize) -> Vec<String> {
        let started = Instant::now();
        loop {
            self.draw();
            let received = self.claude.received();
            let busy = self.db.update(self.cx, |db, cx| db.answering(cx));
            if received.len() >= count && busy == 0 {
                return received;
            }
            assert!(started.elapsed() < Duration::from_secs(20), "no answer");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn has(&mut self, selector: &'static str) -> bool {
        self.draw();
        self.cx.debug_bounds(selector).is_some()
    }

    /// Select `range` in the query editor.
    fn mark(&mut self, range: std::ops::Range<usize>) {
        let tab = self.tab();
        let view = self.view.clone();
        self.cx.update(|window, cx| {
            let editor = view.read(cx).editors[&tab].read(cx).state().clone();
            editor.update(cx, |e, cx| {
                e.set_selected_range(range, cx);
                window.focus(&e.focus_handle(cx), cx);
            });
        });
        self.draw();
    }
}

const QUERY: &str = "select 1;\nselect total\nfrom orders";

#[gpui::test]
fn a_question_is_answered_in_the_panel(cx: &mut TestAppContext) {
    let mut f = open(cx, QUERY);
    f.shown();
    f.wait(connected);
    assert!(f.has("db-chat"));
    f.type_question("why is it slow?");
    f.cx.simulate_keystrokes("enter");
    let received = f.answered(1);
    assert!(received[0].starts_with("why is it slow?"), "{}", received[0]);
    assert!(received[0].contains("<query_tab>\nselect 1;"), "{}", received[0]);
    assert!(!received[0].contains("<marked>"));
    assert_eq!(f.typed(), "", "the composer is emptied");
    assert!(f.has("db-chat-reply"), "the answer is shown");
    assert!(f.has("db-chat-question"));
}

#[gpui::test]
fn marked_text_goes_with_the_question_until_unmarked(cx: &mut TestAppContext) {
    let mut f = open(cx, QUERY);
    f.shown();
    f.wait(connected);
    assert!(!f.has("db-chat-marked"));
    f.mark(10..22);
    assert!(f.has("db-chat-marked"));
    f.type_question("explain this");
    f.cx.simulate_keystrokes("enter");
    let received = f.answered(1);
    assert!(received[0].contains("<marked>\nselect total\n</marked>"), "{}", received[0]);

    f.click("db-chat-unmark");
    assert!(!f.has("db-chat-marked"));
    f.type_question("and now?");
    f.cx.simulate_keystrokes("enter");
    let received = f.answered(2);
    assert!(!received[1].contains("<marked>"), "{}", received[1]);
}

#[gpui::test]
fn a_failed_query_is_told(cx: &mut TestAppContext) {
    let mut f = open(cx, "select nothing_here");
    f.shown();
    f.wait(connected);
    let view = f.view.clone();
    f.cx.update(|window, cx| view.update(cx, |v, cx| v.run(window, cx)));
    f.wait(|s| s.last().is_some());
    f.type_question("fix it");
    f.cx.simulate_keystrokes("enter");
    let received = f.answered(1);
    assert!(received[0].contains("<last_error>\nselect nothing_here"), "{}", received[0]);
}

#[gpui::test]
fn no_key_in_the_composer_runs_a_query(cx: &mut TestAppContext) {
    let mut f = open(cx, "select 1");
    f.shown();
    f.wait(connected);
    f.type_question("hello");
    f.cx.simulate_keystrokes("shift-enter");
    f.cx.simulate_input("again");
    assert_eq!(f.typed(), "hello\nagain");
    let run = if cfg!(target_os = "macos") { "cmd-enter" } else { "ctrl-enter" };
    f.cx.simulate_keystrokes(run);
    f.draw();
    let session = f.session();
    session.read_with(f.cx, |s, _| {
        assert!(matches!(s.activity(), Activity::Idle));
        assert!(s.last().is_none(), "the query ran");
    });
}

#[gpui::test]
fn the_panel_hides_and_comes_back(cx: &mut TestAppContext) {
    let mut f = open(cx, "");
    assert!(f.has("db-chat"));
    assert!(!f.has("db-chat-show"));
    f.click("db-chat-hide");
    assert!(!f.has("db-chat"));
    f.db.read_with(f.cx, |db, _| assert!(!db.ui().chat_open));
    f.click("db-chat-show");
    assert!(f.has("db-chat"));
}

#[gpui::test]
fn a_new_chat_starts_empty(cx: &mut TestAppContext) {
    let mut f = open(cx, "");
    f.shown();
    f.wait(connected);
    f.type_question("first");
    f.cx.simulate_keystrokes("enter");
    f.answered(1);
    assert!(f.has("db-chat-question"));
    f.click("db-chat-new");
    assert!(!f.has("db-chat-question"));
    assert!(f.has("db-chat-empty"));
    assert!(f.has("db-chat-history"));
}

#[gpui::test]
fn without_claude_the_panel_says_why(cx: &mut TestAppContext) {
    let mut f = open(cx, "");
    *f.claude.access.borrow_mut() = Err("claude was not found".into());
    assert!(f.has("db-chat-unavailable"));
    f.type_question("hello");
    f.cx.simulate_keystrokes("enter");
    f.draw();
    assert!(f.claude.started().is_empty());
}
