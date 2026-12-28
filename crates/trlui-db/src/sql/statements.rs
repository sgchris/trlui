//! Splitting text into queries, and picking the one at the caret
//! (database spec §6.1, §6.2).

use std::ops::Range;

use super::lexer::{Token, TokenKind, blocks, lex_block};
use crate::Dialect;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Statement {
    /// With its comments and semicolon.
    pub span: Range<usize>,
    /// Sent to the database: no final semicolon, no trailing comment after it.
    pub sql: Range<usize>,
    /// `name := value`, which is never sent.
    pub definition: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AtCaret {
    Run(Statement),
    BetweenTwo,
    Definition,
    Nothing,
}

pub fn split(text: &str, d: Dialect) -> Vec<Statement> {
    let mut out = Vec::new();
    for block in blocks(text) {
        split_block(text, &lex_block(text, block, d), d, &mut out);
    }
    out
}

fn is_comment(t: &Token) -> bool {
    matches!(t.kind, TokenKind::LineComment | TokenKind::BlockComment)
}

fn split_block(text: &str, tokens: &[Token], d: Dialect, out: &mut Vec<Statement>) {
    let mut start = None; // first byte of the open statement, comments included
    let mut last_code = 0;
    let mut end = 0;
    let mut body = Body::default();
    // Index in `out` of the statement a comment on the same line still belongs to.
    let mut closed: Option<usize> = None;
    // Where the name of the open definition starts.
    let mut definition: Option<usize> = None;

    for t in tokens {
        // A definition ends with its line.
        if let Some(name) = definition
            && text[end..t.range.start].contains(['\n', '\r'])
            && let Some(from) = start.take()
        {
            out.push(Statement {
                span: from..end,
                sql: name..last_code,
                definition: true,
            });
            definition = None;
        }
        if let Some(i) = closed {
            if is_comment(t) && !text[out[i].span.end..t.range.start].contains('\n') {
                out[i].span.end = t.range.end;
                continue;
            }
            closed = None;
        }
        if t.kind == TokenKind::Semicolon && !body.open && body.depth == 0 {
            let name = definition.take();
            if let Some(start) = start
                && (name.is_some() || body.has_code())
            {
                closed = Some(out.len());
                out.push(Statement {
                    span: start..t.range.end,
                    sql: name.unwrap_or(start)..last_code,
                    definition: name.is_some(),
                });
            }
            start = None;
            body = Body::default();
            continue;
        }
        start.get_or_insert(t.range.start);
        end = t.range.end;
        if !is_comment(t) {
            last_code = t.range.end;
            if t.kind == TokenKind::VarDef && !body.has_code() {
                definition = Some(t.range.start);
            } else if definition.is_none() {
                body.feed(text, t, d);
            }
        }
    }
    if let Some(start) = start
        && (definition.is_some() || body.has_code())
    {
        out.push(Statement {
            span: start..end,
            sql: definition.unwrap_or(start)..last_code,
            definition: definition.is_some(),
        });
    }
}

/// Follows the code tokens of one statement to see when a `;` is inside a
/// `CREATE TRIGGER` or `BEGIN ATOMIC` body, or a rule's list of actions.
#[derive(Default)]
struct Body {
    /// Code tokens seen.
    count: usize,
    create: bool,
    trigger: bool,
    rule: bool,
    /// Parentheses open in a `CREATE RULE`.
    depth: usize,
    after_begin: bool,
    /// Inside a body and not yet at its `END`.
    open: bool,
    /// The last token is a `;` of the body, or opened it.
    at_statement: bool,
}

impl Body {
    fn has_code(&self) -> bool {
        self.count > 0
    }

    fn feed(&mut self, src: &str, t: &Token, d: Dialect) {
        let word = |w| t.is_word(src, w);
        let mut opened = false;
        if d == Dialect::Postgres {
            if self.count == 0 {
                self.create = word("CREATE");
            } else if self.create && !self.rule {
                self.rule = word("RULE");
                self.create = self.rule || word("OR") || word("REPLACE");
            } else if self.rule && t.kind == TokenKind::LParen {
                self.depth += 1;
            } else if self.rule && t.kind == TokenKind::RParen {
                self.depth = self.depth.saturating_sub(1);
            }
        }
        if self.open {
            // Only an `END` in place of a statement closes the body; elsewhere it
            // ends a `CASE` or is a name, such as `SET end = 1`.
            self.open = !(self.at_statement && word("END"));
        } else if d == Dialect::Sqlite {
            if self.count == 0 {
                self.create = word("CREATE");
            } else if self.create && !self.trigger {
                self.trigger = word("TRIGGER");
                self.create = self.trigger || word("TEMP") || word("TEMPORARY");
            } else if self.trigger && word("BEGIN") {
                self.open = true;
            }
        } else if self.after_begin && word("ATOMIC") {
            self.open = true;
            opened = true;
        }
        self.at_statement = opened || t.kind == TokenKind::Semicolon;
        self.after_begin = word("BEGIN");
        self.count += 1;
    }
}

pub fn at_caret(text: &str, caret: usize, d: Dialect) -> AtCaret {
    let mut caret = caret.min(text.len());
    while !text.is_char_boundary(caret) {
        caret -= 1;
    }
    let statements = split(text, d);
    let line = line_at(text, caret);
    let on =
        |line: &Range<usize>, s: &Statement| s.span.start < line.end && s.span.end > line.start;

    if !is_blank(text, &line) {
        let found = statements
            .iter()
            .find(|s| s.span.start <= caret && caret <= s.span.end)
            .or_else(|| {
                statements
                    .iter()
                    .rfind(|s| on(&line, s) && s.span.end <= caret)
            })
            .or_else(|| {
                statements
                    .iter()
                    .find(|s| on(&line, s) && s.span.start >= caret)
            });
        return run(found);
    }

    let above = (line.start > 0)
        .then(|| line_at(text, line.start - 1))
        .filter(|l| !is_blank(text, l));
    let below = text[line.start..]
        .find('\n')
        .map(|i| line_at(text, line.start + i + 1))
        .filter(|l| !is_blank(text, l));
    // The query a neighbouring line offers, or else its definition.
    let last = |l: &Range<usize>| {
        let mut queries = statements.iter().filter(|s| on(l, s));
        run(queries
            .clone()
            .rfind(|s| !s.definition)
            .or_else(|| queries.next_back()))
    };
    let first = |l: &Range<usize>| {
        let mut queries = statements.iter().filter(|s| on(l, s));
        run(queries
            .clone()
            .find(|s| !s.definition)
            .or_else(|| queries.next()))
    };
    let defines = |l: &Range<usize>| last(l) == AtCaret::Definition;
    match (above, below) {
        (Some(above), Some(below)) => match (defines(&above), defines(&below)) {
            (true, true) => AtCaret::Definition,
            (true, false) => first(&below),
            (false, true) => last(&above),
            (false, false) => AtCaret::BetweenTwo,
        },
        (Some(above), None) => last(&above),
        (None, Some(below)) => first(&below),
        (None, None) => AtCaret::Nothing,
    }
}

fn run(found: Option<&Statement>) -> AtCaret {
    match found {
        Some(s) if s.definition => AtCaret::Definition,
        Some(s) => AtCaret::Run(s.clone()),
        None => AtCaret::Nothing,
    }
}

/// The line holding byte `at`, without its `\n`.
fn line_at(text: &str, at: usize) -> Range<usize> {
    let start = text[..at].rfind('\n').map_or(0, |i| i + 1);
    let end = text[at..].find('\n').map_or(text.len(), |i| at + i);
    start..end
}

fn is_blank(text: &str, line: &Range<usize>) -> bool {
    text[line.clone()].trim().is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Put the caret at `|`, and return the SQL that would run.
    fn run_in(marked: &str, d: Dialect) -> Option<String> {
        let caret = marked.find('|').unwrap();
        let text = marked.replacen('|', "", 1);
        match at_caret(&text, caret, d) {
            AtCaret::Run(s) => Some(text[s.sql].to_string()),
            _ => None,
        }
    }

    fn run(marked: &str) -> Option<String> {
        run_in(marked, Dialect::Sqlite)
    }

    fn sqls(text: &str, d: Dialect) -> Vec<&str> {
        split(text, d).into_iter().map(|s| &text[s.sql]).collect()
    }

    #[test]
    fn caret_table() {
        let cases: &[(&str, Option<&str>)] = &[
            ("SELECT 1; SEL|ECT 2;", Some("SELECT 2")),
            ("SELECT 1;| SELECT 2;", Some("SELECT 1")),
            ("SELECT 1;  |  SELECT 2;", Some("SELECT 1")),
            ("  | SELECT 1", Some("SELECT 1")),
            ("SELECT 1\n|\nSELECT 2", None),
            ("SELECT 1\n|\n\nSELECT 2", Some("SELECT 1")),
            ("\n|\nSELECT 2", Some("SELECT 2")),
            ("SELECT 1\n\n|\n\nSELECT 2", None),
            ("SELECT ';|'", Some("SELECT ';'")),
            (
                "-- newest| first\nSELECT 1",
                Some("-- newest first\nSELECT 1"),
            ),
            ("SELECT 1; -- no|te\nSELECT 2", Some("SELECT 1")),
            (
                "SELECT a,\n  b|\nFROM t\n\nSELECT 2",
                Some("SELECT a,\n  b\nFROM t"),
            ),
            ("-- only a comment|", None),
            ("-- only a comment\n|", None),
            ("|", None),
            ("|SELECT 1", Some("SELECT 1")),
            ("SELECT 1|", Some("SELECT 1")),
        ];
        for d in [Dialect::Sqlite, Dialect::Postgres] {
            for (t, want) in cases {
                assert_eq!(run_in(t, d).as_deref(), *want, "{t:?} {d:?}");
            }
        }
    }

    #[test]
    fn between_two_is_reported() {
        let at = |t| at_caret(t, 9, Dialect::Sqlite);
        assert_eq!(at("SELECT 1\n\nSELECT 2"), AtCaret::BetweenTwo);
        assert_eq!(at("SELECT 1\n \nSELECT 2"), AtCaret::BetweenTwo);
    }

    #[test]
    fn last_query_on_the_line_above_first_on_the_line_below() {
        assert_eq!(run("SELECT 1; SELECT 2;\n|").as_deref(), Some("SELECT 2"));
        assert_eq!(run("|\nSELECT 1; SELECT 2;").as_deref(), Some("SELECT 1"));
        assert_eq!(run("SELECT 1; -- note\n|").as_deref(), Some("SELECT 1"));
    }

    #[test]
    fn a_side_without_a_query_runs_nothing() {
        assert_eq!(run("SELECT 1;\n-- note\n|"), None);
        assert_eq!(run("|\n-- note"), None);
        // A comment above a query belongs to it.
        assert_eq!(
            run("|\n-- note\nSELECT 2").as_deref(),
            Some("-- note\nSELECT 2")
        );
        // Without a semicolon the query hasn't ended, so the comment is inside it.
        assert_eq!(run("SELECT 1\n-- note|").as_deref(), Some("SELECT 1"));
    }

    #[test]
    fn comments_and_semicolons_around_queries() {
        assert_eq!(sqls("SELECT 1 -- a\n;", Dialect::Sqlite), ["SELECT 1"]);
        assert_eq!(sqls("SELECT 1 -- a", Dialect::Sqlite), ["SELECT 1"]);
        assert_eq!(sqls(";;\n;", Dialect::Sqlite), [""; 0]);
        assert_eq!(sqls("-- a; b\n/* c; */", Dialect::Sqlite), [""; 0]);
        assert_eq!(
            sqls("SELECT 1; ; SELECT 2;", Dialect::Sqlite),
            ["SELECT 1", "SELECT 2"]
        );
        let t = "SELECT 1; /* a */ -- b\n-- c\nSELECT 2; -- d";
        let spans: Vec<&str> = split(t, Dialect::Sqlite)
            .into_iter()
            .map(|s| &t[s.span])
            .collect();
        assert_eq!(spans, ["SELECT 1; /* a */ -- b", "-- c\nSELECT 2; -- d"]);
    }

    #[test]
    fn trigger_bodies_stay_whole() {
        let t = "CREATE TRIGGER x AFTER INSERT ON t BEGIN UPDATE t SET a = CASE WHEN 1 THEN 2 END; DELETE FROM u; END; SELECT 1";
        assert_eq!(split(t, Dialect::Sqlite).len(), 2);
        let t =
            "create temp trigger if not exists x before delete on t begin select 1; end; SELECT 1";
        assert_eq!(split(t, Dialect::Sqlite).len(), 2);
    }

    #[test]
    fn atomic_bodies_stay_whole() {
        let t = "CREATE FUNCTION f() RETURNS int LANGUAGE sql BEGIN ATOMIC SELECT CASE WHEN true THEN 1 END; SELECT 2; END; SELECT 3";
        assert_eq!(split(t, Dialect::Postgres).len(), 2);
    }

    #[test]
    fn rule_actions_in_parentheses_stay_whole() {
        for create in ["CREATE RULE", "create or replace rule"] {
            let rule = format!(
                "{create} r AS ON DELETE TO t DO ALSO (INSERT INTO log VALUES (1); DELETE FROM u; )"
            );
            let t = format!("{rule}; SELECT 1");
            assert_eq!(sqls(&t, Dialect::Postgres), [rule.as_str(), "SELECT 1"]);
        }
        // Elsewhere an unclosed parenthesis doesn't swallow the next query.
        assert_eq!(split("SELECT (1; SELECT 2", Dialect::Postgres).len(), 2);
    }

    #[test]
    fn a_continued_escape_string_keeps_its_escapes() {
        for between in ["\n", "\r\n", "  -- more\n  "] {
            let first = format!("SELECT E'a'{between}'b\\'; DELETE FROM t; --'{between}'c\\';'");
            let t = format!("{first}; SELECT 2");
            assert_eq!(
                sqls(&t, Dialect::Postgres),
                [first.as_str(), "SELECT 2"],
                "{t:?}"
            );
        }
        // Without a line break it isn't one string, and a plain string has no escapes.
        for t in ["SELECT E'a' 'b\\'; SELECT 2", "SELECT 'a'\n'b\\'; SELECT 2"] {
            assert_eq!(split(t, Dialect::Postgres).len(), 2, "{t:?}");
        }
    }

    #[test]
    fn transaction_begin_is_not_a_body() {
        assert_eq!(split("BEGIN; SELECT 1; END;", Dialect::Sqlite).len(), 3);
        assert_eq!(split("BEGIN; SELECT 1; END;", Dialect::Postgres).len(), 3);
    }

    #[test]
    fn non_ascii_and_crlf() {
        assert_eq!(
            run("SELECT 'שלום 🎉';\r\n\r\nSELECT |2").as_deref(),
            Some("SELECT 2")
        );
        assert_eq!(run("SELECT 'é';\r\n|\r\n").as_deref(), Some("SELECT 'é'"));
    }

    #[test]
    fn definitions_are_not_queries() {
        let t = "a := 1 -- one\nb := 'x;y'; select {{a}}\n\nselect 2";
        let got: Vec<_> = split(t, Dialect::Sqlite)
            .into_iter()
            .map(|s| (&t[s.sql], s.definition))
            .collect();
        assert_eq!(
            got,
            [
                ("a := 1", true),
                ("b := 'x;y'", true),
                ("select {{a}}", false),
                ("select 2", false)
            ]
        );
    }

    #[test]
    fn caret_near_definitions() {
        let at = |marked: &str| {
            let caret = marked.find('|').unwrap();
            at_caret(&marked.replacen('|', "", 1), caret, Dialect::Sqlite)
        };
        for t in [
            "a :=| 1",
            "a := 1 -- no|te",
            "a := 1\n|",
            "a := 1|\nselect 1",
        ] {
            assert_eq!(at(t), AtCaret::Definition, "{t:?}");
        }
        for t in [
            "a := 1\n|\nselect 1",
            "select 1\n|\na := 1",
            "a := 1\nsel|ect 1",
        ] {
            assert!(matches!(at(t), AtCaret::Run(s) if !s.definition), "{t:?}");
        }
    }

    #[test]
    fn any_caret_is_safe() {
        let t = "SELECT 'שלום'; -- 🎉\r\n\r\nSELECT 2";
        for caret in 0..=t.len() + 3 {
            at_caret(t, caret, Dialect::Sqlite);
        }
    }

    #[test]
    fn a_column_named_end_does_not_close_a_body() {
        let t = "CREATE TRIGGER x AFTER INSERT ON t BEGIN UPDATE t SET end = id WHERE id = new.id; DELETE FROM t WHERE id = 77; END; SELECT 1";
        assert_eq!(split(t, Dialect::Sqlite).len(), 2);
        let t =
            "CREATE FUNCTION f() RETURNS int BEGIN ATOMIC SELECT 1 AS end; SELECT 2; END; SELECT 3";
        assert_eq!(split(t, Dialect::Postgres).len(), 2);
        let t = "CREATE FUNCTION f() RETURNS void BEGIN ATOMIC END; SELECT 3";
        assert_eq!(split(t, Dialect::Postgres).len(), 2);
    }
}
