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
mod tests {
    use super::*;

    fn write(root: &Path, path: &str, bytes: &[u8]) {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }

    fn options(text: &str) -> SearchOptions {
        SearchOptions {
            text: text.into(),
            ..Default::default()
        }
    }

    fn matcher(text: &str) -> Matcher {
        Matcher::new(&options(text)).unwrap()
    }

    fn regex(text: &str) -> Matcher {
        let regex = true;
        Matcher::new(&SearchOptions {
            regex,
            ..options(text)
        })
        .unwrap()
    }

    fn run(
        root: &Path,
        m: &Matcher,
        open: &HashMap<PathBuf, String>,
    ) -> (Vec<FileMatches>, Option<SearchEvent>) {
        let (tx, rx) = smol::channel::unbounded();
        search(root, m, open, tx, Arc::default());
        let (mut files, mut done) = (Vec::new(), None);
        while let Ok(event) = rx.try_recv() {
            match event {
                SearchEvent::File(file) => files.push(file),
                other => done = Some(other),
            }
        }
        files.sort_by(|a, b| a.path.cmp(&b.path));
        (files, done)
    }

    /// The matched pieces of every file, as `name:line:piece`.
    fn found(root: &Path, m: &Matcher) -> Vec<String> {
        let (files, _) = run(root, m, &HashMap::new());
        let mut out = Vec::new();
        for file in files {
            let name = file.path.strip_prefix(root).unwrap();
            let name = name.to_string_lossy().replace('\\', "/");
            for line in file.lines {
                for range in line.ranges {
                    out.push(format!("{name}:{}:{}", line.line, &line.text[range]));
                }
            }
        }
        out
    }

    fn one(text: &str) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "a.txt", text.as_bytes());
        dir
    }

    #[test]
    fn case_counts_only_when_asked() {
        let dir = one("Load load\n");
        assert_eq!(
            found(dir.path(), &matcher("load")),
            ["a.txt:0:Load", "a.txt:0:load"]
        );
        let case = SearchOptions {
            case: true,
            ..options("load")
        };
        let m = Matcher::new(&case).unwrap();
        assert_eq!(found(dir.path(), &m), ["a.txt:0:load"]);
    }

    #[test]
    fn a_whole_word_has_no_letters_beside_it() {
        let dir = one("café caf é éa a.b\n");
        let word = |text: &str| {
            let word = SearchOptions {
                word: true,
                ..options(text)
            };
            found(dir.path(), &Matcher::new(&word).unwrap()).len()
        };
        // `caf` in `café` is part of a word.
        assert_eq!(word("caf"), 1);
        assert_eq!(word("é"), 1);
        assert_eq!(word("a.b"), 1);
    }

    #[test]
    fn a_pattern_is_literal_unless_it_is_a_regex() {
        let dir = one("a.c abc\n");
        assert_eq!(found(dir.path(), &matcher("a.c")), ["a.txt:0:a.c"]);
        assert_eq!(found(dir.path(), &regex("a.c")).len(), 2);
    }

    #[test]
    fn a_bad_pattern_says_why() {
        let bad = |text: &str, regex: bool| {
            Matcher::new(&SearchOptions {
                regex,
                ..options(text)
            })
            .map(|_| ())
            .unwrap_err()
        };
        assert!(bad("(", true).contains("unclosed"), "{}", bad("(", true));
        assert!(!bad("(", true).contains('\n'));
        assert!(bad(r"a\nb", true).contains("line break"));
        assert!(bad("a\nb", false).contains("line break"));
        assert!(!bad("", false).is_empty());
        // An escaped backslash before an `n` is no line break.
        assert!(
            Matcher::new(&SearchOptions {
                regex: true,
                ..options(r"a\\nb")
            })
            .is_ok()
        );
        assert!(Matcher::new(&options(r"a\nb")).is_ok());
        assert!(
            Matcher::new(&SearchOptions {
                include: "[".into(),
                ..options("a")
            })
            .is_err()
        );
    }

    #[test]
    fn globs_choose_the_files() {
        let dir = tempfile::tempdir().unwrap();
        for file in ["a.rs", "a.txt", "src/b.rs", "src/b.txt", "doc/c.txt"] {
            write(dir.path(), file, b"x\n");
        }
        let files = |include: &str, exclude: &str| {
            let m = Matcher::new(&SearchOptions {
                include: include.into(),
                exclude: exclude.into(),
                ..options("x")
            })
            .unwrap();
            found(dir.path(), &m)
                .iter()
                .map(|f| f.split(':').next().unwrap().to_string())
                .collect::<Vec<_>>()
        };
        assert_eq!(files("*.rs,src/**", ""), ["a.rs", "src/b.rs", "src/b.txt"]);
        assert_eq!(files("", "*.txt"), ["a.rs", "src/b.rs"]);
        // A folder's name stands for what it holds.
        assert_eq!(files("src", ""), ["src/b.rs", "src/b.txt"]);
        assert_eq!(files("*.rs", "src/"), ["a.rs"]);
    }

    #[test]
    fn ignored_binary_and_large_files_are_left_out() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), ".gitignore", b"skip\n");
        write(dir.path(), "skip", b"needle");
        write(dir.path(), ".git/x", b"needle");
        write(dir.path(), "bin", b"needle\0");
        write(dir.path(), "latin", b"needle \xff");
        let large = "needle\n".repeat(SEARCH_LIMIT as usize / 7 + 1);
        write(dir.path(), "large", large.as_bytes());
        write(dir.path(), ".hidden", b"needle");
        assert_eq!(found(dir.path(), &matcher("needle")), [".hidden:0:needle"]);
    }

    #[test]
    fn lines_have_no_cr_and_positions_agree_with_the_editor() {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "a.txt",
            b"\xef\xbb\xbfone\r\ntwo two\r\n\r\ntwo\r\n",
        );
        let (files, done) = run(dir.path(), &regex("two$"), &HashMap::new());
        let loaded = file::load(&dir.path().join("a.txt")).unwrap();
        assert_eq!(files[0].stamp, loaded.stamp);
        let lines = &files[0].lines;
        assert_eq!(lines.iter().map(|l| l.line).collect::<Vec<_>>(), [1, 3]);
        for line in lines {
            assert!(!line.text.contains('\r'));
            for r in &line.ranges {
                let at = line.start + r.start..line.start + r.end;
                assert_eq!(&loaded.text[at], "two");
            }
        }
        assert_eq!(
            done,
            Some(SearchEvent::Done {
                files: 1,
                matches: 2,
                cut: false
            })
        );
    }

    #[test]
    fn a_very_long_line_is_cut_around_the_first_match() {
        let text = format!("{}needle{}needle", "é".repeat(5000), "é".repeat(5000));
        let dir = one(&text);
        let (files, _) = run(dir.path(), &matcher("needle"), &HashMap::new());
        let line = &files[0].lines[0];
        assert_eq!(line.text.chars().count(), 300);
        assert_eq!(&line.text[line.ranges[0].clone()], "needle");
        assert_eq!(line.ranges.len(), 2);
        assert!(line.ranges[1].start > line.text.len());
        for r in &line.ranges {
            assert_eq!(&text[line.start + r.start..line.start + r.end], "needle");
        }
    }

    #[test]
    fn unsaved_text_is_searched_instead_of_the_disk() {
        let dir = one("on disk\n");
        let path = dir.path().join("a.txt");
        let open = HashMap::from([(path, "in the editor\n".to_string())]);
        let (files, _) = run(dir.path(), &matcher("editor"), &open);
        assert_eq!(files[0].stamp, UNSAVED);
        assert_eq!(files[0].lines[0].text, "in the editor");
        assert!(run(dir.path(), &matcher("disk"), &open).0.is_empty());
    }

    #[test]
    fn empty_matches_are_not_listed() {
        let dir = one("ab\nxx\n");
        assert_eq!(found(dir.path(), &regex("x*")), ["a.txt:1:xx"]);
    }

    #[test]
    fn a_cancelled_search_says_nothing_more() {
        let dir = one("x\n");
        let (tx, rx) = smol::channel::unbounded();
        let cancel = Arc::new(AtomicBool::new(true));
        search(dir.path(), &matcher("x"), &HashMap::new(), tx, cancel);
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn a_search_stops_at_the_limit() {
        let dir = tempfile::tempdir().unwrap();
        for n in 0..3 {
            write(dir.path(), &format!("{n}"), "x\n".repeat(4_000).as_bytes());
        }
        let (files, done) = run(dir.path(), &matcher("x"), &HashMap::new());
        let listed: usize = files
            .iter()
            .flat_map(|f| &f.lines)
            .map(|l| l.ranges.len())
            .sum();
        assert_eq!(listed, MAX_MATCHES);
        assert!(matches!(
            done,
            Some(SearchEvent::Done {
                matches: MAX_MATCHES,
                cut: true,
                ..
            })
        ));
    }

    fn edited(text: &str, m: &Matcher, with: &str) -> String {
        apply(text, &replace_edits(text, m, with)).0
    }

    #[test]
    fn a_dollar_is_a_group_only_with_a_regex() {
        let m = regex(r"(\w+)=(\w+)");
        assert_eq!(edited("a=b", &m, "$2=$1"), "b=a");
        assert_eq!(edited("a=b", &m, "$1x ${2}y $$"), "ax by $");
        assert_eq!(edited("a=b", &matcher("a=b"), "$1"), "$1");
        assert_eq!(edited("xx", &regex("x*"), "y"), "y");
        assert_eq!(edited("ab", &regex("x*"), "y"), "ab");
        assert_eq!(edited("a\r\nb\r\n", &regex("$|a"), "z"), "z\r\nb\r\n");
    }

    #[test]
    fn edits_can_be_kept_to_some_lines_and_undone() {
        let text = "x one\nx two\nx three\n";
        let edits = replace_edits(text, &matcher("x"), "long");
        let edits = on_lines(text, edits, &BTreeSet::from([0, 2]));
        let (new, back) = apply(text, &edits);
        assert_eq!(new, "long one\nx two\nlong three\n");
        assert_eq!(apply(&new, &back).0, text);
    }

    fn chosen(root: &Path, m: &Matcher) -> Vec<Chosen> {
        run(root, m, &HashMap::new())
            .0
            .into_iter()
            .map(|file| Chosen {
                lines: file.lines.iter().map(|l| l.line).collect(),
                stamp: file.stamp,
                path: file.path,
            })
            .collect()
    }

    fn skipped(root: &Path, report: &[(PathBuf, String)]) -> Vec<String> {
        let mut names: Vec<String> = report
            .iter()
            .map(|(path, why)| {
                let name = path.strip_prefix(root).unwrap().to_string_lossy();
                format!("{name}: {why}")
            })
            .collect();
        names.sort();
        names
    }

    #[test]
    fn a_crlf_file_with_a_bom_changes_only_at_the_matches() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.txt");
        write(dir.path(), "a.txt", b"\xef\xbb\xbfold\r\n\tkeep \r\nold");
        let m = matcher("old");
        let files = chosen(dir.path(), &m);
        let report = replace_on_disk(&files, &m, "new");
        assert!(report.skipped.is_empty(), "{:?}", report.skipped);
        assert_eq!(
            fs::read(&path).unwrap(),
            b"\xef\xbb\xbfnew\r\n\tkeep \r\nnew"
        );
        assert!(undo_replace(&report.done).is_empty());
        assert_eq!(
            fs::read(&path).unwrap(),
            b"\xef\xbb\xbfold\r\n\tkeep \r\nold"
        );
    }

    #[test]
    fn only_the_chosen_lines_are_replaced() {
        let dir = one("old\nold\n");
        let m = matcher("old");
        let mut files = chosen(dir.path(), &m);
        files[0].lines = BTreeSet::from([1]);
        replace_on_disk(&files, &m, "new");
        let text = fs::read_to_string(dir.path().join("a.txt")).unwrap();
        assert_eq!(text, "old\nnew\n");
    }

    #[test]
    fn a_file_changed_or_read_only_is_left_and_named() {
        let dir = tempfile::tempdir().unwrap();
        for file in ["changed", "locked", "fine"] {
            write(dir.path(), file, b"old\n");
        }
        let m = matcher("old");
        let files = chosen(dir.path(), &m);
        write(dir.path(), "changed", b"old!\n");
        let locked = dir.path().join("locked");
        let was = fs::metadata(&locked).unwrap().permissions();
        let mut read_only = was.clone();
        read_only.set_readonly(true);
        fs::set_permissions(&locked, read_only).unwrap();
        let report = replace_on_disk(&files, &m, "new");
        fs::set_permissions(&locked, was).unwrap();
        assert_eq!(
            skipped(dir.path(), &report.skipped),
            [
                "changed: it changed since the search",
                "locked: it is read-only"
            ]
        );
        assert_eq!(report.done.len(), 1);
        assert_eq!(fs::read(&locked).unwrap(), b"old\n");
        assert_eq!(fs::read(dir.path().join("fine")).unwrap(), b"new\n");
        assert_eq!(fs::read(dir.path().join("changed")).unwrap(), b"old!\n");
    }

    #[test]
    fn undo_leaves_a_file_edited_since() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "a", b"old\n");
        write(dir.path(), "b", b"old\n");
        let m = matcher("old");
        let report = replace_on_disk(&chosen(dir.path(), &m), &m, "new");
        write(dir.path(), "b", b"new and more\n");
        assert_eq!(
            skipped(dir.path(), &undo_replace(&report.done)),
            ["b: it changed since the replacement"]
        );
        assert_eq!(fs::read(dir.path().join("a")).unwrap(), b"old\n");
        assert_eq!(fs::read(dir.path().join("b")).unwrap(), b"new and more\n");
    }

    #[test]
    fn above_50_mb_nothing_is_kept_to_undo() {
        let file = |len| Chosen {
            path: "a".into(),
            stamp: Stamp { len, hash: 0 },
            lines: BTreeSet::new(),
        };
        assert!(can_undo(&[file(UNDO_LIMIT)]));
        assert!(!can_undo(&[file(UNDO_LIMIT), file(1)]));
        let report = [Replaced {
            path: "a".into(),
            before: Vec::new(),
            after: UNSAVED,
        }];
        assert_eq!(undo_replace(&report).len(), 1);
    }

    #[test]
    #[ignore = "a benchmark; run in release"]
    fn bench_first_results_in_50_000_files() {
        let dir = tempfile::tempdir().unwrap();
        let body = "fn main() {\n    let value = compute(1, 2);\n}\n".repeat(40);
        for n in 0..50_000 {
            // About one file in a hundred holds what is looked for, in every folder.
            let end = if n % 97 == 0 { "// needle\n" } else { "" };
            let path = format!("p{}/m{}/f{n}.rs", n % 20, n % 250);
            write(dir.path(), &path, format!("{body}{end}").as_bytes());
        }
        let started = std::time::Instant::now();
        let files = index::build(dir.path(), &AtomicBool::new(false)).files.len();
        println!("indexed {files} files: {:?}", started.elapsed());
        let root = dir.path().to_path_buf();
        let (tx, rx) = smol::channel::unbounded();
        let m = matcher("needle");
        let started = std::time::Instant::now();
        let walk = std::thread::spawn(move || {
            search(&root, &m, &HashMap::new(), tx, Arc::default());
        });
        rx.recv_blocking().unwrap();
        let first = started.elapsed();
        walk.join().unwrap();
        println!("first result: {first:?}, all: {:?}", started.elapsed());
        assert!(first.as_millis() < 200, "{first:?}");
    }

    #[test]
    fn one_file_with_more_than_the_limit_says_it_is_cut() {
        let dir = one(&"old\n".repeat(MAX_MATCHES + 2_000));
        let m = matcher("old");
        let (files, done) = run(dir.path(), &m, &HashMap::new());
        assert_eq!(count(&files[0].lines), MAX_MATCHES);
        assert!(matches!(done, Some(SearchEvent::Done { cut: true, .. })));
        let path = dir.path().join("a.txt");
        let (file, cut) = search_file(dir.path(), &path, &m, None).unwrap();
        assert_eq!((count(&file.lines), cut), (MAX_MATCHES, true));
    }
}
