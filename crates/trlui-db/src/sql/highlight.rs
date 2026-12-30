//! Colour kinds for the editor. Each block between blank lines is lexed on its
//! own, so an unfinished query never affects the ones around it (spec §5.2).

use std::ops::Range;

use super::keywords::{functions, is_keyword};
use super::lexer::{Token, TokenKind, blocks, lex_block, placeholders};
use crate::Dialect;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Highlight {
    Plain,
    Keyword,
    Function,
    Str,
    Number,
    Comment,
    QuotedIdent,
    Param,
    Operator,
}

/// Ordered, non-overlapping, covering `range` completely (gaps are Plain).
pub fn highlight(text: &str, range: Range<usize>, d: Dialect) -> Vec<(Range<usize>, Highlight)> {
    let mut out = Vec::new();
    let mut at = range.start;
    for block in blocks(text) {
        if block.end <= range.start || block.start >= range.end {
            continue;
        }
        let tokens = lex_block(text, block, d);
        for (i, token) in tokens.iter().enumerate() {
            let start = token.range.start.max(range.start);
            let end = token.range.end.min(range.end);
            if start >= end {
                continue;
            }
            if at < start {
                out.push((at..start, Highlight::Plain));
            }
            let kind = kind(text, &tokens, i, d);
            let mut from = start;
            if matches!(token.kind, TokenKind::Str | TokenKind::QuotedIdent) {
                for p in placeholders(text, token.range.clone()) {
                    let (a, b) = (p.range.start.max(start), p.range.end.min(end));
                    if a >= b {
                        continue;
                    }
                    if from < a {
                        out.push((from..a, kind));
                    }
                    out.push((a..b, Highlight::Param));
                    from = b;
                }
            }
            if from < end {
                out.push((from..end, kind));
            }
            at = end;
        }
    }
    if at < range.end {
        out.push((at..range.end, Highlight::Plain));
    }
    out
}

fn kind(text: &str, tokens: &[Token], i: usize, d: Dialect) -> Highlight {
    match tokens[i].kind {
        TokenKind::Word => word(text, tokens, i, d),
        TokenKind::Str => Highlight::Str,
        TokenKind::Number => Highlight::Number,
        TokenKind::LineComment | TokenKind::BlockComment => Highlight::Comment,
        TokenKind::QuotedIdent => Highlight::QuotedIdent,
        TokenKind::Param | TokenKind::VarDef | TokenKind::Var => Highlight::Param,
        TokenKind::Op => Highlight::Operator,
        TokenKind::Comma
        | TokenKind::Dot
        | TokenKind::LParen
        | TokenKind::RParen
        | TokenKind::Semicolon => Highlight::Plain,
    }
}

fn word(text: &str, tokens: &[Token], i: usize, d: Dialect) -> Highlight {
    let word = tokens[i].text(text);
    let previous = i.checked_sub(1).map(|p| &tokens[p]);
    let after_dot = previous.is_some_and(|t| t.kind == TokenKind::Dot);
    let called = tokens
        .get(i + 1)
        .is_some_and(|t| t.kind == TokenKind::LParen);
    let keyword = is_keyword(word, d);
    let function = functions(d)
        .binary_search(&word.to_ascii_uppercase().as_str())
        .is_ok();
    // A name before `(` is a table, not a call, after these.
    let names_table = previous.is_some_and(|t| {
        ["INTO", "TABLE", "REFERENCES"]
            .iter()
            .any(|w| t.is_word(text, w))
    });

    if called && (function || (!keyword && !names_table)) {
        Highlight::Function
    } else if after_dot {
        Highlight::Plain
    } else if keyword {
        Highlight::Keyword
    } else if function {
        Highlight::Function
    } else {
        Highlight::Plain
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kind_of(t: &str, word: &str, d: Dialect) -> Highlight {
        let at = t.find(word).unwrap();
        highlight(t, 0..t.len(), d)
            .into_iter()
            .find(|(r, _)| r.contains(&at))
            .unwrap()
            .1
    }

    #[test]
    fn unfinished_query_does_not_affect_the_next() {
        let t = "select * from \n\nupdate my_table set x = '10'";
        let kind = |w| kind_of(t, w, Dialect::Sqlite);
        assert_eq!(
            (kind("update"), kind("my_table"), kind("set"), kind("'10'")),
            (
                Highlight::Keyword,
                Highlight::Plain,
                Highlight::Keyword,
                Highlight::Str
            )
        );
    }

    #[test]
    fn kinds() {
        use Highlight::*;
        let t = "SeLeCt count(*), max, t.name, coalesce (a, 1.5) from \"T\" where b in (?) -- c";
        let kind = |w| kind_of(t, w, Dialect::Sqlite);
        for (word, want) in [
            ("SeLeCt", Keyword),
            ("count", Function),
            ("*", Operator),
            ("max", Function),
            ("name", Plain),
            ("coalesce", Function),
            ("1.5", Number),
            ("\"T\"", QuotedIdent),
            ("in", Keyword),
            ("?", Param),
            ("-- c", Comment),
        ] {
            assert_eq!(kind(word), want, "{word}");
        }
        let t = "insert into orders (a) values (1)";
        assert_eq!(kind_of(t, "orders", Dialect::Sqlite), Plain);
        assert_eq!(kind_of(t, "values", Dialect::Sqlite), Keyword);
    }

    #[test]
    fn highlight_covers_the_range_without_overlap() {
        for t in [
            "select 'open\n\nselect 1",
            "/* open\n\nselect 1",
            "-- don't; x\nselect (",
            "שלום select 1",
            "a := 1\nselect '{{a}} b', {{a}}",
            "  \n\n",
            "",
        ] {
            let starts: Vec<usize> = (0..=t.len()).filter(|i| t.is_char_boundary(*i)).collect();
            for &from in &starts {
                for &to in starts.iter().filter(|&&to| to >= from) {
                    let h = highlight(t, from..to, Dialect::Postgres);
                    let mut at = from;
                    for (r, _) in &h {
                        assert_eq!(r.start, at);
                        assert!(r.end > r.start);
                        at = r.end;
                    }
                    assert_eq!(at, to, "{t:?} {from}..{to}");
                }
            }
        }
    }

    #[test]
    fn variables_have_the_parameter_colour() {
        let t = "c := 1\nselect {{c}}, 'id {{c}} x' -- {{c}}";
        let params: Vec<&str> = highlight(t, 0..t.len(), Dialect::Sqlite)
            .into_iter()
            .filter(|(_, k)| *k == Highlight::Param)
            .map(|(r, _)| &t[r])
            .collect();
        assert_eq!(params, ["c", "{{c}}", "{{c}}"]);
        // In a value too.
        let t = "z := x = {{x}} and '{{y}}'";
        let params: Vec<&str> = highlight(t, 0..t.len(), Dialect::Sqlite)
            .into_iter()
            .filter(|(_, k)| *k == Highlight::Param)
            .map(|(r, _)| &t[r])
            .collect();
        assert_eq!(params, ["z", "{{x}}", "{{y}}"]);
    }

    #[test]
    fn a_part_gets_the_same_colours_as_the_whole() {
        let t = "select 'a\nb', 1\n\n/* x */ select count(1)\n\nfrom t";
        let whole = highlight(t, 0..t.len(), Dialect::Sqlite);
        let from = t.find("/*").unwrap();
        let to = t.find("\n\nfrom").unwrap();
        let part = highlight(t, from..to, Dialect::Sqlite);
        let same: Vec<_> = whole
            .into_iter()
            .filter(|(r, _)| r.start >= from && r.end <= to)
            .collect();
        assert_eq!(part, same);
    }
}
