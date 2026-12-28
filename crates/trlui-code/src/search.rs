//! Find and replace in the files of a worktree.

use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use ignore::WalkState;
use regex::{Regex, RegexBuilder};
use smol::channel::Sender;

use crate::file::{self, SaveError, Stamp};
use crate::index;

/// Above this a file isn't searched.
pub const SEARCH_LIMIT: u64 = 5 * 1024 * 1024;
/// A search stops here.
pub const MAX_MATCHES: usize = 10_000;
/// Replacing more than this much text can't be undone.
pub const UNDO_LIMIT: u64 = 50 * 1024 * 1024;
/// How much of a line a match shows.
const SHOWN: usize = 300;
/// How much of it comes before the first match of a long line.
const LEAD: usize = 60;
/// How many lines are matched between looks at whether to stop.
const CHECKED: usize = 4096;
/// The stamp of text taken from an editor, which no file on disk has.
pub const UNSAVED: Stamp = Stamp {
    len: u64::MAX,
    hash: 0,
};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SearchOptions {
    pub text: String,
    pub case: bool,
    pub word: bool,
    pub regex: bool,
    /// Comma-separated globs.
    pub include: String,
    pub exclude: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LineMatch {
    /// From 0.
    pub line: u32,
    /// The line, or the 300 characters of it around the first match.
    pub text: String,
    /// The matches, as bytes from `start`; those of a long line may end
    /// beyond `text`.
    pub ranges: Vec<Range<usize>>,
    /// Where `text` begins, as a byte of the file as the editor holds it.
    pub start: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileMatches {
    pub path: PathBuf,
    pub lines: Vec<LineMatch>,
    pub stamp: Stamp,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SearchEvent {
    File(FileMatches),
    Done {
        files: usize,
        matches: usize,
        cut: bool,
    },
}

/// One file to replace in: only the listed lines of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chosen {
    pub path: PathBuf,
    pub stamp: Stamp,
    pub lines: BTreeSet<u32>,
}

#[derive(Debug, Clone)]
pub struct Replaced {
    pub path: PathBuf,
    /// The bytes it held; empty when too much was replaced to keep them.
    pub before: Vec<u8>,
    pub after: Stamp,
}

#[derive(Debug, Default)]
pub struct ReplaceReport {
    pub done: Vec<Replaced>,
    pub skipped: Vec<(PathBuf, String)>,
}

#[derive(Debug, Clone)]
pub struct Matcher {
    pattern: Regex,
    /// `$1` in a replacement stands for a group.
    groups: bool,
    include: Option<GlobSet>,
    exclude: GlobSet,
    /// Whether a whole file can be asked if any of its lines could match.
    ask_whole: bool,
}

/// Whether the regex asks for a line break, which no line holds.
fn wants_line_break(text: &str) -> bool {
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c == '\\' && chars.next() == Some('n') {
            return true;
        }
    }
    false
}

/// Comma-separated; a name without `/` is found at any depth, and a folder
/// stands for what it holds.
fn globs(list: &str) -> Result<Option<GlobSet>, String> {
    let mut set = GlobSetBuilder::new();
    let mut any = false;
    for glob in list.split(',').map(str::trim).filter(|g| !g.is_empty()) {
        let glob = glob.trim_end_matches('/');
        let anywhere = if glob.contains('/') {
            glob.trim_start_matches('/').to_string()
        } else {
            format!("**/{glob}")
        };
        for glob in [format!("{anywhere}/**"), anywhere] {
            let built = GlobBuilder::new(&glob).literal_separator(true).build();
            set.add(built.map_err(|e| format!("Bad file pattern: {}", e.kind()))?);
        }
        any = true;
    }
    if !any {
        return Ok(None);
    }
    set.build()
        .map(Some)
        .map_err(|e| format!("Bad file pattern: {}", e.kind()))
}

impl Matcher {
    /// The error is shown under the input.
    pub fn new(o: &SearchOptions) -> Result<Self, String> {
        if o.text.is_empty() {
            return Err("Type something to search for".into());
        }
        if o.text.contains('\n') || (o.regex && wants_line_break(&o.text)) {
            return Err("A line break can't be searched for".into());
        }
        let mut pattern = if o.regex {
            o.text.clone()
        } else {
            regex::escape(&o.text)
        };
        if o.word {
            pattern = format!(r"\b{{start-half}}(?:{pattern})\b{{end-half}}");
        }
        let ask_whole = !(o.regex && (o.text.contains(r"\A") || o.text.contains(r"\z")));
        let pattern = RegexBuilder::new(&pattern)
            .case_insensitive(!o.case)
            .multi_line(true)
            .crlf(true)
            .build()
            .map_err(|e| {
                // The last line says what is wrong; the others draw where.
                let text = e.to_string();
                let last = text.lines().last().unwrap_or_default();
                last.trim_start_matches("error: ").to_string()
            })?;
        Ok(Self {
            pattern,
            groups: o.regex,
            include: globs(&o.include)?,
            exclude: globs(&o.exclude)?.unwrap_or_else(GlobSet::empty),
            ask_whole,
        })
    }

    /// Whether the file at `path`, below the root, is one to search.
    fn wants(&self, path: &Path) -> bool {
        self.include.as_ref().is_none_or(|set| set.is_match(path)) && !self.exclude.is_match(path)
    }

    /// The matches in one line, which has no line break.
    fn ranges<'a>(&'a self, line: &'a str) -> impl Iterator<Item = Range<usize>> + 'a {
        self.pattern
            .find_iter(line)
            .map(|found| found.range())
            .filter(|range| !range.is_empty())
    }
}

/// Each line without its break, and where it starts.
fn lines(text: &str) -> impl Iterator<Item = (usize, &str)> {
    text.split_inclusive('\n').scan(0, |at, line| {
        let start = *at;
        *at += line.len();
        let line = line.strip_suffix('\n').unwrap_or(line);
        Some((start, line.strip_suffix('\r').unwrap_or(line)))
    })
}

/// What is shown of a line whose first match is at `first`: where it begins and
/// its text.
fn shown(line: &str, first: usize) -> (usize, &str) {
    if line.len() <= SHOWN || line.chars().nth(SHOWN).is_none() {
        return (0, line);
    }
    let lead = line[..first].char_indices().rev().nth(LEAD - 1);
    let mut start = lead.map_or(0, |(at, _)| at);
    // Near the end of the line, show more of what comes before.
    if let Some((at, _)) = line.char_indices().rev().nth(SHOWN - 1) {
        start = start.min(at);
    }
    let rest = &line[start..];
    let end = rest
        .char_indices()
        .nth(SHOWN)
        .map_or(rest.len(), |(at, _)| at);
    (start, &rest[..end])
}

/// The lines of `text` that match; `None` when cancelled.
fn matching_lines(text: &str, m: &Matcher, cancel: &AtomicBool) -> Option<Vec<LineMatch>> {
    let mut found = Vec::new();
    if m.ask_whole && !m.pattern.is_match(text) {
        return Some(found);
    }
    let mut matches = 0;
    for (number, (at, line)) in lines(text).enumerate() {
        if number % CHECKED == 0 && cancel.load(Ordering::Relaxed) {
            return None;
        }
        // One more than the limit, so that the caller knows of it.
        let room = MAX_MATCHES + 1 - matches;
        let mut ranges: Vec<Range<usize>> = m.ranges(line).take(room).collect();
        let Some(first) = ranges.first().map(|r| r.start) else {
            continue;
        };
        matches += ranges.len();
        let (start, text) = shown(line, first);
        for range in &mut ranges {
            *range = range.start - start..range.end - start;
        }
        found.push(LineMatch {
            line: number as u32,
            text: text.to_string(),
            ranges,
            start: at + start,
        });
        if matches > MAX_MATCHES {
            break;
        }
    }
    Some(found)
}

fn count(lines: &[LineMatch]) -> usize {
    lines.iter().map(|line| line.ranges.len()).sum()
}

/// Keep the first `room` matches.
fn trim(lines: &mut Vec<LineMatch>, mut room: usize) {
    lines.retain_mut(|line| {
        line.ranges.truncate(room);
        room -= line.ranges.len();
        !line.ranges.is_empty()
    });
}

/// The text of one file and its stamp; `None` when it isn't one to search.
fn read<'a>(path: &Path, open: Option<&'a str>) -> Option<(Cow<'a, str>, Stamp)> {
    if let Some(text) = open {
        return Some((Cow::Borrowed(text), UNSAVED));
    }
    let metadata = fs::symlink_metadata(path).ok()?;
    // A link may lead out of the worktree, and replacing would follow it.
    if !metadata.is_file() || metadata.len() > SEARCH_LIMIT {
        return None;
    }
    let file = file::load(path).ok()?;
    Some((Cow::Owned(file.text), file.stamp))
}

fn matches_in(
    path: &Path,
    m: &Matcher,
    open: Option<&str>,
    cancel: &AtomicBool,
) -> Option<FileMatches> {
    let (text, stamp) = read(path, open)?;
    let lines = matching_lines(&text, m, cancel)?;
    (!lines.is_empty()).then(|| FileMatches {
        path: path.to_path_buf(),
        lines,
        stamp,
    })
}

/// `open`: text of open files, searched instead of the disk.
pub fn search(
    root: &Path,
    m: &Matcher,
    open: &HashMap<PathBuf, String>,
    tx: Sender<SearchEvent>,
    cancel: Arc<AtomicBool>,
) {
    let (files, matches, cut) = (
        AtomicUsize::new(0),
        AtomicUsize::new(0),
        AtomicBool::new(false),
    );
    index::walker(root).build_parallel().run(|| {
        let tx = tx.clone();
        let (files, matches, cut, cancel) = (&files, &matches, &cut, &cancel);
        Box::new(move |entry| {
            if cancel.load(Ordering::Relaxed) {
                return WalkState::Quit;
            }
            let Ok(entry) = entry else {
                return WalkState::Continue;
            };
            let path = entry.path();
            if !entry.file_type().is_some_and(|kind| kind.is_file())
                || !path.strip_prefix(root).is_ok_and(|below| m.wants(below))
            {
                return WalkState::Continue;
            }
            let Some(mut file) = matches_in(path, m, open.get(path).map(String::as_str), cancel)
            else {
                return WalkState::Continue;
            };
            let found = count(&file.lines);
            let before = matches.fetch_add(found, Ordering::Relaxed);
            let room = MAX_MATCHES.saturating_sub(before);
            if found > room {
                cut.store(true, Ordering::Relaxed);
                trim(&mut file.lines, room);
            }
            if !file.lines.is_empty() {
                files.fetch_add(1, Ordering::Relaxed);
                if tx.send_blocking(SearchEvent::File(file)).is_err() {
                    return WalkState::Quit;
                }
            }
            if found > room {
                return WalkState::Quit;
            }
            WalkState::Continue
        })
    });
    if !cancel.load(Ordering::Relaxed) {
        // Nobody listens any more when this fails.
        tx.send_blocking(SearchEvent::Done {
            files: files.into_inner(),
            matches: matches.into_inner().min(MAX_MATCHES),
            cut: cut.into_inner(),
        })
        .ok();
    }
}

/// One file again, and whether it holds more than is listed; `None` when
/// nothing in it matches or it isn't searched.
pub fn search_file(
    root: &Path,
    path: &Path,
    m: &Matcher,
    open: Option<&str>,
) -> Option<(FileMatches, bool)> {
    if !m.wants(path.strip_prefix(root).ok()?) {
        return None;
    }
    let mut file = matches_in(path, m, open, &AtomicBool::new(false))?;
    let cut = count(&file.lines) > MAX_MATCHES;
    trim(&mut file.lines, MAX_MATCHES);
    Some((file, cut))
}

/// `$1x` as `${1}x`: a number is the whole name of its group.
fn braced(with: &str) -> String {
    let mut out = String::with_capacity(with.len());
    let mut chars = with.chars().peekable();
    while let Some(c) = chars.next() {
        out.push(c);
        if c != '$' {
            continue;
        }
        if chars.next_if_eq(&'$').is_some() {
            out.push('$');
        } else if chars.peek().is_some_and(char::is_ascii_digit) {
            out.push('{');
            while let Some(digit) = chars.next_if(char::is_ascii_digit) {
                out.push(digit);
            }
            out.push('}');
        }
    }
    out
}

/// The edits that replace every match; `$1` only with a regex.
pub fn replace_edits(text: &str, m: &Matcher, with: &str) -> Vec<(Range<usize>, String)> {
    let template = m.groups.then(|| braced(with));
    let mut edits = Vec::new();
    for (at, line) in lines(text) {
        for found in m.pattern.captures_iter(line) {
            let Some(range) = found.get(0).map(|all| all.range()) else {
                continue;
            };
            if range.is_empty() {
                continue;
            }
            let new = match &template {
                Some(template) => {
                    let mut new = String::new();
                    found.expand(template, &mut new);
                    new
                }
                None => with.to_string(),
            };
            edits.push((at + range.start..at + range.end, new));
        }
    }
    edits
}

/// Of `edits` of `text`, those on the listed lines.
pub fn on_lines(
    text: &str,
    edits: Vec<(Range<usize>, String)>,
    lines: &BTreeSet<u32>,
) -> Vec<(Range<usize>, String)> {
    let (mut line, mut counted) = (0u32, 0);
    edits
        .into_iter()
        .filter(|(range, _)| {
            let between = &text.as_bytes()[counted..range.start];
            line += between.iter().filter(|&&b| b == b'\n').count() as u32;
            counted = range.start;
            lines.contains(&line)
        })
        .collect()
}

/// `text` with `edits`, which are in order and apart, and the edits that undo them.
pub fn apply(
    text: &str,
    edits: &[(Range<usize>, String)],
) -> (String, Vec<(Range<usize>, String)>) {
    let mut new = String::with_capacity(text.len());
    let mut back = Vec::with_capacity(edits.len());
    let mut copied = 0;
    for (range, with) in edits {
        new.push_str(&text[copied..range.start]);
        let start = new.len();
        new.push_str(with);
        back.push((start..new.len(), text[range.clone()].to_string()));
        copied = range.end;
    }
    new.push_str(&text[copied..]);
    (new, back)
}

/// Whether replacing in these can be undone.
pub fn can_undo(files: &[Chosen]) -> bool {
    files
        .iter()
        .map(|file| file.stamp.len)
        .fold(0, u64::saturating_add)
        <= UNDO_LIMIT
}

pub const CHANGED: &str = "it changed since the search";

fn replace_one(
    file: &Chosen,
    m: &Matcher,
    with: &str,
    keep: bool,
) -> Result<Option<Replaced>, String> {
    let fail = |e: std::io::Error| e.to_string();
    let metadata = fs::symlink_metadata(&file.path).map_err(fail)?;
    // A link put there since would lead elsewhere.
    if !metadata.is_file() {
        return Err(CHANGED.into());
    }
    let before = fs::read(&file.path).map_err(fail)?;
    if file::stamp_of(&before) != file.stamp {
        return Err(CHANGED.into());
    }
    // A rename would replace it where its folder can be written.
    if metadata.permissions().readonly() {
        return Err("it is read-only".into());
    }
    let loaded = file::load(&file.path).map_err(|e| e.to_string())?;
    if loaded.stamp != file.stamp {
        return Err(CHANGED.into());
    }
    let edits = replace_edits(&loaded.text, m, with);
    let edits = on_lines(&loaded.text, edits, &file.lines);
    if edits.is_empty() {
        return Ok(None);
    }
    let (text, _) = apply(&loaded.text, &edits);
    let after =
        file::save(&file.path, &text, loaded.eol, loaded.bom, Some(&file.stamp)).map_err(|e| {
            match e {
                SaveError::ChangedOnDisk => CHANGED.to_string(),
                e => e.to_string(),
            }
        })?;
    Ok(Some(Replaced {
        path: file.path.clone(),
        before: if keep { before } else { Vec::new() },
        after,
    }))
}

/// Files that changed since the search are left alone.
pub fn replace_on_disk(files: &[Chosen], m: &Matcher, with: &str) -> ReplaceReport {
    let keep = can_undo(files);
    let mut report = ReplaceReport::default();
    for file in files {
        match replace_one(file, m, with, keep) {
            Ok(Some(done)) => report.done.push(done),
            Ok(None) => {}
            Err(why) => report.skipped.push((file.path.clone(), why)),
        }
    }
    report
}

/// Returns those not restored, with the reason.
pub fn undo_replace(done: &[Replaced]) -> Vec<(PathBuf, String)> {
    let restore = |file: &Replaced| {
        if file.before.is_empty() {
            return Err("its old text wasn't kept".to_string());
        }
        file::save_bytes(&file.path, &file.before, Some(&file.after)).map_err(|e| match e {
            SaveError::ChangedOnDisk => "it changed since the replacement".to_string(),
            e => e.to_string(),
        })
    };
    done.iter()
        .filter_map(|file| Some((file.path.clone(), restore(file).err()?)))
        .collect()
}

#[cfg(test)]
mod tests;
