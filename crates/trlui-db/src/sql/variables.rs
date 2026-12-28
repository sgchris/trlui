//! Variables: `name := value` above a query, used in it as `{{name}}`
//! (database spec §6.8).

use std::ops::Range;

use super::lexer::{TokenKind, lex_block, next_token, placeholders};
use super::statements::{Statement, split};
use crate::Dialect;

/// Maps a byte offset in the sent SQL to one in the editor's text.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SourceMap {
    /// Where the query starts in the text.
    start: usize,
    swaps: Vec<Swap>,
}

/// One value put in place of a placeholder.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Swap {
    sent: Range<usize>,
    text: Range<usize>,
}

impl SourceMap {
    /// A position inside a value points at its placeholder.
    pub fn offset(&self, sent: usize) -> usize {
        match self.swaps.iter().rfind(|s| s.sent.start <= sent) {
            None => self.start + sent,
            Some(s) if sent < s.sent.end => s.text.start,
            Some(s) => s.text.end + (sent - s.sent.end),
        }
    }
}

/// Nothing filled in; the SQL began at this offset.
impl From<usize> for SourceMap {
    fn from(start: usize) -> Self {
        Self {
            start,
            swaps: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Filled {
    pub sql: String,
    pub source: SourceMap,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum VariableError {
    /// In order of first use.
    #[error("{}", undefined(.0))]
    Undefined(Vec<String>),
    #[error("The value of `{0}` is missing or not finished.")]
    Unfinished(String),
    #[error("The value of `{0}` uses another variable. Write the value itself.")]
    Nested(String),
    #[error("The values of the variables split this query in two. Nothing was run.")]
    Splits,
    #[error("The value of `{0}` would end the text it is put in. Nothing was run.")]
    Closes(String),
}

fn undefined(names: &[String]) -> String {
    let quoted: Vec<String> = names.iter().map(|n| format!("`{n}`")).collect();
    match quoted.as_slice() {
        [rest @ .., last] if !rest.is_empty() => {
            format!("{} and {last} are not defined above this query.", rest.join(", "))
        }
        _ => format!("{} is not defined above this query.", quoted.concat()),
    }
}

enum Value {
    /// Written in quotes; held without them.
    Text(String),
    /// Goes in exactly as written.
    Raw(String),
}

/// The query with its placeholders filled in from the definitions above it.
pub fn fill(text: &str, query: &Statement, d: Dialect) -> Result<Filled, VariableError> {
    let tokens = lex_block(text, query.sql.clone(), d);
    let used: Vec<_> = tokens
        .iter()
        .filter(|t| !matches!(t.kind, TokenKind::LineComment | TokenKind::BlockComment))
        .flat_map(|t| placeholders(text, t.range.clone()).into_iter().map(move |p| (t, p)))
        .collect();
    if used.is_empty() {
        return Ok(Filled {
            sql: text[query.sql.clone()].to_string(),
            source: query.sql.start.into(),
        });
    }

    let definitions: Vec<Statement> = split(text, d)
        .into_iter()
        .filter(|s| s.definition && s.sql.start < query.sql.start)
        .collect();
    // The last one above the query wins.
    let find = |name: &str| {
        definitions.iter().rfind(|s| {
            let rest = text[s.sql.clone()].strip_prefix(name);
            rest.is_some_and(|r| r.trim_start_matches([' ', '\t']).starts_with(":="))
        })
    };

    let mut missing: Vec<String> = Vec::new();
    for (_, p) in &used {
        let name = &text[p.name.clone()];
        if find(name).is_none() && !missing.iter().any(|m| m == name) {
            missing.push(name.to_string());
        }
    }
    if !missing.is_empty() {
        return Err(VariableError::Undefined(missing));
    }

    let mut sql = String::new();
    let mut source = SourceMap::from(query.sql.start);
    let mut at = query.sql.start;
    // In PostgreSQL an `E'…'` string, and any `'…'` continuing it, takes `\` escapes.
    let mut escapes = false;
    let mut last_str_end = None;
    let mut next = 0;
    // Where each string or quoted name holding a value has to be in the result.
    let mut quoted: Vec<(Range<usize>, &str)> = Vec::new();
    for token in &tokens {
        let t = token.text(text);
        if token.kind == TokenKind::Str {
            let continues = last_str_end
                .is_some_and(|end| text[end..token.range.start].contains(['\n', '\r']));
            escapes = d == Dialect::Postgres
                && (t.starts_with(['e', 'E']) || (escapes && continues && t.starts_with('\'')));
            last_str_end = Some(token.range.end);
        } else if token.kind != TokenKind::LineComment {
            last_str_end = None;
        }
        // Its start in the result, and the first variable in it.
        let mut held = None;
        while let Some((owner, p)) = used.get(next)
            && owner.range == token.range
        {
            next += 1;
            let name = &text[p.name.clone()];
            let Some(definition) = find(name) else {
                continue;
            };
            let value = value(text, definition, name, d)?;
            sql.push_str(&text[at..p.range.start]);
            at = p.range.end;
            let from = sql.len();
            if token.kind != TokenKind::Var {
                held.get_or_insert((from - (p.range.start - token.range.start), name));
            }
            if token.kind == TokenKind::Var {
                let v = match value {
                    Value::Text(v) => format!("'{}'", v.replace('\'', "''")),
                    Value::Raw(v) => v,
                };
                // Kept apart from what is beside it, so `-` and `-1` make no comment.
                if merges(&sql, &v, d) {
                    sql.push(' ');
                }
                sql.push_str(&v);
                if merges(&sql, &text[at..query.sql.end], d) {
                    sql.push(' ');
                }
            } else {
                let (Value::Text(v) | Value::Raw(v)) = value;
                let quote = t.chars().find(|c| matches!(c, '\'' | '"' | '`' | '[' | '$'));
                let v = match quote {
                    Some('\'') if escapes && token.kind == TokenKind::Str => {
                        v.replace('\\', "\\\\").replace('\'', "''")
                    }
                    Some(q @ ('\'' | '"' | '`')) => v.replace(q, &format!("{q}{q}")),
                    _ => v,
                };
                sql.push_str(&v);
            }
            source.swaps.push(Swap {
                sent: from..sql.len(),
                text: p.range.clone(),
            });
        }
        if let Some((start, name)) = held {
            quoted.push((start..sql.len() + (token.range.end - at), name));
        }
    }
    sql.push_str(&text[at..query.sql.end]);

    if !matches!(
        split(&sql, d).as_slice(),
        [only] if !only.definition && only.sql == (0..sql.len())
    ) {
        return Err(VariableError::Splits);
    }
    let result = lex_block(&sql, 0..sql.len(), d);
    if let Some((_, name)) = quoted
        .iter()
        .find(|(range, _)| !result.iter().any(|t| t.range == *range))
    {
        return Err(VariableError::Closes(name.to_string()));
    }
    Ok(Filled { sql, source })
}

/// Whether `a` and `b` side by side make a token neither has, other than a longer
/// name or number.
fn merges(a: &str, b: &str, d: Dialect) -> bool {
    let joined = format!("{a}{b}");
    lex_block(&joined, 0..joined.len(), d).iter().any(|t| {
        t.range.start < a.len()
            && t.range.end > a.len()
            && !matches!(t.kind, TokenKind::Word | TokenKind::Number)
    })
}

/// The value `definition` gives `name`.
fn value(
    text: &str,
    definition: &Statement,
    name: &str,
    d: Dialect,
) -> Result<Value, VariableError> {
    let unfinished = || VariableError::Unfinished(name.to_string());
    // Lexed from after the `:=`, which may run into the value, as in `x:=-1`.
    let sql = &text[definition.sql.clone()];
    let after = definition.sql.start + sql.find(":=").map_or(sql.len(), |i| i + 2);
    let tokens: Vec<_> = lex_block(text, after..definition.sql.end, d)
        .into_iter()
        .filter(|t| !matches!(t.kind, TokenKind::LineComment | TokenKind::BlockComment))
        .collect();
    let (Some(first), Some(last)) = (tokens.first(), tokens.last()) else {
        return Err(unfinished());
    };
    if !tokens.iter().all(|t| closed(t.text(text), d)) {
        return Err(unfinished());
    }
    let range = first.range.start..last.range.end;
    if !placeholders(text, range.clone()).is_empty() {
        return Err(VariableError::Nested(name.to_string()));
    }
    let raw = &text[range];
    let quote = match first.kind {
        TokenKind::Str if raw.starts_with('\'') => Some('\''),
        TokenKind::QuotedIdent if raw.starts_with('"') => Some('"'),
        _ => None,
    };
    Ok(match quote {
        Some(q) if tokens.len() == 1 => {
            Value::Text(raw[1..raw.len() - 1].replace(&format!("{q}{q}"), &q.to_string()))
        }
        _ => Value::Raw(raw.to_string()),
    })
}

/// False for a quote that runs on past its token's end.
fn closed(token: &str, d: Dialect) -> bool {
    let longer = format!("{token} z");
    let first = longer.chars().next().unwrap_or(' ');
    next_token(&longer, first, d).1 <= token.len()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sql::statements::split;

    const BOTH: &[Dialect] = &[Dialect::Sqlite, Dialect::Postgres];

    /// Fills in the last query of `text`.
    fn filled(text: &str, d: Dialect) -> Result<String, String> {
        let query = split(text, d).pop().unwrap();
        fill(text, &query, d)
            .map(|f| f.sql)
            .map_err(|e| e.to_string())
    }

    fn check(cases: &[(&str, &str)], dialects: &[Dialect]) {
        for &d in dialects {
            for (text, want) in cases {
                assert_eq!(filled(text, d).as_deref(), Ok(*want), "{text:?} {d:?}");
            }
        }
    }

    fn check_error(cases: &[(&str, &str)], dialects: &[Dialect]) {
        for &d in dialects {
            for (text, want) in cases {
                assert_eq!(filled(text, d), Err(want.to_string()), "{text:?} {d:?}");
            }
        }
    }

    #[test]
    fn values() {
        check(
            &[
                ("c := 10 -- x\n\nselect {{c}}", "select 10"),
                (
                    "c := \"Acme\"\nselect {{c}}, 'a {{c}} b'",
                    "select 'Acme', 'a Acme b'",
                ),
                ("c := 'Acme'\nselect {{c}}", "select 'Acme'"),
                ("c := \"a -- b\" -- note\nselect {{c}}", "select 'a -- b'"),
                (
                    "c := (1, 2, 3)\nselect 1 in {{ c }}",
                    "select 1 in (1, 2, 3)",
                ),
                (
                    "t := orders\nselect * from {{t}}, \"{{t}}\"",
                    "select * from orders, \"orders\"",
                ),
                ("c := 1\nselect 'log_{{c}}_old'", "select 'log_1_old'"),
            ],
            BOTH,
        );
    }

    #[test]
    fn escaping() {
        check(
            &[
                (
                    "c := \"O'Brien\"\nselect {{c}}, 'x {{c}}'",
                    "select 'O''Brien', 'x O''Brien'",
                ),
                ("c := 'a\"b'\nselect 1 as \"{{c}}\"", "select 1 as \"a\"\"b\""),
                (
                    "c := ('a', 'b')\nselect 'in {{c}}'",
                    "select 'in (''a'', ''b'')'",
                ),
            ],
            BOTH,
        );
        check(
            &[
                (
                    "c := \"a\\b\"\nselect E'{{c}}', '{{c}}'",
                    "select E'a\\\\b', 'a\\b'",
                ),
                // A continued string keeps the escapes of the `E'…'` it continues.
                ("c := \"a\\b\"\nselect E'x'\n'{{c}}'", "select E'x'\n'a\\\\b'"),
            ],
            &[Dialect::Postgres],
        );
    }

    #[test]
    fn a_minus_never_makes_a_comment() {
        check(
            &[
                ("x := -1\nselect 5-{{x}}, 2", "select 5- -1, 2"),
                ("x:=-1\nselect 5-{{x}}, 2", "select 5- -1, 2"),
                ("x := 5 -\nselect {{x}}-1, 2", "select 5 - -1, 2"),
            ],
            BOTH,
        );
    }

    #[test]
    fn a_value_never_joins_the_text_beside_it() {
        check(
            &[
                (
                    "x := *\nselect 6/{{x}} 2 */ from t",
                    "select 6/ * 2 */ from t",
                ),
                ("c := \"b\"\nselect 'a'{{c}}", "select 'a' 'b'"),
                ("c := \"b\"\nselect x{{c}}", "select x 'b'"),
                ("x := a/\nselect {{x}}*2", "select a/ *2"),
                // Names and numbers are meant to be joined.
                ("n := 5\nselect * from tbl_{{n}}", "select * from tbl_5"),
                ("a := 1\nb := 2\nselect {{a}}{{b}}", "select 12"),
            ],
            BOTH,
        );
    }

    #[test]
    fn a_value_never_ends_the_text_it_is_in() {
        let ends = "The value of `c` would end the text it is put in. Nothing was run.";
        check_error(
            &[
                (
                    "c := \"x$$ or true or $$\"\ndelete from t where a = $${{c}}$$",
                    ends,
                ),
                ("c := \"x$\"\nselect $$a{{c}}$$", ends),
            ],
            &[Dialect::Postgres],
        );
        check_error(
            &[("c := \"a]b\"\nselect [{{c}}] from t", ends)],
            &[Dialect::Sqlite],
        );
    }

    #[test]
    fn the_last_definition_above_wins() {
        check(
            &[
                ("c := 1\nc := 2\nselect {{c}}", "select 2"),
                ("c := 1\n\nselect 0\n\nc := 2\n\nselect {{c}}", "select 2"),
                ("c := 1; select {{c}}", "select 1"),
            ],
            BOTH,
        );
    }

    #[test]
    fn comments_are_left_alone() {
        check(
            &[("select 1 /* {{no}} */, 2", "select 1 /* {{no}} */, 2")],
            BOTH,
        );
    }

    #[test]
    fn untouched_text() {
        let t = "select '{{1,2},{3,4}}', '{\"a\":true}', a[1:2]";
        check(&[(t, t)], &[Dialect::Postgres]);
    }

    #[test]
    fn errors() {
        let unfinished = "The value of `c` is missing or not finished.";
        let nested = "The value of `c` uses another variable. Write the value itself.";
        check_error(
            &[
                ("select {{a}}", "`a` is not defined above this query."),
                (
                    "select '{{b}}', {{a}}, {{b}}",
                    "`b` and `a` are not defined above this query.",
                ),
                (
                    "select {{a}}, {{b}}, {{c}}",
                    "`a`, `b` and `c` are not defined above this query.",
                ),
                ("C := 1\nselect {{c}}", "`c` is not defined above this query."),
                ("c := 1\nc := -- x\nselect {{c}}", unfinished),
                ("c := \"x\nselect {{c}}", unfinished),
                ("c := 'x''\nselect {{c}}", unfinished),
                ("a := 1\nc := {{a}}\nselect {{c}}", nested),
                ("c := '{{a}}'\nselect {{c}}", nested),
            ],
            BOTH,
        );
        check_error(
            &[(
                "c := \"$$; drop table t; --\"\nselect $${{c}}$$",
                "The values of the variables split this query in two. Nothing was run.",
            )],
            &[Dialect::Postgres],
        );
    }

    #[test]
    fn a_definition_below_is_not_seen() {
        let t = "select {{c}}\n\nc := 1";
        let query = split(t, Dialect::Sqlite).remove(0);
        assert_eq!(
            fill(t, &query, Dialect::Sqlite),
            Err(VariableError::Undefined(vec!["c".into()]))
        );
    }

    #[test]
    fn positions_map_back() {
        let t = "c := 'long value'\nselect {{c}}, oops";
        let query = split(t, Dialect::Sqlite).pop().unwrap();
        let f = fill(t, &query, Dialect::Sqlite).unwrap();
        let back = |word: &str| f.source.offset(f.sql.find(word).unwrap());
        assert_eq!(back("select"), t.find("select").unwrap());
        assert_eq!(back("value"), t.find("{{c}}").unwrap());
        assert_eq!(back("oops"), t.find("oops").unwrap());
        assert_eq!(f.source.offset(f.sql.len()), t.len());
        assert_eq!(SourceMap::from(10).offset(3), 13);
    }
}
