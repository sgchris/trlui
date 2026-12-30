//! Line commands: text and selections in, edits and selections out.

use crate::complete::is_word;
use std::ops::Range;

use crate::language::Language;

/// One selection, in bytes. The caret is at the start when `reversed`, else at
/// the end. In lists the active one comes first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sel {
    pub range: Range<usize>,
    pub reversed: bool,
}

/// What a command does: `edits` are ordered, don't overlap and are on the old
/// text; `sels` are on the new one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Edited {
    pub edits: Vec<(Range<usize>, String)>,
    pub sels: Vec<Sel>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Indent {
    Tabs,
    Spaces(usize),
}

/// A run of whole lines: `start..end`, the last line's break not included.
struct Block {
    start: usize,
    end: usize,
}

fn line_start(text: &str, at: usize) -> usize {
    text[..at].rfind('\n').map_or(0, |i| i + 1)
}

fn line_end(text: &str, at: usize) -> usize {
    text[at..].find('\n').map_or(text.len(), |i| at + i)
}

/// The lines `sel` is on. A selection that ends before a line doesn't take it.
fn lines_of(text: &str, sel: &Sel) -> Block {
    let Range { start, end } = sel.range;
    let last = if end > start && text[..end].ends_with('\n') {
        end - 1
    } else {
        end
    };
    Block {
        start: line_start(text, start),
        end: line_end(text, last),
    }
}

/// The lines of all selections in order, neighbouring runs joined.
fn blocks(text: &str, sels: &[Sel]) -> Vec<Block> {
    let mut found: Vec<Block> = sels.iter().map(|s| lines_of(text, s)).collect();
    found.sort_by_key(|b| b.start);
    let mut out: Vec<Block> = Vec::with_capacity(found.len());
    for block in found {
        match out.last_mut() {
            Some(last) if block.start <= last.end + 1 => last.end = last.end.max(block.end),
            _ => out.push(block),
        }
    }
    out
}

/// Which of `blocks` holds the lines of `sel`.
fn block_of(blocks: &[Block], text: &str, sel: &Sel) -> usize {
    let start = lines_of(text, sel).start;
    blocks.partition_point(|b| b.start <= start) - 1
}

struct Change {
    range: Range<usize>,
    new: String,
    /// An insertion that a caret standing there ends up after.
    push: bool,
}

/// Where `at` is after `changes`.
fn moved(changes: &[Change], at: usize, push: bool) -> usize {
    let mut delta = 0isize;
    for change in changes {
        let Range { start, end } = change.range;
        if start > at || (start == at && start == end && !(push && change.push)) {
            break;
        }
        if end > at {
            // Inside what was replaced.
            return start.saturating_add_signed(delta);
        }
        delta += change.new.len() as isize - (end - start) as isize;
    }
    at.saturating_add_signed(delta)
}

fn finish(changes: Vec<Change>, sels: Vec<Sel>) -> Edited {
    let edits = changes.into_iter().map(|c| (c.range, c.new)).collect();
    Edited { edits, sels }
}

pub fn toggle_comment(text: &str, sels: &[Sel], lang: &Language) -> Option<Edited> {
    let (open, close) = match (lang.line_comment, lang.block_comment) {
        (Some(line), _) => (line, None),
        (None, Some((open, close))) => (open, Some(close)),
        (None, None) => return None,
    };
    // Each block's lines that aren't blank: indentation and trimmed end.
    let lines: Vec<Vec<(usize, usize, usize)>> = blocks(text, sels)
        .iter()
        .map(|block| {
            let mut lines = Vec::new();
            let mut at = block.start;
            while at <= block.end {
                let end = line_end(text, at);
                let line = text[at..end].trim_end();
                let indent = line.len() - line.trim_start_matches([' ', '\t']).len();
                if !line.is_empty() {
                    lines.push((at, indent, at + line.len()));
                }
                at = end + 1;
            }
            lines
        })
        .collect();
    let mut all = lines.iter().flatten().peekable();
    all.peek()?;
    let commented = all.all(|&(at, indent, end)| {
        let line = &text[at + indent..end];
        line.starts_with(open)
            && close.is_none_or(|close| {
                line.len() >= open.len() + close.len() && line.ends_with(close)
            })
    });
    let mut changes = Vec::new();
    for block in &lines {
        let indent = block.iter().map(|l| l.1).min().unwrap_or(0);
        for &(at, own, end) in block {
            if commented {
                let mut from = at + own;
                let mut to = from + open.len();
                if text[to..end].starts_with(' ') {
                    to += 1;
                }
                changes.push(Change {
                    range: from..to,
                    new: String::new(),
                    push: false,
                });
                if let Some(close) = close {
                    from = end - close.len();
                    if from > to && text[..from].ends_with(' ') {
                        from -= 1;
                    }
                    changes.push(Change {
                        range: from..end,
                        new: String::new(),
                        push: false,
                    });
                }
            } else {
                changes.push(Change {
                    range: at + indent..at + indent,
                    new: format!("{open} "),
                    push: true,
                });
                if let Some(close) = close {
                    changes.push(Change {
                        range: end..end,
                        new: format!(" {close}"),
                        push: false,
                    });
                }
            }
        }
    }
    let sels = sels
        .iter()
        .map(|sel| {
            let caret = sel.range.is_empty();
            let start = moved(&changes, sel.range.start, caret);
            let end = moved(&changes, sel.range.end, caret);
            Sel {
                range: start..end.max(start),
                reversed: sel.reversed,
            }
        })
        .collect();
    Some(finish(changes, sels))
}

fn shifted(sel: &Sel, by: isize, len: usize) -> Sel {
    let shift = |at: usize| at.saturating_add_signed(by).min(len);
    Sel {
        range: shift(sel.range.start)..shift(sel.range.end),
        reversed: sel.reversed,
    }
}

pub fn move_lines(text: &str, sels: &[Sel], up: bool) -> Option<Edited> {
    if text.is_empty() {
        return None;
    }
    let blocks = blocks(text, sels);
    let mut changes = Vec::with_capacity(blocks.len() * 2);
    // How far each block goes: the length of the line it passes.
    let mut by = Vec::with_capacity(blocks.len());
    for block in &blocks {
        if up {
            let end = block.start.checked_sub(1)?;
            let start = line_start(text, end);
            by.push(-((end - start + 1) as isize));
            changes.push(Change {
                range: start..block.start,
                new: String::new(),
                push: false,
            });
            changes.push(Change {
                range: block.end..block.end,
                new: format!("\n{}", &text[start..end]),
                push: false,
            });
        } else {
            if block.end == text.len() {
                return None;
            }
            let end = line_end(text, block.end + 1);
            let passed = &text[block.end + 1..end];
            by.push((passed.len() + 1) as isize);
            changes.push(Change {
                range: block.start..block.start,
                new: format!("{passed}\n"),
                push: false,
            });
            changes.push(Change {
                range: block.end..end,
                new: String::new(),
                push: false,
            });
        }
    }
    let sels = sels
        .iter()
        .map(|sel| shifted(sel, by[block_of(&blocks, text, sel)], text.len()))
        .collect();
    Some(finish(changes, sels))
}

pub fn duplicate_lines(text: &str, sels: &[Sel]) -> Edited {
    let blocks = blocks(text, sels);
    let mut changes = Vec::with_capacity(blocks.len());
    // Each selection goes to the lower copy of its block.
    let mut by = Vec::with_capacity(blocks.len());
    let mut added = 0;
    for block in &blocks {
        let copy = format!("{}\n", &text[block.start..block.end]);
        added += copy.len();
        by.push(added as isize);
        changes.push(Change {
            range: block.start..block.start,
            new: copy,
            push: false,
        });
    }
    let len = text.len() + added;
    let sels = sels
        .iter()
        .map(|sel| shifted(sel, by[block_of(&blocks, text, sel)], len))
        .collect();
    finish(changes, sels)
}

pub fn delete_lines(text: &str, sels: &[Sel]) -> Edited {
    let blocks = blocks(text, sels);
    let changes: Vec<Change> = blocks
        .iter()
        .map(|block| {
            let range = if block.end < text.len() {
                block.start..block.end + 1
            } else {
                // The last lines take the break before them along.
                block.start.saturating_sub(1)..block.end
            };
            Change {
                range,
                new: String::new(),
                push: false,
            }
        })
        .collect();
    let mut new = text.to_string();
    for change in changes.iter().rev() {
        new.replace_range(change.range.clone(), "");
    }
    // A caret keeps its column, on the line that takes the block's place.
    let mut carets: Vec<Sel> = Vec::with_capacity(sels.len());
    for sel in sels {
        let change = &changes[block_of(&blocks, text, sel)];
        let caret = if sel.reversed {
            sel.range.start
        } else {
            sel.range.end
        };
        let column = text[line_start(text, caret)..caret].chars().count();
        let start = line_start(&new, moved(&changes, change.range.start, false));
        let line = &new[start..line_end(&new, start)];
        let line = line.strip_suffix('\r').unwrap_or(line);
        let at = start + line.char_indices().nth(column).map_or(line.len(), |(i, _)| i);
        let caret = Sel {
            range: at..at,
            reversed: false,
        };
        if !carets.contains(&caret) {
            carets.push(caret);
        }
    }
    finish(changes, carets)
}

pub fn copied_lines(text: &str, sels: &[Sel]) -> String {
    let mut out = String::new();
    for block in blocks(text, sels) {
        out.push_str(&text[block.start..block.end]);
        out.push('\n');
    }
    out
}

/// The word `at` is in or beside.
fn word_at(text: &str, at: usize) -> Option<Range<usize>> {
    let start = at - text[..at]
        .chars()
        .rev()
        .take_while(|&c| is_word(c))
        .map(char::len_utf8)
        .sum::<usize>();
    let end = at + text[at..]
        .chars()
        .take_while(|&c| is_word(c))
        .map(char::len_utf8)
        .sum::<usize>();
    (start < end).then_some(start..end)
}

pub fn next_occurrence(text: &str, sels: &[Sel]) -> Option<Vec<Sel>> {
    let active = sels.first()?;
    if active.range.is_empty() {
        let mut out: Vec<Sel> = Vec::with_capacity(sels.len());
        for sel in sels {
            let sel = match sel.range.is_empty().then(|| word_at(text, sel.range.start)) {
                Some(Some(range)) => Sel {
                    range,
                    reversed: false,
                },
                _ => sel.clone(),
            };
            if !out.contains(&sel) {
                out.push(sel);
            }
        }
        return (out != sels).then_some(out);
    }
    let needle = &text[active.range.clone()];
    // Selected whole words are looked for as whole words.
    let whole = |at: &Range<usize>| word_at(text, at.start).as_ref() == Some(at);
    let words_only = sels.iter().all(|s| whole(&s.range));
    let free = |at: &Range<usize>| {
        (!words_only || whole(at))
            && sels
                .iter()
                .all(|s| at.end <= s.range.start || at.start >= s.range.end)
    };
    let find = |from: usize| {
        text[from..]
            .match_indices(needle)
            .map(|(i, _)| from + i..from + i + needle.len())
            .find(free)
    };
    let range = find(active.range.end).or_else(|| find(0))?;
    // The new one leads, so that the view goes to it and the next search
    // starts after it.
    let mut out = vec![Sel {
        range,
        reversed: false,
    }];
    out.extend_from_slice(sels);
    out[1..].sort_by_key(|s| s.range.start);
    Some(out)
}

/// How many places of a word are listed.
const SIMILAR: usize = 1000;

/// The other places of the word `selection` holds: the same letters as a whole
/// word. Empty unless the selection is exactly one word.
pub fn similar_words(text: &str, selection: Range<usize>) -> Vec<Range<usize>> {
    if word_at(text, selection.start).as_ref() != Some(&selection) {
        return Vec::new();
    }
    let word = &text[selection.clone()];
    // Only the neighbours are read: `word_at` would walk a long run for each match.
    let whole = |at: &Range<usize>| {
        !text[..at.start].chars().next_back().is_some_and(is_word)
            && !text[at.end..].chars().next().is_some_and(is_word)
    };
    text.match_indices(word)
        .map(|(at, _)| at..at + word.len())
        .filter(|at| *at != selection && whole(at))
        .take(SIMILAR)
        .collect()
}

pub fn detect_indent(text: &str, lang: &Language) -> Indent {
    let (mut tabs, mut spaces, mut before) = (0u32, 0u32, 0usize);
    // How often each step of 2 to 8 spaces leads into a deeper line.
    let mut steps = [0u32; 9];
    for line in text.lines().take(1_000) {
        let rest = line.trim_start_matches([' ', '\t']);
        if rest.is_empty() || rest.starts_with('*') {
            continue;
        }
        if line.starts_with('\t') {
            tabs += 1;
            continue;
        }
        let indent = line.len() - rest.len();
        if indent >= 2 {
            spaces += 1;
        }
        if let Some(step @ 2..=8) = indent.checked_sub(before) {
            steps[step] += 1;
        }
        before = indent;
    }
    if tabs > spaces {
        return Indent::Tabs;
    }
    // The most common step; of equal ones, the smallest.
    match (2..=8).rev().max_by_key(|&s| steps[s]) {
        Some(step) if spaces > 0 && steps[step] > 0 => Indent::Spaces(step),
        _ if matches!(lang.grammar, "go" | "make") && spaces == 0 => Indent::Tabs,
        _ => Indent::Spaces(4),
    }
}

pub fn carry_offset(old: &str, new: &str, offset: usize) -> usize {
    let (a, b) = (old.as_bytes(), new.as_bytes());
    let offset = offset.min(a.len());
    let start = a.iter().zip(b).take_while(|(a, b)| a == b).count();
    let end = a[start..]
        .iter()
        .rev()
        .zip(b[start..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let mut carried = if offset >= a.len() - end && offset > start {
        offset + b.len() - a.len()
    } else if offset <= start {
        offset
    } else {
        offset.min(b.len() - end)
    };
    while !new.is_char_boundary(carried) {
        carried -= 1;
    }
    carried
}

#[cfg(test)]
mod tests;
