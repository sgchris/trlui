//! Blocks (runs of non-blank lines) and tokens. A token never crosses a blank line,
//! so an unclosed quote or comment can't spoil the queries below it.

use std::ops::Range;

use crate::Dialect;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenKind {
    Word,
    QuotedIdent,
    Str,
    Number,
    Param,
    LineComment,
    BlockComment,
    Op,
    Comma,
    Dot,
    LParen,
    RParen,
    Semicolon,
    /// The name in `name := value`.
    VarDef,
    /// A `{{name}}` outside strings, names and comments.
    Var,
}

/// A `{{name}}`; the ranges are absolute.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Placeholder {
    pub range: Range<usize>,
    pub name: Range<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token {
    pub kind: TokenKind,
    pub range: Range<usize>,
}

impl Token {
    pub fn text<'a>(&self, src: &'a str) -> &'a str {
        &src[self.range.clone()]
    }

    /// True for this unquoted word, in any letter case.
    pub fn is_word(&self, src: &str, upper: &str) -> bool {
        self.kind == TokenKind::Word && self.text(src).eq_ignore_ascii_case(upper)
    }
}

/// Runs of non-blank lines. Excludes the blank lines and the final line break.
pub fn blocks(text: &str) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut open: Option<Range<usize>> = None;
    let mut start = 0;
    for line in text.split_inclusive('\n') {
        let body = line.strip_suffix('\n').unwrap_or(line);
        let body = body.strip_suffix('\r').unwrap_or(body);
        if body.trim().is_empty() {
            out.extend(open.take());
        } else {
            let end = start + body.len();
            match &mut open {
                Some(block) => block.end = end,
                None => open = Some(start..end),
            }
        }
        start += line.len();
    }
    out.extend(open);
    out
}

/// Every `{{name}}` in `text[range]`, in order.
pub(super) fn placeholders(text: &str, range: Range<usize>) -> Vec<Placeholder> {
    let mut out = Vec::new();
    let mut at = range.start;
    while let Some(found) = text[at..range.end].find("{{") {
        let start = at + found;
        match placeholder(&text[start..range.end]) {
            Some((len, name)) => {
                out.push(Placeholder {
                    range: start..start + len,
                    name: start + name.start..start + name.end,
                });
                at = start + len;
            }
            None => at = start + 1,
        }
    }
    out
}

/// Length of the placeholder `s` starts with, and where its name is.
fn placeholder(s: &str) -> Option<(usize, Range<usize>)> {
    let blank = |c| c == ' ' || c == '\t';
    let inner = s.strip_prefix("{{")?.trim_start_matches(blank);
    let start = s.len() - inner.len();
    let len = name_len(inner)?;
    let after = inner[len..].trim_start_matches(blank).strip_prefix("}}")?;
    Some((s.len() - after.len(), start..start + len))
}

/// Length of the variable name `s` starts with.
fn name_len(s: &str) -> Option<usize> {
    s.starts_with(|c: char| c.is_alphabetic() || c == '_')
        .then(|| run(s, |c| c.is_alphanumeric() || c == '_'))
}

/// Length of the name, if `s` starts with `name :=`.
fn definition(s: &str) -> Option<usize> {
    let len = name_len(s)?;
    let after = s[len..].trim_start_matches([' ', '\t']);
    after.starts_with(":=").then_some(len)
}

/// Tokens of one block; whitespace is skipped. Ranges are absolute.
pub fn lex_block(text: &str, block: Range<usize>, dialect: Dialect) -> Vec<Token> {
    let src = &text[block.clone()];
    let mut out = Vec::new();
    let mut at = 0;
    // Where an `E'…'` string ends, while another `'…'` may still continue it.
    let mut escaped: Option<usize> = None;
    // No code yet since the block's start, a `;` or a definition: one can start here.
    let mut fresh = true;
    // Where the line of an open definition ends; no token of it goes further.
    let mut limit: Option<usize> = None;
    while let Some(c) = src[at..].chars().next() {
        if limit.is_some_and(|end| at >= end) {
            (limit, escaped, fresh) = (None, None, true);
        }
        // SQLite skips a byte order mark, so it mustn't hide the word after it.
        if c.is_whitespace() || c == '\u{FEFF}' {
            at += c.len_utf8();
            continue;
        }
        if fresh
            && limit.is_none()
            && let Some(len) = definition(&src[at..])
        {
            let line = src[at..]
                .find(['\r', '\n'])
                .map_or(src.len(), |end| at + end);
            (limit, escaped, fresh) = (Some(line), None, false);
            out.push(Token {
                kind: TokenKind::VarDef,
                range: block.start + at..block.start + at + len,
            });
            at += len;
            continue;
        }
        let rest = &src[at..limit.unwrap_or(src.len())];
        // PostgreSQL joins strings across a line break, escapes and all.
        let continues = c == '\'' && escaped.is_some_and(|end| src[end..at].contains(['\n', '\r']));
        let (kind, len) = if continues {
            (TokenKind::Str, quoted(rest, 0, '\'', true))
        } else {
            next_token(rest, c, dialect)
        };
        if continues
            || (dialect == Dialect::Postgres
                && src[at..].starts_with(['e', 'E'])
                && kind == TokenKind::Str)
        {
            escaped = Some(at + len);
        } else if kind != TokenKind::LineComment {
            escaped = None;
        }
        match kind {
            TokenKind::Semicolon => (limit, fresh) = (None, true),
            TokenKind::LineComment | TokenKind::BlockComment => {}
            _ => fresh = false,
        }
        out.push(Token {
            kind,
            range: block.start + at..block.start + at + len,
        });
        at += len;
    }
    out
}

/// Kind and byte length of the token at the start of `s`, whose first char is `c`.
pub(super) fn next_token(s: &str, c: char, d: Dialect) -> (TokenKind, usize) {
    use TokenKind::*;
    let pg = d == Dialect::Postgres;
    let second = s[c.len_utf8()..].chars().next();
    if let Some((len, _)) = placeholder(s) {
        return (Var, len);
    }
    match c {
        '-' if second == Some('-') => (LineComment, line_comment(s, pg)),
        '/' if second == Some('*') => (BlockComment, block_comment(s, pg)),
        '\'' => (Str, quoted(s, 0, '\'', false)),
        '"' => (QuotedIdent, quoted(s, 0, '"', false)),
        '`' if !pg => (QuotedIdent, quoted(s, 0, '`', false)),
        '[' if !pg => (QuotedIdent, s.find(']').map_or(s.len(), |i| i + 1)),
        'e' | 'E' if pg && second == Some('\'') => (Str, quoted(s, 1, '\'', true)),
        'x' | 'X' | 'b' | 'B' | 'n' | 'N' if second == Some('\'') => {
            (Str, quoted(s, 1, '\'', false))
        }
        'u' | 'U' if pg && s[1..].starts_with("&'") => (Str, quoted(s, 2, '\'', false)),
        'u' | 'U' if pg && s[1..].starts_with("&\"") => (QuotedIdent, quoted(s, 2, '"', false)),
        '0'..='9' => (Number, number(s)),
        '.' if second.is_some_and(|c| c.is_ascii_digit()) => (Number, number(s)),
        '$' if pg => match dollar_quote(s) {
            Some(len) => (Str, len),
            None => {
                let digits = run(&s[1..], |c| c.is_ascii_digit());
                if digits > 0 {
                    (Param, 1 + digits)
                } else {
                    (Op, 1)
                }
            }
        },
        '?' if !pg => (Param, 1 + run(&s[1..], |c| c.is_ascii_digit())),
        ':' | '@' | '$' if !pg && second.is_some_and(is_word_char) => {
            (Param, 1 + run(&s[1..], is_word_char))
        }
        ',' => (Comma, 1),
        '.' => (Dot, 1),
        '(' => (LParen, 1),
        ')' => (RParen, 1),
        ';' => (Semicolon, 1),
        c if is_word_start(c) => (Word, run(s, |c| is_word_char(c) || c == '$')),
        c if is_op_char(c) => (Op, operator(s, pg)),
        c => (Op, c.len_utf8()),
    }
}

/// PostgreSQL ends a `--` comment at `\r` or `\n`, SQLite only at `\n`.
fn line_comment(s: &str, pg: bool) -> usize {
    if pg {
        return s.find(['\r', '\n']).unwrap_or(s.len());
    }
    let line = s.find('\n').map_or(s, |end| &s[..end]);
    line.strip_suffix('\r').unwrap_or(line).len()
}

fn is_word_start(c: char) -> bool {
    c.is_alphabetic() || c == '_' || !c.is_ascii()
}

fn is_word_char(c: char) -> bool {
    is_word_start(c) || c.is_ascii_digit()
}

fn is_op_char(c: char) -> bool {
    "+-*/<>=~!@#%^&|?:".contains(c)
}

/// Byte length of the leading chars that match `keep`.
fn run(s: &str, keep: impl Fn(char) -> bool) -> usize {
    s.find(|c| !keep(c)).unwrap_or(s.len())
}

/// A run of operator characters that stops before a comment or an SQLite parameter.
fn operator(s: &str, pg: bool) -> usize {
    let mut len = 1;
    for (i, c) in s.char_indices().skip(1) {
        let comment = s[i..].starts_with("--") || s[i..].starts_with("/*");
        let param = !pg && matches!(c, '?' | '@' | ':');
        if !is_op_char(c) || comment || param {
            break;
        }
        len = i + 1;
    }
    len
}

/// Length through the closing `quote`, which starts at `open`. A doubled quote is an
/// escape; with `backslash`, so is `\x`. Unclosed text runs to the end.
fn quoted(s: &str, open: usize, quote: char, backslash: bool) -> usize {
    let mut chars = s.char_indices().skip(open + 1).peekable();
    while let Some((i, c)) = chars.next() {
        if backslash && c == '\\' {
            chars.next();
        } else if c == quote && chars.next_if(|&(_, n)| n == quote).is_none() {
            return i + 1;
        }
    }
    s.len()
}

fn block_comment(s: &str, nests: bool) -> usize {
    let bytes = s.as_bytes();
    let mut depth = 1;
    let mut i = 2;
    while i + 1 < bytes.len() {
        match &bytes[i..i + 2] {
            b"*/" => {
                depth -= 1;
                i += 2;
                if depth == 0 {
                    return i;
                }
            }
            b"/*" if nests => {
                depth += 1;
                i += 2;
            }
            _ => i += 1,
        }
    }
    s.len()
}

/// `$$…$$` or `$tag$…$tag$`, if `s` opens one.
fn dollar_quote(s: &str) -> Option<usize> {
    let tag = run(&s[1..], is_word_char);
    if !s[1 + tag..].starts_with('$') || s[1..].starts_with(|c: char| c.is_ascii_digit()) {
        return None;
    }
    let open = &s[..tag + 2];
    Some(
        s[open.len()..]
            .find(open)
            .map_or(s.len(), |i| i + 2 * open.len()),
    )
}

fn number(s: &str) -> usize {
    let digit = |c: char| c.is_ascii_digit() || c == '_';
    if s.starts_with("0x") || s.starts_with("0X") {
        return 2 + run(&s[2..], |c| c.is_ascii_hexdigit() || c == '_');
    }
    let mut len = run(s, digit);
    if s[len..].starts_with('.') {
        len += 1 + run(&s[len + 1..], digit);
    }
    if let Some(exp) = s[len..].strip_prefix(['e', 'E']) {
        let sign = usize::from(exp.starts_with(['+', '-']));
        let digits = run(&exp[sign..], digit);
        if digits > 0 {
            len += 1 + sign + digits;
        }
    }
    len
}

#[cfg(test)]
mod tests {
    use super::TokenKind::*;
    use super::*;

    fn kinds(s: &str, d: Dialect) -> Vec<(TokenKind, String)> {
        blocks(s)
            .into_iter()
            .flat_map(|b| lex_block(s, b, d))
            .map(|t| (t.kind, t.text(s).to_string()))
            .collect()
    }

    fn owned(want: &[(TokenKind, &str)]) -> Vec<(TokenKind, String)> {
        want.iter().map(|(k, s)| (*k, s.to_string())).collect()
    }

    #[test]
    fn blocks_split_on_blank_lines_only() {
        let t = "a\n-- note\nb\n  \t\nc\r\n\r\nd";
        let got: Vec<&str> = blocks(t).into_iter().map(|r| &t[r]).collect();
        assert_eq!(got, ["a\n-- note\nb", "c", "d"]);
        assert!(blocks("\n \n").is_empty());
        assert!(blocks("").is_empty());
    }

    #[test]
    fn comments_hide_quotes_and_semicolons() {
        assert_eq!(
            kinds("-- don't; stop\nx", Dialect::Sqlite),
            owned(&[(LineComment, "-- don't; stop"), (Word, "x")])
        );
        assert_eq!(
            kinds("1--;'\r\n2", Dialect::Sqlite),
            owned(&[(Number, "1"), (LineComment, "--;'"), (Number, "2")])
        );
    }

    #[test]
    fn strings_and_dollar_quotes() {
        assert_eq!(
            kinds("'it''s; ok'", Dialect::Sqlite),
            owned(&[(Str, "'it''s; ok'")])
        );
        assert_eq!(
            kinds(r"E'a\'b'", Dialect::Postgres),
            owned(&[(Str, r"E'a\'b'")])
        );
        assert_eq!(
            kinds("$f$ a; $$ b $f$", Dialect::Postgres),
            owned(&[(Str, "$f$ a; $$ b $f$")])
        );
        assert_eq!(
            kinds("U&'d; e' x'ff'", Dialect::Postgres),
            owned(&[(Str, "U&'d; e'"), (Str, "x'ff'")])
        );
    }

    #[test]
    fn quoted_names_per_dialect() {
        assert_eq!(
            kinds("\"a\"\";b\" `c;` [d;]", Dialect::Sqlite),
            owned(&[
                (QuotedIdent, "\"a\"\";b\""),
                (QuotedIdent, "`c;`"),
                (QuotedIdent, "[d;]")
            ])
        );
        assert_eq!(kinds("a[1]", Dialect::Postgres)[1], (Op, "[".to_string()));
    }

    #[test]
    fn block_comments_nest_only_in_postgres() {
        assert_eq!(kinds("/* a /* b */ c */", Dialect::Postgres).len(), 1);
        assert_eq!(
            kinds("/* a /* b */ c", Dialect::Sqlite)[1],
            (Word, "c".to_string())
        );
    }

    #[test]
    fn unclosed_quote_stops_at_the_blank_line() {
        let k = kinds("select 'oops\n\nselect 1", Dialect::Sqlite);
        assert_eq!(k.last().unwrap(), &(Number, "1".to_string()));
        for open in ["\"a", "/* a", "$$ a", "E'a\\", "[a", "`a"] {
            for d in [Dialect::Sqlite, Dialect::Postgres] {
                let t = format!("{open}\n\nzz");
                assert_eq!(
                    kinds(&t, d).last().unwrap(),
                    &(Word, "zz".to_string()),
                    "{t:?}"
                );
            }
        }
    }

    #[test]
    fn definitions_and_placeholders() {
        for d in [Dialect::Sqlite, Dialect::Postgres] {
            assert_eq!(
                kinds("c_id := 10 -- it's\nselect {{c_id}}, {{ b }}", d),
                owned(&[
                    (VarDef, "c_id"),
                    (Op, ":="),
                    (Number, "10"),
                    (LineComment, "-- it's"),
                    (Word, "select"),
                    (Var, "{{c_id}}"),
                    (Comma, ","),
                    (Var, "{{ b }}"),
                ])
            );
            // After a `;`, a comment or another definition; not in the middle of a query.
            for t in [
                "select 1; a := 1",
                "-- x\na := 1",
                "b := 2;\na := 1",
                "b := 2\na := 1",
            ] {
                assert!(kinds(t, d).contains(&(VarDef, "a".into())), "{t:?}");
            }
            assert!(!kinds("select a := 1", d).iter().any(|k| k.0 == VarDef));
            for t in ["{{}}", "{{1a}}", "{{a b}}", "{{a\n}}"] {
                assert!(!kinds(t, d).iter().any(|k| k.0 == Var), "{t:?}");
            }
        }
    }

    #[test]
    fn an_unclosed_definition_stops_at_its_line() {
        for open in ["\"x", "'x", "/* x", "$$ x"] {
            let t = format!("a := {open}\nselect 1");
            assert_eq!(
                kinds(&t, Dialect::Postgres).last().unwrap(),
                &(Number, "1".into()),
                "{t:?}"
            );
        }
    }

    #[test]
    fn assignments_in_a_function_body_are_not_definitions() {
        let t = "create function f() returns int as $$\nbegin\n  x := 1;\nend $$ language plpgsql";
        assert!(!kinds(t, Dialect::Postgres).iter().any(|k| k.0 == VarDef));
    }

    #[test]
    fn casts_and_params() {
        assert_eq!(
            kinds("a::int", Dialect::Postgres)[1],
            (Op, "::".to_string())
        );
        assert_eq!(kinds("$1", Dialect::Postgres), owned(&[(Param, "$1")]));
        assert_eq!(
            kinds(":id ?", Dialect::Sqlite),
            owned(&[(Param, ":id"), (Param, "?")])
        );
        assert_eq!(
            kinds("a=?1,@b,$c", Dialect::Sqlite),
            owned(&[
                (Word, "a"),
                (Op, "="),
                (Param, "?1"),
                (Comma, ","),
                (Param, "@b"),
                (Comma, ","),
                (Param, "$c")
            ])
        );
    }

    #[test]
    fn punctuation_numbers_and_words() {
        assert_eq!(
            kinds("(t.a$1);", Dialect::Postgres),
            owned(&[
                (LParen, "("),
                (Word, "t"),
                (Dot, "."),
                (Word, "a$1"),
                (RParen, ")"),
                (Semicolon, ";")
            ])
        );
        assert_eq!(
            kinds(".5 1.5e-3 0x1F", Dialect::Sqlite),
            owned(&[(Number, ".5"), (Number, "1.5e-3"), (Number, "0x1F")])
        );
        assert_eq!(
            kinds("שלום_1 🎉", Dialect::Sqlite),
            owned(&[(Word, "שלום_1"), (Word, "🎉")])
        );
        assert_eq!(
            kinds("a<=-- c", Dialect::Sqlite),
            owned(&[(Word, "a"), (Op, "<="), (LineComment, "-- c")])
        );
    }
}
