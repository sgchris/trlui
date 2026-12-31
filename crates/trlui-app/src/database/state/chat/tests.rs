use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{Entity, TestAppContext};
use trlui_core::TrluiPaths;
use trlui_core::ids::{ConnectionId, SessionId};
use trlui_db::chats::{self, ChatsLoad};

use super::*;
use crate::agent::session_model::Item;
use crate::database::test_support::{FakeClaude, sqlite};
use crate::theme::Status;

struct Fixture<'a> {
    db: Entity<DbState>,
    claude: Rc<FakeClaude>,
    connection: ConnectionId,
    paths: TrluiPaths,
    cx: &'a mut TestAppContext,
    _dir: tempfile::TempDir,
}

fn fixture(cx: &mut TestAppContext) -> Fixture<'_> {
    cx.executor().allow_parking();
    let dir = tempfile::tempdir().unwrap();
    let paths = TrluiPaths::from_base(dir.path().join(".trlui"));
    let claude = FakeClaude::new(dir.path());
    let db = cx.new(|cx| DbState::new(paths.clone(), cx));
    let config = sqlite("shop", dir.path().join("shop.db"));
    let connection = config.id.clone();
    db.update(cx, |db, cx| db.save_connection(config, cx));
    Fixture { db, claude, connection, paths, cx, _dir: dir }
}

impl Fixture<'_> {
    fn current(&mut self) -> SessionId {
        let connection = self.connection.clone();
        self.db.update(self.cx, |db, _| db.current_chat(&connection).unwrap().id)
    }

    fn wait(&mut self, what: &str, done: impl Fn(&mut Self) -> bool) {
        let started = Instant::now();
        loop {
            self.cx.run_until_parked();
            if done(self) {
                return;
            }
            assert!(started.elapsed() < Duration::from_secs(20), "{what} timed out");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn status(&mut self, id: &SessionId) -> Status {
        let agent = self.db.update(self.cx, |db, cx| db.agent(id, cx).unwrap());
        agent.read_with(self.cx, |a, _| a.status())
    }

    fn items(&mut self, id: &SessionId) -> Vec<Item> {
        let agent = self.db.update(self.cx, |db, cx| db.agent(id, cx).unwrap());
        agent.read_with(self.cx, |a, _| a.model().items.clone())
    }

    fn send(&mut self, ask: Ask) -> bool {
        let id = self.current();
        let claude = self.claude.clone();
        let access = claude.access.borrow().clone().unwrap();
        self.db.update(self.cx, |db, cx| {
            db.agent(&id, cx);
            db.ask(&id, ask, access, &[], cx)
        })
    }

    /// Ask, and wait for the answer to end.
    fn ask(&mut self, ask: Ask) -> SessionId {
        let id = self.current();
        assert!(self.send(ask), "not sent");
        let answered = id.clone();
        self.wait("an answer", move |f| {
            assert!(f.status(&answered) != Status::Error, "{:?}", f.items(&answered));
            f.status(&answered) == Status::Idle
        });
        id
    }
}

fn question(text: &str) -> Ask {
    Ask {
        question: text.into(),
        query: "select total from orders".into(),
        schema: Some("orders(total numeric)\n".into()),
        ..Ask::default()
    }
}

#[gpui::test]
fn a_question_goes_with_its_context_and_is_kept_without_it(cx: &mut TestAppContext) {
    let mut f = fixture(cx);
    let id = f.ask(Ask { marked: Some("total".into()), ..question("what is this column?") });

    let sent = f.claude.received();
    assert!(sent[0].starts_with("what is this column?"), "{}", sent[0]);
    assert!(sent[0].contains("<schema>\norders(total numeric)"), "{}", sent[0]);
    assert!(sent[0].contains("<query_tab>\nselect total from orders"), "{}", sent[0]);

    let items = f.items(&id);
    assert!(
        matches!(&items[0], Item::User { text } if text == "what is this column?\n\n```sql\ntotal\n```"),
        "{items:?}"
    );
    assert!(items.iter().any(|i| matches!(i, Item::Assistant { text, .. } if text == "hi")));

    // It can only talk.
    let args = &f.claude.started()[0];
    for flag in [
        "--permission-mode dontAsk",
        "--tools  --safe-mode",
        "--strict-mcp-config",
        "--system-prompt You help with SQLite",
    ] {
        assert!(args.contains(flag), "{flag}: {args}");
    }

    let connection = f.connection.clone();
    let recent = f.db.read_with(f.cx, |db, _| db.recent_chats(&connection));
    assert_eq!(recent.len(), 1);
    assert_eq!(recent[0].id, id);
    assert_eq!(recent[0].title, "what is this column?");
    assert!(recent[0].started);
}

#[gpui::test]
fn the_schema_is_sent_again_only_when_it_changes(cx: &mut TestAppContext) {
    let mut f = fixture(cx);
    f.ask(question("one"));
    f.ask(question("two"));
    f.ask(Ask { schema: Some("orders(total numeric, at text)\n".into()), ..question("three") });
    f.ask(Ask { schema: None, ..question("four") });
    let sent = f.claude.received();
    let had: Vec<bool> = sent.iter().map(|s| s.contains("<schema>")).collect();
    assert_eq!(had, [true, false, true, false], "{sent:?}");
}

#[gpui::test]
fn a_new_chat_leaves_nothing_until_it_is_used(cx: &mut TestAppContext) {
    let mut f = fixture(cx);
    let first = f.ask(question("first"));
    let connection = f.connection.clone();
    f.db.update(f.cx, |db, cx| db.new_chat(&connection, cx));
    let draft = f.current();
    assert_ne!(draft, first);
    f.db.update(f.cx, |db, cx| {
        db.agent(&draft, cx);
        db.new_chat(&connection, cx);
    });
    assert_eq!(f.current(), draft, "an unused chat is new enough");
    assert_eq!(f.db.read_with(f.cx, |db, _| db.recent_chats(&connection).len()), 1);
    assert!(!f.paths.db_chat_transcript_path(&draft).exists());

    f.db.update(f.cx, |db, cx| db.choose_chat(&connection, &first, cx));
    assert_eq!(f.current(), first);
}

#[gpui::test]
fn chats_are_saved_and_go_with_their_connection(cx: &mut TestAppContext) {
    let mut f = fixture(cx);
    let id = f.ask(question("kept"));
    f.db.update(f.cx, |db, _| db.flush_sync());
    let ChatsLoad::Loaded(saved) = chats::load(&f.paths).unwrap() else {
        panic!("not loaded");
    };
    assert_eq!(saved.get(&id).unwrap().title, "kept");
    let transcript = f.paths.db_chat_transcript_path(&id);
    assert!(transcript.exists());

    let connection = f.connection.clone();
    f.db.update(f.cx, |db, cx| db.delete_connection(&connection, cx));
    let gone = transcript.clone();
    f.wait("the transcript to go", move |_| !gone.exists());
    f.db.update(f.cx, |db, _| db.flush_sync());
    let ChatsLoad::Loaded(saved) = chats::load(&f.paths).unwrap() else {
        panic!("not loaded");
    };
    assert!(saved.chats.is_empty());
}

#[gpui::test]
fn an_answer_being_written_is_counted_and_stopped_on_quit(cx: &mut TestAppContext) {
    let mut f = fixture(cx);
    assert!(f.send(question("slow")));
    let id = f.current();
    let started = id.clone();
    f.wait("the answer to start", move |f| {
        f.items(&started)
            .iter()
            .any(|i| matches!(i, Item::Assistant { .. }))
    });
    assert!(!f.send(question("again")), "one answer at a time");
    assert_eq!(f.db.update(f.cx, |db, cx| db.answering(cx)), 1);

    f.db.update(f.cx, |db, cx| db.shutdown(cx)).detach();
    let stopped = id.clone();
    f.wait("shutdown", move |f| f.status(&stopped) == Status::Idle);
    assert_eq!(f.db.update(f.cx, |db, cx| db.answering(cx)), 0);
}
