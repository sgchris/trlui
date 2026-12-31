//! Find text in the conversations of many sessions.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::SystemTime;

use chrono::{DateTime, Utc};
use regex::Regex;

use super::{TimedRecord, TranscriptRecord, read_transcript};
use crate::ids::SessionId;
use crate::text_pattern::pattern;

#[cfg(test)]
mod tests;

/// The most matching messages listed per thread.
pub const HITS_PER_THREAD: usize = 20;
/// How much of a line a snippet shows.
const SHOWN: usize = 300;
/// How much of it comes before the first match of a long line.
const LEAD: usize = 60;
/// Shorter words must be typed right.
const TYPO_FROM: usize = 4;
/// Shorter words with a typo must be the whole word they stand for.
const TYPO_START_FROM: usize = 6;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Query {
    pub text: String,
    pub case: bool,
    pub word: bool,
    pub regex: bool,
}

/// How well a text matches; the best first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Rank {
    /// The text as typed, or the regular expression.
    Phrase,
    /// Every word, somewhere.
    Words,
    /// Every word, one of them with a typo.
    Typos,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub rank: Rank,
    /// The matching bytes, in order, none touching.
    pub ranges: Vec<Range<usize>>,
}

/// Which row of the chat a message is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum At {
    Title,
    /// The nth prompt of the user, from 0.
    User(usize),
    /// A reply of Claude, by its message id.
    Assistant(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub at: At,
    pub text: String,
}

#[derive(Debug, Clone)]
pub struct Thread {
    pub id: SessionId,
    pub title: String,
    pub updated_at: DateTime<Utc>,
    pub messages: Arc<[Message]>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    pub at: At,
    pub snippet: String,
    /// The matches within `snippet`.
    pub ranges: Vec<Range<usize>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadHits {
    pub id: SessionId,
    pub rank: Rank,
    /// The title's first, then those of the conversation in order.
    pub hits: Vec<Hit>,
    /// Matching messages past [`HITS_PER_THREAD`].
    pub more: usize,
}

struct Word {
    exact: Regex,
    /// Its letters, when a typo in it is forgiven.
    typo: Option<Vec<char>>,
}

pub struct Matcher {
    phrase: Regex,
    /// Empty for a regular expression.
    words: Vec<Word>,
}

impl Matcher {
    /// The error is shown under the input.
    pub fn new(query: &Query) -> Result<Self, String> {
        let text = if query.regex { &query.text } else { query.text.trim() };
        if text.trim().is_empty() {
            return Err("Type something to search for".into());
        }
        let phrase = pattern(text, query.case, query.word, query.regex)?;
        let mut words = Vec::new();
        for word in text.split_whitespace().filter(|_| !query.regex) {
            // Whole word and Match case ask for the text as typed.
            let forgiving = !query.word
                && !query.case
                && word.chars().count() >= TYPO_FROM
                && word.chars().all(is_word);
            words.push(Word {
                exact: pattern(word, query.case, query.word, false)?,
                typo: forgiving.then(|| letters(word)),
            });
        }
        Ok(Self { phrase, words })
    }

    pub fn find(&self, text: &str) -> Option<Found> {
        let found = |regex: &Regex| -> Vec<Range<usize>> {
            regex.find_iter(text).map(|m| m.range()).filter(|r| !r.is_empty()).collect()
        };
        let phrase = found(&self.phrase);
        if !phrase.is_empty() {
            return Some(Found { rank: Rank::Phrase, ranges: phrase });
        }
        if self.words.is_empty() {
            return None;
        }
        let mut ranges = Vec::new();
        let mut rank = Rank::Words;
        for word in &self.words {
            let mut at = found(&word.exact);
            if at.is_empty() {
                at = with_a_typo(text, word.typo.as_ref()?);
                rank = Rank::Typos;
            }
            if at.is_empty() {
                return None;
            }
            ranges.append(&mut at);
        }
        Some(Found { rank, ranges: merged(ranges) })
    }
}

/// The words of `text`, or their starts, that are one typo away from `typed`.
fn with_a_typo(text: &str, typed: &[char]) -> Vec<Range<usize>> {
    let mut found = Vec::new();
    let mut word: Vec<char> = Vec::new();
    for (start, token) in tokens(text) {
        word.clear();
        word.extend(letters(token));
        let length = typed.len();
        let matched = if one_typo(typed, &word) {
            Some(word.len())
        } else if length >= TYPO_START_FROM {
            [length, length + 1]
                .into_iter()
                .find(|&n| n < word.len() && one_typo(typed, &word[..n]))
        } else {
            None
        };
        if let Some(n) = matched {
            let end = token.char_indices().nth(n).map_or(token.len(), |(i, _)| i);
            found.push(start..start + end);
        }
    }
    found
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Each word of `text` and where it starts.
fn tokens(text: &str) -> impl Iterator<Item = (usize, &str)> {
    text.split(|c: char| !is_word(c))
        .filter(|t| !t.is_empty())
        .map(|t| (t.as_ptr() as usize - text.as_ptr() as usize, t))
}

/// One small letter per character, so that places in them are places in the word.
fn letters(word: &str) -> Vec<char> {
    word.chars().map(|c| c.to_lowercase().next().unwrap_or(c)).collect()
}

/// Whether one letter added, left out, changed or swapped turns `a` into `b`.
fn one_typo(a: &[char], b: &[char]) -> bool {
    if a.len().abs_diff(b.len()) > 1 {
        return false;
    }
    let same = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    let (a, b) = (&a[same..], &b[same..]);
    match a.len().cmp(&b.len()) {
        std::cmp::Ordering::Less => a == &b[1..],
        std::cmp::Ordering::Greater => &a[1..] == b,
        std::cmp::Ordering::Equal => {
            a.is_empty()
                || a[1..] == b[1..]
                || (a.len() >= 2 && a[0] == b[1] && a[1] == b[0] && a[2..] == b[2..])
        }
    }
}

/// In order, with those that overlap or touch made one.
fn merged(mut ranges: Vec<Range<usize>>) -> Vec<Range<usize>> {
    ranges.sort_by_key(|r| (r.start, r.end));
    let mut out: Vec<Range<usize>> = Vec::new();
    for range in ranges {
        match out.last_mut() {
            Some(last) if range.start <= last.end => last.end = last.end.max(range.end),
            _ => out.push(range),
        }
    }
    out
}

/// One entry per row the chat draws from the user or Claude.
pub fn messages(records: &[TimedRecord]) -> Vec<Message> {
    let mut messages: Vec<Message> = Vec::new();
    let mut replies: HashMap<&str, usize> = HashMap::new();
    let mut tools: HashSet<&str> = HashSet::new();
    let mut prompts = 0;
    for record in records {
        match &record.record {
            TranscriptRecord::User { text } => {
                messages.push(Message { at: At::User(prompts), text: text.clone() });
                prompts += 1;
            }
            TranscriptRecord::ToolUse { id, .. } => {
                tools.insert(id);
            }
            TranscriptRecord::Assistant { message_id, text, parent_tool_use_id } => {
                // A subagent's words sit inside its card, not in a row.
                let nested = parent_tool_use_id.as_deref().is_some_and(|p| tools.contains(p));
                if nested || text.is_empty() {
                    continue;
                }
                match replies.get(message_id.as_str()) {
                    Some(&row) => {
                        messages[row].text.push_str("\n\n");
                        messages[row].text.push_str(text);
                    }
                    None => {
                        replies.insert(message_id, messages.len());
                        messages.push(Message {
                            at: At::Assistant(message_id.clone()),
                            text: text.clone(),
                        });
                    }
                }
            }
            _ => {}
        }
    }
    messages
}

/// Messages read from transcripts, read again only when a file has changed.
#[derive(Default)]
pub struct Cache {
    read: HashMap<SessionId, (Stamp, Arc<[Message]>)>,
}

/// A transcript only grows, so its size and time tell whether it changed.
type Stamp = Option<(u64, Option<SystemTime>)>;

impl Cache {
    /// Empty for a session without a transcript, or one that can't be read.
    pub fn messages(&mut self, id: &SessionId, path: &Path) -> Arc<[Message]> {
        let stamp = std::fs::metadata(path).ok().map(|m| (m.len(), m.modified().ok()));
        if let Some((known, messages)) = self.read.get(id)
            && *known == stamp
        {
            return messages.clone();
        }
        let (stamp, read): (Stamp, Arc<[Message]>) = match read_transcript(path) {
            Ok(load) => (stamp, messages(&load.records).into()),
            Err(e) => {
                tracing::warn!(%e, "transcript not searched");
                // Not remembered, so the next search tries again.
                (None, Arc::from(Vec::new()))
            }
        };
        self.read.insert(id.clone(), (stamp, read.clone()));
        read
    }
}

/// The line of the first match, as a row shows it.
fn snippet(at: At, text: &str, ranges: &[Range<usize>]) -> Hit {
    let first = ranges.first().map_or(0, |r| r.start);
    let line_start = text[..first].rfind('\n').map_or(0, |i| i + 1);
    let line_end = text[first..].find('\n').map_or(text.len(), |i| first + i);
    let line = text[line_start..line_end].trim_end();
    let mut start = line_start + (line.len() - line.trim_start().len());
    let mut lead = "";
    if let Some((i, _)) = text[line_start..first].char_indices().rev().nth(LEAD - 1)
        && line_start + i > start
    {
        start = line_start + i;
        lead = "…";
    }
    let start = start.min(first);
    let mut end = (line_start + line.len()).max(start);
    if let Some((i, _)) = text[start..end].char_indices().nth(SHOWN) {
        end = start + i;
    }
    let ranges = ranges
        .iter()
        .filter(|r| r.start >= start && r.start < end)
        .map(|r| r.start - start + lead.len()..r.end.min(end) - start + lead.len())
        .collect();
    Hit { at, snippet: format!("{lead}{}", &text[start..end]), ranges }
}

/// A snippet of markdown without the marks that only style it.
fn plain(hit: Hit) -> Hit {
    let text = &hit.snippet;
    let mut skip = vec![false; text.len()];
    // The marks a line starts with: a heading, a quote, a list item.
    let mut at = 0;
    loop {
        let rest = &text[at..];
        let mark = rest.len() - rest.trim_start_matches(['#', '>']).len();
        let taken = if mark > 0 {
            mark + rest[mark..].len() - rest[mark..].trim_start().len()
        } else if rest.starts_with("- ") || rest.starts_with("* ") {
            2
        } else {
            break;
        };
        skip[at..at + taken].fill(true);
        at += taken;
    }
    for mark in ["**", "__", "`"] {
        for (i, _) in text.match_indices(mark) {
            skip[i..i + mark.len()].fill(true);
        }
    }
    // Where each byte lands once the marks are gone.
    let mut lands = Vec::with_capacity(text.len() + 1);
    let mut snippet = String::new();
    for (i, c) in text.char_indices() {
        lands.resize(i + 1, snippet.len());
        if !skip[i] {
            snippet.push(c);
        }
    }
    lands.resize(text.len() + 1, snippet.len());
    let ranges = hit
        .ranges
        .into_iter()
        .map(|r| lands[r.start]..lands[r.end])
        .filter(|r| !r.is_empty())
        .collect();
    Hit { at: hit.at, snippet, ranges }
}

fn search_thread(thread: &Thread, matcher: &Matcher) -> Option<ThreadHits> {
    let mut hits = Vec::new();
    let mut rank = Rank::Typos;
    let mut more = 0;
    if let Some(found) = matcher.find(&thread.title) {
        rank = found.rank;
        hits.push(snippet(At::Title, &thread.title, &found.ranges));
    }
    for message in thread.messages.iter() {
        let Some(found) = matcher.find(&message.text) else {
            continue;
        };
        rank = rank.min(found.rank);
        if hits.len() < HITS_PER_THREAD {
            let hit = snippet(message.at.clone(), &message.text, &found.ranges);
            let reply = matches!(message.at, At::Assistant(_));
            hits.push(if reply { plain(hit) } else { hit });
        } else {
            more += 1;
        }
    }
    (!hits.is_empty()).then(|| ThreadHits { id: thread.id.clone(), rank, hits, more })
}

/// The threads that match, the best first and then the newest. `None` once
/// `cancel` is set.
pub fn search(threads: &[Thread], matcher: &Matcher, cancel: &AtomicBool) -> Option<Vec<ThreadHits>> {
    let mut found = Vec::new();
    for thread in threads {
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        if let Some(hits) = search_thread(thread, matcher) {
            found.push((thread.updated_at, hits));
        }
    }
    found.sort_by_key(|(updated, hits)| (hits.rank, std::cmp::Reverse(*updated)));
    Some(found.into_iter().map(|(_, hits)| hits).collect())
}
