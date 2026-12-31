use std::sync::atomic::AtomicBool;

use chrono::{Duration, Utc};
use serde_json::json;

use super::*;
use crate::transcript::{TranscriptRecord, TranscriptWriter};

fn query(text: &str) -> Query {
    Query { text: text.into(), ..Query::default() }
}

fn matcher(query: Query) -> Matcher {
    Matcher::new(&query).unwrap()
}

/// The matched pieces of `text`.
fn marked(query: Query, text: &str) -> Option<(Rank, Vec<String>)> {
    let found = matcher(query).find(text)?;
    Some((found.rank, found.ranges.into_iter().map(|r| text[r].to_string()).collect()))
}

fn words(list: &[&str]) -> Vec<String> {
    list.iter().map(|w| w.to_string()).collect()
}

#[test]
fn the_phrase_as_typed_comes_first() {
    let found = marked(query("the timeout"), "Then The Timeout hit");
    assert_eq!(found, Some((Rank::Phrase, words(&["The Timeout"]))));
}

#[test]
fn every_word_in_any_order() {
    let text = "the timeout of the connection";
    let found = marked(query("connection timeout"), text);
    assert_eq!(found, Some((Rank::Words, words(&["timeout", "connection"]))));
    assert_eq!(marked(query("connection refused"), text), None);
}

#[test]
fn one_typo_is_forgiven_in_words_of_four_letters() {
    let text = "the connection hit a timeout";
    for typed in ["conection", "connnection", "connectoin", "connectiom", "timeot"] {
        let found = marked(query(typed), text).unwrap_or_else(|| panic!("{typed}"));
        assert_eq!(found.0, Rank::Typos, "{typed}");
    }
    assert_eq!(marked(query("conection timeot"), text).unwrap().1, words(&["connection", "timeout"]));
    // Two typos, or a short word, are not.
    assert_eq!(marked(query("conectoin"), text), None);
    assert_eq!(marked(query("hot"), text), None);
}

#[test]
fn a_typo_in_the_start_of_a_longer_word_needs_six_letters() {
    assert_eq!(marked(query("conect"), "connections"), Some((Rank::Typos, words(&["connect"]))));
    assert_eq!(marked(query("test"), "a texture"), None);
}

#[test]
fn case_and_whole_word() {
    let case = Query { case: true, ..query("Timeout") };
    assert_eq!(marked(case.clone(), "a timeout"), None);
    assert!(marked(case, "a Timeout").is_some());
    let word = Query { word: true, ..query("time") };
    assert_eq!(marked(word.clone(), "a timeout"), None);
    assert!(marked(word, "in time.").is_some());
    let word = Query { word: true, ..query("timeot") };
    assert_eq!(marked(word, "a timeout"), None, "no typos with whole word");
}

#[test]
fn a_regular_expression_is_one_pattern() {
    let regex = Query { regex: true, ..query(r"time\w+ \d+") };
    let found = marked(regex, "Timeout 30, timers 5");
    assert_eq!(found, Some((Rank::Phrase, words(&["Timeout 30", "timers 5"]))));
    assert!(Matcher::new(&Query { regex: true, ..query("(") }).is_err());
    assert!(Matcher::new(&query("   ")).is_err());
}

#[test]
fn text_beyond_ascii() {
    assert_eq!(marked(query("שלום"), "אמרתי שלום לך").unwrap().1, words(&["שלום"]));
    assert_eq!(marked(query("éclar"), "Un Éclair").unwrap(), (Rank::Typos, words(&["Éclair"])));
}

#[test]
fn overlapping_words_are_marked_once() {
    let found = marked(query("connect connection"), "a connection");
    assert_eq!(found.unwrap().1, words(&["connection"]));
}

fn record(record: TranscriptRecord) -> TimedRecord {
    TimedRecord::now(record)
}

fn user(text: &str) -> TimedRecord {
    record(TranscriptRecord::User { text: text.into() })
}

fn assistant(id: &str, text: &str, parent: Option<&str>) -> TimedRecord {
    record(TranscriptRecord::Assistant {
        message_id: id.into(),
        text: text.into(),
        parent_tool_use_id: parent.map(Into::into),
    })
}

#[test]
fn messages_are_the_rows_of_the_chat() {
    let records = [
        user("first"),
        assistant("m1", "one", None),
        record(TranscriptRecord::ToolUse {
            id: "t1".into(),
            name: "Task".into(),
            input: json!({}),
            parent_tool_use_id: None,
        }),
        record(TranscriptRecord::tool_result("t1", "output".into(), false)),
        // Inside the Task card, so not a row of its own.
        assistant("sub", "nested", Some("t1")),
        assistant("m1", "", None),
        assistant("m1", "two", None),
        user("second"),
        assistant("m2", "", None),
    ];
    assert_eq!(
        messages(&records),
        [
            Message { at: At::User(0), text: "first".into() },
            Message { at: At::Assistant("m1".into()), text: "one\n\ntwo".into() },
            Message { at: At::User(1), text: "second".into() },
        ]
    );
}

fn thread(title: &str, age: i64, texts: &[&str]) -> Thread {
    let messages = texts
        .iter()
        .enumerate()
        .map(|(n, text)| Message { at: At::User(n), text: text.to_string() })
        .collect();
    Thread { id: SessionId::new(), title: title.into(), updated_at: Utc::now() - Duration::hours(age), messages }
}

#[test]
fn threads_by_rank_then_newest() {
    let threads = [
        thread("typo", 0, &["the conection dropped"]),
        thread("old", 5, &["connection dropped"]),
        thread("new", 1, &["nothing", "connection dropped"]),
        thread("apart", 0, &["dropped the connection"]),
        thread("none", 0, &["hello"]),
    ];
    let found = search(&threads, &matcher(query("connection dropped")), &AtomicBool::new(false)).unwrap();
    let order: Vec<&SessionId> = found.iter().map(|t| &t.id).collect();
    let expected = [&threads[2].id, &threads[1].id, &threads[3].id, &threads[0].id];
    assert_eq!(order, expected);
    assert_eq!(found[0].hits[0].at, At::User(1));
}

#[test]
fn a_title_is_a_hit_of_its_own() {
    let threads = [thread("Fix the Webhook", 0, &["nothing here"])];
    let found = search(&threads, &matcher(query("webhook")), &AtomicBool::new(false)).unwrap();
    assert_eq!(found[0].hits, [Hit { at: At::Title, snippet: "Fix the Webhook".into(), ranges: vec![8..15] }]);
}

#[test]
fn a_snippet_is_the_line_around_the_match() {
    let long = format!("first line\n   {}needle and {}\nlast", "a ".repeat(200), "b ".repeat(300));
    let threads = [thread("t", 0, &[&long])];
    let found = search(&threads, &matcher(query("needle")), &AtomicBool::new(false)).unwrap();
    let hit = &found[0].hits[0];
    assert!(hit.snippet.starts_with('…') && hit.snippet.chars().count() <= 302, "{}", hit.snippet);
    assert!(!hit.snippet.contains('\n'));
    assert_eq!(&hit.snippet[hit.ranges[0].clone()], "needle");
}

#[test]
fn a_thread_lists_only_so_many() {
    let texts = vec!["match"; HITS_PER_THREAD + 3];
    let threads = [thread("t", 0, &texts)];
    let found = search(&threads, &matcher(query("match")), &AtomicBool::new(false)).unwrap();
    assert_eq!((found[0].hits.len(), found[0].more), (HITS_PER_THREAD, 3));
}

#[test]
fn a_cancelled_search_finds_nothing() {
    let threads = [thread("t", 0, &["x"])];
    assert_eq!(search(&threads, &matcher(query("x")), &AtomicBool::new(true)), None);
}

#[test]
fn a_transcript_is_read_again_only_when_it_grew() {
    let dir = tempfile::tempdir().unwrap();
    let (id, path) = (SessionId::new(), dir.path().join("s.jsonl"));
    let mut cache = Cache::default();
    assert!(cache.messages(&id, &path).is_empty(), "no file yet");

    let mut writer = TranscriptWriter::open(&path).unwrap();
    writer.append(TranscriptRecord::User { text: "one".into() }).unwrap();
    let first = cache.messages(&id, &path);
    assert_eq!(first.len(), 1);
    assert!(Arc::ptr_eq(&first, &cache.messages(&id, &path)), "read again");

    writer.append(TranscriptRecord::User { text: "two".into() }).unwrap();
    assert_eq!(cache.messages(&id, &path).len(), 2);
}

#[test]
fn a_snippet_of_a_reply_is_without_markdown_marks() {
    let replies = [
        ("## The **retry budget** is `low`", "The retry budget is low"),
        ("- the __retry__ budget", "the retry budget"),
        ("> 2 * 3 retry_budget", "2 * 3 retry_budget"),
    ];
    for (source, shown) in replies {
        let mut thread = thread("t", 0, &[]);
        thread.messages = [Message { at: At::Assistant("m".into()), text: source.into() }].into();
        let found = search(&[thread], &matcher(query("retry")), &AtomicBool::new(false)).unwrap();
        let hit = &found[0].hits[0];
        assert_eq!(hit.snippet, shown);
        assert_eq!(&hit.snippet[hit.ranges[0].clone()], "retry", "{source}");
    }
    // A prompt is shown as typed.
    let thread = thread("t", 0, &["**retry**"]);
    let found = search(&[thread], &matcher(query("retry")), &AtomicBool::new(false)).unwrap();
    assert_eq!(found[0].hits[0].snippet, "**retry**");
}
