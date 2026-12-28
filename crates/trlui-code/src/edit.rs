//! Line commands: text and selections in, edits and selections out.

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

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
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
mod tests {
    use std::path::Path;

    use super::*;
    use crate::language::{PLAIN, detect};

    fn lang(file: &str) -> &'static Language {
        detect(Path::new(file), "")
    }

    /// `|` is a caret; `«` … `»` a selection with the caret at its end, `‹` …
    /// `›` one with the caret at its start. The first mentioned is the active one.
    fn parse(marked: &str) -> (String, Vec<Sel>) {
        let mut text = String::new();
        let mut sels = Vec::new();
        let mut open = 0;
        for c in marked.chars() {
            let at = text.len();
            match c {
                '|' => sels.push(Sel {
                    range: at..at,
                    reversed: false,
                }),
                '«' | '‹' => open = at,
                '»' => sels.push(Sel {
                    range: open..at,
                    reversed: false,
                }),
                '›' => sels.push(Sel {
                    range: open..at,
                    reversed: true,
                }),
                c => text.push(c),
            }
        }
        (text, sels)
    }

    fn show(text: &str, sels: &[Sel]) -> String {
        let mut sorted: Vec<&Sel> = sels.iter().collect();
        sorted.sort_by_key(|s| s.range.start);
        let mut out = String::new();
        let mut at = 0;
        for sel in sorted {
            out.push_str(&text[at..sel.range.start]);
            if sel.range.is_empty() {
                out.push('|');
            } else {
                let (open, close) = if sel.reversed {
                    ('‹', '›')
                } else {
                    ('«', '»')
                };
                out.push(open);
                out.push_str(&text[sel.range.clone()]);
                out.push(close);
            }
            at = sel.range.end;
        }
        out.push_str(&text[at..]);
        out
    }

    fn apply(text: &str, edited: &Edited) -> String {
        let mut out = text.to_string();
        let mut limit = text.len();
        for (range, new) in edited.edits.iter().rev() {
            assert!(range.end <= limit, "edits out of order: {:?}", edited.edits);
            limit = range.start;
            out.replace_range(range.clone(), new);
        }
        for sel in &edited.sels {
            assert!(
                out.is_char_boundary(sel.range.start) && out.is_char_boundary(sel.range.end),
                "{sel:?} in {out:?}"
            );
        }
        out
    }

    fn run(marked: &str, command: impl Fn(&str, &[Sel]) -> Option<Edited>) -> String {
        let (text, sels) = parse(marked);
        match command(&text, &sels) {
            None => "none".into(),
            Some(edited) => show(&apply(&text, &edited), &edited.sels),
        }
    }

    fn check(cases: &[(&str, &str)], command: impl Fn(&str, &[Sel]) -> Option<Edited>) {
        for (before, after) in cases {
            assert_eq!(run(before, &command), *after, "from {before:?}");
        }
    }

    #[test]
    fn comments_come_and_go() {
        let rust = lang("a.rs");
        check(
            &[
                ("a|b", "// a|b"),
                ("// a|b", "a|b"),
                ("//a|b", "a|b"),
                ("    |x\n", "    // |x\n"),
                // At the smallest indentation; blank lines are left out.
                ("«  a\n\n    b»", "«  // a\n\n  //   b»"),
                ("«  // a\n\n  //   b»", "«  a\n\n    b»"),
                // Not all commented: comment them all.
                ("«// a\nb»", "«// // a\n// b»"),
                // A selection ending before a line doesn't take that line.
                ("«a\n»b", "«// a\n»b"),
                // Two cursors on one line comment it once.
                ("a|b|c", "// a|b|c"),
                ("é|🙂\n\tx|", "// é|🙂\n// \tx|"),
                ("|", "none"),
                ("a\n|\nb", "none"),
                ("a\n|b", "a\n// |b"),
            ],
            |t, s| toggle_comment(t, s, rust),
        );
        check(&[("x = 1 |", "# x = 1 |")], |t, s| {
            toggle_comment(t, s, lang("a.py"))
        });
    }

    #[test]
    fn block_only_languages_wrap_each_line() {
        check(
            &[
                ("  <p>|</p>", "  <!-- <p>|</p> -->"),
                ("  <!-- <p>|</p> -->", "  <p>|</p>"),
                ("a|\n\nb|", "<!-- a| -->\n\n<!-- b| -->"),
                // The line break of a mixed file stays outside.
                ("a|\r\n", "<!-- a| -->\r\n"),
                // Marks that share a character are one mark, not two.
                ("<!-->|", "<!-- <!-->| -->"),
            ],
            |t, s| toggle_comment(t, s, lang("a.html")),
        );
        check(&[("a { |}", "/* a { |} */")], |t, s| {
            toggle_comment(t, s, lang("a.css"))
        });
    }

    #[test]
    fn without_comment_syntax_nothing_happens() {
        for language in [lang("a.json"), &PLAIN] {
            check(&[("a|", "none")], |t, s| toggle_comment(t, s, language));
        }
    }

    #[test]
    fn lines_move_up() {
        check(
            &[
                ("a\nb|c\nd", "b|c\na\nd"),
                ("a\nb|", "b|\na"),
                ("|a\nb", "none"),
                ("a\n«b\nc»\nd", "«b\nc»\na\nd"),
                ("a\n«b\n»c", "«b\n»a\nc"),
                ("x\né|🙂\n", "é|🙂\nx\n"),
                ("a\nb|\nc\nd|", "b|\na\nd|\nc"),
                // Neighbouring cursors move as one block.
                ("a\nb|\nc|", "b|\nc|\na"),
                // One that can't move keeps the others where they are.
                ("|a\nb\nc|", "none"),
                ("", "none"),
            ],
            |t, s| move_lines(t, s, true),
        );
    }

    #[test]
    fn lines_move_down() {
        check(
            &[
                ("a|\nb", "b\na|"),
                ("a\nb|", "none"),
                ("«a\n»b", "b\n«a»"),
                ("\ta|\n\tb\n", "\tb\n\ta|\n"),
                ("a|\nb\n", "b\na|\n"),
                // The empty line after the last break counts as a line.
                ("a\nb|\n", "a\n\nb|"),
                ("a|\nb\nc|\nd", "b\na|\nd\nc|"),
                ("‹a›\nb\nc", "b\n‹a›\nc"),
                ("", "none"),
            ],
            |t, s| move_lines(t, s, false),
        );
    }

    #[test]
    fn lines_are_duplicated() {
        check(
            &[
                ("a|b", "ab\na|b"),
                ("x\nab|\ny", "x\nab\nab|\ny"),
                ("«a\nb»\nc", "a\nb\n«a\nb»\nc"),
                ("é|\n", "é\né|\n"),
                ("a|\nb\nc|", "a\na|\nb\nc\nc|"),
                ("a|b|", "ab\na|b|"),
                ("|", "\n|"),
            ],
            |t, s| {
                let edited = duplicate_lines(t, s);
                Some(edited)
            },
        );
        let (text, sels) = parse("|");
        assert_eq!(duplicate_lines(&text, &sels).sels[0].range, 1..1);
    }

    #[test]
    fn lines_are_deleted() {
        check(
            &[
                ("a\nb|b\nc", "a\nc|"),
                ("ab|\ncd", "cd|"),
                ("ab\ncd|", "ab|"),
                ("abc|d\nx\ny", "x|\ny"),
                ("«a\nb»\nc\nd", "c|\nd"),
                ("«a\n»b\nc", "|b\nc"),
                ("only|", "|"),
                ("|", "|"),
                ("a|a\nb\ncc|", "b|"),
                ("x\né🙂|\nabc", "x\nab|c"),
                ("a|b|\nc", "c|"),
            ],
            |t, s| Some(delete_lines(t, s)),
        );
    }

    #[test]
    fn copying_without_a_selection_takes_whole_lines() {
        for (marked, copied) in [
            ("a\nb|c\nd", "bc\n"),
            ("a\nbc|", "bc\n"),
            ("c|\nb|\n", "c\nb\n"),
            ("a|b|", "ab\n"),
            ("|", "\n"),
        ] {
            let (text, sels) = parse(marked);
            assert_eq!(copied_lines(&text, &sels), copied, "{marked:?}");
        }
    }

    fn occurrence(marked: &str) -> String {
        let (text, sels) = parse(marked);
        match next_occurrence(&text, &sels) {
            None => "none".into(),
            Some(sels) => show(&text, &sels),
        }
    }

    #[test]
    fn the_first_press_selects_the_word() {
        for (before, after) in [
            ("let na|me = 1", "let «name» = 1"),
            ("let |name", "let «name»"),
            ("name|", "«name»"),
            ("$é_1|", "«$é_1»"),
            ("a| = 1", "«a» = 1"),
            ("a = |", "none"),
            ("", "none"),
            ("a|a b|b", "«aa» «bb»"),
        ] {
            assert_eq!(occurrence(before), after, "{before:?}");
        }
    }

    #[test]
    fn then_adds_the_next_match_and_wraps_once() {
        let (text, sels) = parse("id width «id» id");
        let second = next_occurrence(&text, &sels).unwrap();
        // The new one is the active one, so the view goes to it.
        assert_eq!(second, [sel(12..14), sel(9..11)]);
        // A whole word isn't found inside another; the search wraps.
        let third = next_occurrence(&text, &second).unwrap();
        assert_eq!(third, [sel(0..2), sel(9..11), sel(12..14)]);
        assert_eq!(next_occurrence(&text, &third), None);
        // Part of a word is found anywhere.
        assert_eq!(occurrence("«id» width"), "none");
        assert_eq!(occurrence("w«id»th id"), "w«id»th «id»");
        assert_eq!(occurrence("«é.» é."), "«é.» «é.»");
    }

    fn sel(range: Range<usize>) -> Sel {
        Sel {
            range,
            reversed: false,
        }
    }

    #[test]
    fn indentation_is_detected() {
        let go = lang("a.go");
        for (text, language, expected) in [
            ("", lang("a.rs"), Indent::Spaces(4)),
            ("a\nb\n", go, Indent::Tabs),
            ("a\n", lang("Makefile"), Indent::Tabs),
            ("a:\n  b: 1\n  c:\n    d: 2\n", lang("a.yaml"), Indent::Spaces(2)),
            ("a {\n\tb\n}\n", lang("a.rs"), Indent::Tabs),
            ("a {\n    b\n}\n", go, Indent::Spaces(4)),
            // The leading space of a block comment says nothing.
            ("/**\n * a\n */\nfn a() {\n    b\n}\n", lang("a.rs"), Indent::Spaces(4)),
        ] {
            assert_eq!(detect_indent(text, language), expected, "{text:?}");
        }
        // Only the first 1,000 lines count.
        let late = "a\n".repeat(1_000) + "\tb\n\tc\n";
        assert_eq!(detect_indent(&late, &PLAIN), Indent::Spaces(4));
    }

    #[test]
    fn the_caret_is_carried_over() {
        let old = "one\ntwo\nthree\n";
        let at = old.find("two").unwrap() + 1;
        for (new, expected) in [
            (old, at),
            // A line inserted above, or below.
            ("zero\none\ntwo\nthree\n", at + 5),
            ("one\ntwo\nthree\nfour\n", at),
            // Its own line gone: at the change.
            ("one\nthree\n", 5),
            ("", 0),
        ] {
            assert_eq!(carry_offset(old, new, at), expected, "{new:?}");
        }
        assert_eq!(carry_offset("", "abc", 0), 0);
        assert_eq!(carry_offset("aaaa", "aa", 4), 2);
        // Never inside a character, nor past the end.
        for offset in 0..=old.len() {
            for new in ["é🙂\n", "onébtwo", "o"] {
                let carried = carry_offset(old, new, offset);
                assert!(new.is_char_boundary(carried), "{offset} {new:?}");
            }
        }
        assert_eq!(carry_offset("aé", "aè", 1), 1);
        assert_eq!(carry_offset("xé y", "xè y", 3), 3);
    }

    fn next(seed: &mut u64) -> usize {
        *seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (*seed >> 33) as usize
    }

    #[test]
    fn any_text_and_selections_give_valid_results() {
        const PIECES: [&str; 12] = [
            "a", "bb", " ", "\n", "\r\n", "\t", "é", "🙂", "//", "<!--", "-->", "{",
        ];
        let languages = [lang("a.rs"), lang("a.html"), lang("a.json"), &PLAIN];
        let mut seed = 11;
        for _ in 0..4_000 {
            let text: String = (0..next(&mut seed) % 24)
                .map(|_| PIECES[next(&mut seed) % PIECES.len()])
                .collect();
            let mut boundaries: Vec<usize> = text.char_indices().map(|(i, _)| i).collect();
            boundaries.push(text.len());
            let count = 1 + next(&mut seed) % 4;
            let mut points: Vec<usize> = (0..count * 2)
                .map(|_| boundaries[next(&mut seed) % boundaries.len()])
                .collect();
            points.sort_unstable();
            let sels: Vec<Sel> = points
                .chunks(2)
                .map(|p| Sel {
                    range: p[0]..if next(&mut seed) % 2 == 0 { p[0] } else { p[1] },
                    reversed: false,
                })
                .collect();
            let language = languages[next(&mut seed) % languages.len()];
            for edited in [
                toggle_comment(&text, &sels, language),
                move_lines(&text, &sels, true),
                move_lines(&text, &sels, false),
                Some(duplicate_lines(&text, &sels)),
                Some(delete_lines(&text, &sels)),
            ]
            .into_iter()
            .flatten()
            {
                apply(&text, &edited);
                assert!(!edited.sels.is_empty(), "{text:?} {sels:?}");
            }
            copied_lines(&text, &sels);
            detect_indent(&text, language);
            if let Some(found) = next_occurrence(&text, &sels) {
                for s in found {
                    assert!(text.get(s.range).is_some());
                }
            }
        }
    }
}
