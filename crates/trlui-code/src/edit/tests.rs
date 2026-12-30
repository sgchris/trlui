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

#[test]
fn a_selected_word_finds_its_other_places() {
    let marked = |text: &str, selected: Range<usize>| -> Vec<Range<usize>> {
        similar_words(text, selected)
    };
    let text = "let value = value_2 + value; // value Value";
    assert_eq!(marked(text, 4..9), [22..27, 32..37]);
    // Part of a word, more than a word, or a caret alone marks nothing.
    for selected in [4..7, 5..9, 4..11, 4..4, 9..10] {
        assert!(similar_words(text, selected.clone()).is_empty(), "{selected:?}");
    }
    assert_eq!(marked("שלום x שלום", 0..8).as_slice(), std::slice::from_ref(&(11..19)));
    assert!(similar_words("", 0..0).is_empty());
    let many = "a ".repeat(2000);
    assert_eq!(similar_words(&many, 0..1).len(), 1000);
}

#[test]
fn a_long_run_of_letters_is_marked_without_a_pause() {
    let text = "ab".repeat(20_000) + " ab ab";
    let started = std::time::Instant::now();
    let found = similar_words(&text, 40_001..40_003);
    assert_eq!(found.as_slice(), std::slice::from_ref(&(40_004..40_006)));
    assert!(started.elapsed().as_secs() < 1, "{:?}", started.elapsed());
}
