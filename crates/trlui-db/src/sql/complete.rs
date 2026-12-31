//! Suggestions at the caret (database spec §7), from a scan of the current query's tokens.

use std::borrow::Cow;
use std::collections::HashMap;
use std::ops::Range;

use super::keywords::{functions, is_keyword, is_reserved};
use super::lexer::{Token, TokenKind, blocks, lex_block};
use super::statements::split;
use crate::Dialect;
use crate::model::{Schema, Table, TableKind};

/// The list is cut here.
const MAX_ITEMS: usize = 50;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SuggestionKind {
    Keyword,
    Table,
    View,
    Column,
    Alias,
    Schema,
    Function,
    JoinCondition,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Suggestion {
    pub label: String,
    pub insert: String,
    pub kind: SuggestionKind,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Suggestions {
    pub replace: Range<usize>,
    pub items: Vec<Suggestion>,
}

/// What fits at `caret`, best first. `recent` are the words used last, the
/// latest first.
pub fn suggest(
    text: &str,
    caret: usize,
    schema: &Schema,
    d: Dialect,
    recent: &[String],
) -> Suggestions {
    let caret = floor_boundary(text, caret);
    let nothing = Suggestions {
        replace: caret..caret,
        items: Vec::new(),
    };
    let all = block_tokens(text, caret, d);
    if inside_literal(text, &all, caret, d) || in_variable(text, &all, caret) {
        return nothing;
    }

    // The word, or opened quoted name, being typed.
    let typed = all
        .iter()
        .position(|t| t.range.start < caret && caret <= t.range.end)
        .filter(|&i| {
            !matches!(
                all[i].kind,
                TokenKind::Op
                    | TokenKind::Comma
                    | TokenKind::Dot
                    | TokenKind::LParen
                    | TokenKind::RParen
                    | TokenKind::Semicolon
            )
        });
    let mut replace = caret..caret;
    let mut prefix = "";
    let mut quoted = false;
    if let Some(i) = typed {
        let token = &all[i];
        match token.kind {
            TokenKind::Word => {
                replace.start = token.range.start;
                prefix = &text[replace.clone()];
            }
            TokenKind::QuotedIdent => {
                // A closed name right of the caret is replaced with its quote.
                let whole = token.text(text);
                if caret == token.range.end && is_closed(whole, d) {
                    return nothing;
                }
                replace.start = token.range.start;
                if caret + 1 == token.range.end && is_closed(whole, d) {
                    replace.end = token.range.end;
                }
                prefix = &text[replace.start + 1..caret];
                quoted = true;
            }
            TokenKind::LineComment | TokenKind::BlockComment => {}
            _ => return nothing,
        }
    }

    let tokens = statement_tokens(text, &all, caret, typed, d);
    let query = Query::new(text, tokens, replace.start, schema, d);
    let mut found = Found {
        prefix,
        items: Vec::new(),
        next: 0,
        recent: recent
            .iter()
            .enumerate()
            .rev()
            .map(|(rank, word)| (word.to_lowercase(), rank))
            .collect(),
    };
    let qualified = query.collect(query.context(), d, &mut found);

    let by_rank = |a: &Candidate, b: &Candidate| {
        (a.class, a.recency, a.order, &a.label).cmp(&(b.class, b.recency, b.order, &b.label))
    };
    let mut items = found.items;
    if items.len() > MAX_ITEMS {
        items.select_nth_unstable_by(MAX_ITEMS, by_rank);
        items.truncate(MAX_ITEMS);
    }
    items.sort_by(by_rank);

    let lower = !prefix.is_empty() && !prefix.chars().any(char::is_uppercase);
    let items = items
        .into_iter()
        .map(|c| c.build(lower, quoted, qualified, d))
        .collect();
    Suggestions { replace, items }
}

/// Whether typing `typed`, which ends at `caret`, should open the list.
pub fn should_open(text: &str, caret: usize, typed: &str, d: Dialect) -> bool {
    let mut chars = typed.chars();
    let (Some(c), None) = (chars.next(), chars.next()) else {
        return false;
    };
    let caret = floor_boundary(text, caret);
    let tokens = block_tokens(text, caret, d);
    if inside_literal(text, &tokens, caret, d) || in_variable(text, &tokens, caret) {
        return false;
    }
    let mut before = tokens
        .iter()
        .rev()
        .filter(|t| t.range.start < caret && !is_comment(t));
    let Some(last) = before.next() else {
        return false;
    };
    match c {
        '.' => {
            last.kind == TokenKind::Dot
                && before
                    .next()
                    .is_some_and(|t| matches!(t.kind, TokenKind::Word | TokenKind::QuotedIdent))
        }
        ' ' => ["FROM", "JOIN", "UPDATE", "INTO", "TABLE"]
            .iter()
            .any(|w| last.is_word(text, w)),
        c if c.is_alphanumeric() || c == '_' || c == '"' => {
            matches!(last.kind, TokenKind::Word | TokenKind::QuotedIdent)
        }
        _ => false,
    }
}

fn floor_boundary(text: &str, caret: usize) -> usize {
    let mut caret = caret.min(text.len());
    while !text.is_char_boundary(caret) {
        caret -= 1;
    }
    caret
}

fn is_comment(t: &Token) -> bool {
    matches!(t.kind, TokenKind::LineComment | TokenKind::BlockComment)
}

/// Tokens of the block holding the caret; none on a blank line.
fn block_tokens(text: &str, caret: usize, d: Dialect) -> Vec<Token> {
    blocks(text)
        .into_iter()
        .find(|b| b.start <= caret && caret <= b.end)
        .map_or_else(Vec::new, |b| lex_block(text, b, d))
}

/// Whether text typed at the end of `token` would still be part of it.
fn is_closed(token: &str, d: Dialect) -> bool {
    let probe = format!("{token}x");
    lex_block(&probe, 0..probe.len(), d)
        .first()
        .is_some_and(|t| t.range.end <= token.len())
}

/// Inside a string or a comment.
fn inside_literal(text: &str, tokens: &[Token], caret: usize, d: Dialect) -> bool {
    tokens.iter().any(|t| {
        let inside = t.range.start < caret && caret < t.range.end;
        let at_end = t.range.start < caret && caret == t.range.end;
        match t.kind {
            TokenKind::LineComment => inside || at_end,
            TokenKind::Str | TokenKind::BlockComment => {
                inside || (at_end && !is_closed(t.text(text), d))
            }
            _ => false,
        }
    })
}

/// In a definition, or in a `{{name}}` closed or still being typed.
fn in_variable(text: &str, tokens: &[Token], caret: usize) -> bool {
    let defining = tokens.iter().enumerate().any(|(i, t)| {
        t.kind == TokenKind::VarDef
            && t.range.start < caret
            && !text[t.range.end..caret.max(t.range.end)].contains(['\n', '\r'])
            && !tokens[i..]
                .iter()
                .any(|t| t.kind == TokenKind::Semicolon && t.range.end <= caret)
    });
    let placeholder = tokens
        .iter()
        .any(|t| t.kind == TokenKind::Var && t.range.start < caret && caret < t.range.end);
    let opened = text[..caret].rfind("{{").is_some_and(|at| {
        text[at + 2..caret]
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | ' ' | '\t'))
    });
    defining || placeholder || opened
}

/// Code tokens of the statement at the caret, without the word being typed.
fn statement_tokens(
    text: &str,
    block: &[Token],
    caret: usize,
    typed: Option<usize>,
    d: Dialect,
) -> Vec<Token> {
    let (Some(first), Some(last)) = (block.first(), block.last()) else {
        return Vec::new();
    };
    let start = first.range.start;
    let statements = split(&text[start..last.range.end], d);
    // A `;` inside a trigger or function body doesn't end the statement.
    let ends = |t: &&Token| {
        t.kind == TokenKind::Semicolon
            && !statements
                .iter()
                .any(|s| s.sql.contains(&(t.range.start - start)))
    };
    let from = block
        .iter()
        .filter(ends)
        .map(|t| t.range.end)
        .rfind(|&end| end <= caret)
        .unwrap_or(0);
    // A definition isn't part of the query under it.
    let defined = statements
        .iter()
        .filter(|s| s.definition)
        .map(|s| start + s.span.end)
        .rfind(|&end| end <= caret);
    let from = defined.map_or(from, |end| from.max(end));
    let to = block
        .iter()
        .filter(ends)
        .map(|t| t.range.start)
        .find(|&at| at >= caret)
        .unwrap_or(text.len());
    block
        .iter()
        .enumerate()
        .filter(|&(i, t)| {
            Some(i) != typed && !is_comment(t) && t.range.start >= from && t.range.end <= to
        })
        .map(|(_, t)| t.clone())
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Clause {
    Select,
    From,
    Join,
    On,
    Where,
    GroupBy,
    Having,
    OrderBy,
    Set,
    Update,
    Into,
    Table,
    Returning,
    Limit,
    Values,
    None,
}

#[derive(Debug, PartialEq)]
enum Context {
    Start,
    TableName,
    AfterTable(Clause),
    Expression {
        clause: Clause,
        after_on: bool,
    },
    AfterExpression(Clause),
    /// After `name.` or `schema.name.`.
    Dotted(Option<String>, String),
    /// In the column list of `INSERT INTO`.
    InsertColumns(Option<String>, String),
    /// Only these words can come next.
    Words(&'static [&'static str]),
    Nothing,
}

/// A table, `WITH` name or subquery the query reads from.
struct Source<'a> {
    /// Token index, for the source a `JOIN … ON` is about.
    at: usize,
    alias: Option<String>,
    /// None for a subquery.
    name: Option<String>,
    /// Set for a `WITH` name or a subquery.
    columns: Option<Vec<String>>,
    table: Option<&'a Table>,
}

impl Source<'_> {
    fn qualifier(&self) -> Option<&str> {
        self.alias.as_deref().or(self.name.as_deref())
    }
}

/// A `WITH` name and its column names.
struct Cte {
    name: String,
    columns: Vec<String>,
}

struct Query<'a> {
    src: &'a str,
    tokens: Vec<Token>,
    /// How many tokens are left of the word being typed.
    before: usize,
    /// For each token, the `(` it is directly inside.
    parent: Vec<Option<usize>>,
    /// The `(`s open at the caret, innermost first, then the top level.
    levels: Vec<Option<usize>>,
    schema: &'a Schema,
    dialect: Dialect,
}

/// Words that can follow a table, so they aren't its alias.
const NOT_ALIASES: &[&str] = &[
    "CROSS",
    "EXCEPT",
    "FETCH",
    "FOR",
    "FULL",
    "GROUP",
    "HAVING",
    "INDEXED",
    "INNER",
    "INTERSECT",
    "JOIN",
    "LEFT",
    "LIMIT",
    "NATURAL",
    "NOT",
    "OFFSET",
    "ON",
    "ORDER",
    "OUTER",
    "RETURNING",
    "RIGHT",
    "SELECT",
    "SET",
    "UNION",
    "USING",
    "VALUES",
    "WHERE",
    "WINDOW",
    "WITH",
];

fn unquote(name: &str) -> String {
    let mut chars = name.chars();
    let close = match chars.next() {
        Some('"') => '"',
        Some('`') => '`',
        Some('\'') => '\'',
        Some('[') => ']',
        _ => return name.to_string(),
    };
    let rest = chars.as_str();
    let inner = rest.strip_suffix(close).unwrap_or(rest);
    inner.replace(&format!("{close}{close}"), &close.to_string())
}

fn same(a: &str, b: &str) -> bool {
    a.chars()
        .flat_map(char::to_lowercase)
        .eq(b.chars().flat_map(char::to_lowercase))
}

impl<'a> Query<'a> {
    fn new(
        src: &'a str,
        tokens: Vec<Token>,
        caret: usize,
        schema: &'a Schema,
        dialect: Dialect,
    ) -> Self {
        let before = tokens.iter().take_while(|t| t.range.start < caret).count();
        let mut open: Vec<usize> = Vec::new();
        let mut parent = Vec::with_capacity(tokens.len());
        let mut levels = None;
        for (i, t) in tokens.iter().enumerate() {
            if i == before {
                levels = Some(open.clone());
            }
            if t.kind == TokenKind::RParen {
                open.pop();
            }
            parent.push(open.last().copied());
            if t.kind == TokenKind::LParen {
                open.push(i);
            }
        }
        let levels = levels
            .unwrap_or(open)
            .into_iter()
            .rev()
            .map(Some)
            .chain([None])
            .collect();
        Self {
            src,
            tokens,
            before,
            parent,
            levels,
            schema,
            dialect,
        }
    }

    fn is(&self, i: usize, word: &str) -> bool {
        self.tokens
            .get(i)
            .is_some_and(|t| t.is_word(self.src, word))
    }

    fn is_any(&self, i: usize, words: &[&str]) -> bool {
        words.iter().any(|w| self.is(i, w))
    }

    fn kind(&self, i: usize) -> Option<TokenKind> {
        self.tokens.get(i).map(|t| t.kind)
    }

    fn is_name(&self, i: usize) -> bool {
        matches!(self.kind(i), Some(TokenKind::Word | TokenKind::QuotedIdent))
    }

    /// The name at `i`, as the database reads it.
    fn text(&self, i: usize) -> String {
        let name = unquote(self.tokens[i].text(self.src));
        // PostgreSQL folds a name written without quotes.
        if self.dialect == Dialect::Postgres && self.kind(i) == Some(TokenKind::Word) {
            name.to_lowercase()
        } else {
            name
        }
    }

    /// The token after the `)` closing the `(` at `open`.
    fn after_paren(&self, open: usize) -> usize {
        (open + 1..self.tokens.len())
            .find(|&i| {
                self.kind(i) == Some(TokenKind::RParen) && self.parent[i] == self.parent[open]
            })
            .map_or(self.tokens.len(), |i| i + 1)
    }

    /// Indexes of the tokens directly inside `level`.
    fn in_level(&self, level: Option<usize>) -> impl Iterator<Item = usize> + '_ {
        (level.map_or(0, |open| open + 1)..self.tokens.len())
            .filter(move |&i| self.parent[i] == level)
    }

    /// The simple names of a subquery's select list.
    fn select_list(&self, open: usize) -> Vec<String> {
        let mut out = Vec::new();
        let mut inside = false;
        let mut last: Option<usize> = None;
        let mut star = false;
        for i in self.in_level(Some(open)) {
            if self.is(i, "SELECT") {
                inside = true;
            } else if inside && (self.is(i, "FROM") || self.kind(i) == Some(TokenKind::Comma)) {
                out.extend(last.take().map(|i| self.text(i)));
                if self.is(i, "FROM") {
                    inside = false;
                }
            } else if inside {
                star |= self.tokens[i].text(self.src) == "*";
                last = (self.is_name(i) && !self.is(i, "DISTINCT")).then_some(i);
            }
        }
        if inside {
            out.extend(last.map(|i| self.text(i)));
        }
        if star { Vec::new() } else { out }
    }

    /// The names of the `WITH` lists around the caret.
    fn ctes(&self) -> Vec<Cte> {
        let mut out = Vec::new();
        for &level in &self.levels {
            let Some(with) = self.in_level(level).find(|&i| self.is(i, "WITH")) else {
                continue;
            };
            let mut i = with + 1;
            if self.is(i, "RECURSIVE") {
                i += 1;
            }
            while self.is_name(i) {
                let name = self.text(i);
                i += 1;
                let mut columns = Vec::new();
                if self.kind(i) == Some(TokenKind::LParen) {
                    let end = self.after_paren(i);
                    columns = (i + 1..end)
                        .filter(|&c| self.is_name(c))
                        .map(|c| self.text(c))
                        .collect();
                    i = end;
                }
                if !self.is(i, "AS") {
                    break;
                }
                i += 1;
                while self.is_any(i, &["NOT", "MATERIALIZED"]) {
                    i += 1;
                }
                if self.kind(i) != Some(TokenKind::LParen) {
                    break;
                }
                if columns.is_empty() {
                    columns = self.select_list(i);
                }
                out.push(Cte { name, columns });
                i = self.after_paren(i);
                if self.kind(i) != Some(TokenKind::Comma) {
                    break;
                }
                i += 1;
            }
        }
        out
    }

    fn table(&self, schema: Option<&str>, name: &str) -> Option<&'a Table> {
        let matches = |t: &&Table| {
            same(&t.name, name)
                && schema.is_none_or(|s| t.schema.as_deref().is_some_and(|own| same(own, s)))
        };
        let tables = &self.schema.tables;
        tables
            .iter()
            .find(|t| t.visible && matches(t))
            .or_else(|| tables.iter().find(matches))
    }

    /// What one level reads from.
    fn sources_of(&self, level: Option<usize>, ctes: &[Cte]) -> Vec<Source<'a>> {
        let mut out = Vec::new();
        for keyword in self.in_level(level) {
            if !self.is_any(keyword, &["FROM", "JOIN", "UPDATE", "INTO", "TABLE"]) {
                continue;
            }
            let list = self.is(keyword, "FROM");
            let mut i = keyword + 1;
            loop {
                while self.is_any(i, &["ONLY", "LATERAL"]) {
                    i += 1;
                }
                let at = i;
                let (mut schema, mut name, mut columns) = (None, None, None);
                if self.kind(i) == Some(TokenKind::LParen) {
                    columns = Some(self.select_list(i));
                    i = self.after_paren(i);
                } else if self.is_name(i) && !self.is_any(i, NOT_ALIASES) {
                    name = Some(self.text(i));
                    i += 1;
                    if self.kind(i) == Some(TokenKind::Dot) && self.is_name(i + 1) {
                        schema = name.take();
                        name = Some(self.text(i + 1));
                        i += 2;
                    }
                } else {
                    break;
                }
                let explicit = self.is(i, "AS");
                if explicit {
                    i += 1;
                }
                let mut alias = None;
                if self.is_name(i)
                    && (explicit
                        || !(self.is_any(i, NOT_ALIASES)
                            || self.kind(i) == Some(TokenKind::Word)
                                && is_reserved(&self.text(i), Dialect::Postgres)))
                {
                    alias = Some(self.text(i));
                    i += 1;
                }
                let mut table = None;
                if let Some(name) = &name {
                    let cte = schema
                        .is_none()
                        .then(|| ctes.iter().find(|c| same(&c.name, name)))
                        .flatten();
                    match cte {
                        Some(cte) => columns = Some(cte.columns.clone()),
                        None => table = self.table(schema.as_deref(), name),
                    }
                }
                out.push(Source {
                    at,
                    alias,
                    name,
                    columns,
                    table,
                });
                if !(list && self.kind(i) == Some(TokenKind::Comma)) {
                    break;
                }
                i += 1;
            }
        }
        out
    }

    /// The last clause keyword before the caret, looking outwards from its level.
    fn clause(&self) -> Clause {
        let mut end = self.before;
        for &level in &self.levels {
            for i in (level.map_or(0, |open| open + 1)..end).rev() {
                if self.parent[i] != level {
                    continue;
                }
                let found = [
                    ("SELECT", Clause::Select),
                    ("FROM", Clause::From),
                    ("JOIN", Clause::Join),
                    ("ON", Clause::On),
                    ("WHERE", Clause::Where),
                    ("HAVING", Clause::Having),
                    ("SET", Clause::Set),
                    ("UPDATE", Clause::Update),
                    ("INTO", Clause::Into),
                    ("TABLE", Clause::Table),
                    ("RETURNING", Clause::Returning),
                    ("LIMIT", Clause::Limit),
                    ("OFFSET", Clause::Limit),
                    ("VALUES", Clause::Values),
                ]
                .iter()
                .find(|(word, _)| self.is(i, word))
                .map(|&(_, clause)| clause);
                if let Some(clause) = found {
                    return clause;
                }
                if self.is(i, "BY") {
                    let group = i.checked_sub(1).is_some_and(|p| self.is(p, "GROUP"));
                    return if group {
                        Clause::GroupBy
                    } else {
                        Clause::OrderBy
                    };
                }
            }
            end = level.unwrap_or(0);
        }
        Clause::None
    }

    fn context(&self) -> Context {
        let Some(last) = self.before.checked_sub(1) else {
            return Context::Start;
        };
        let previous = last.checked_sub(1);
        if self.kind(last) == Some(TokenKind::Dot) {
            let Some(name) = previous.filter(|&p| self.is_name(p)) else {
                return Context::Nothing;
            };
            let schema = name
                .checked_sub(2)
                .filter(|&s| self.kind(s + 1) == Some(TokenKind::Dot) && self.is_name(s))
                .map(|s| self.text(s));
            return Context::Dotted(schema, self.text(name));
        }
        let clause = self.clause();
        let comma = self.kind(last) == Some(TokenKind::Comma);
        if let Some(open) = self.levels[0]
            && (comma || last == open)
            && let Some(context) = self.insert_columns(open)
        {
            return context;
        }

        let expression = |after_on| Context::Expression { clause, after_on };
        if self.kind(last) == Some(TokenKind::Word) {
            if self.is_any(last, &["FROM", "JOIN", "UPDATE", "INTO", "TABLE"]) {
                return Context::TableName;
            }
            if self.is_any(last, &["ORDER", "GROUP"]) {
                return Context::Words(&["BY"]);
            }
            if self.is_any(last, &["LEFT", "RIGHT", "INNER", "FULL", "CROSS"]) {
                return Context::Words(&["JOIN"]);
            }
            if self.is(last, "INSERT") {
                return Context::Words(&["INTO"]);
            }
            if self.is(last, "DELETE") {
                return Context::Words(&["FROM"]);
            }
            if self.is_any(last, &["UNION", "EXCEPT", "INTERSECT", "EXPLAIN"]) {
                return Context::Start;
            }
            if self.is_any(last, &["AS", "LIMIT", "OFFSET", "VALUES", "WITH"]) {
                return Context::Nothing;
            }
            if self.is(last, "ON") {
                return expression(true);
            }
            if self.is_any(
                last,
                &[
                    "SELECT",
                    "WHERE",
                    "AND",
                    "OR",
                    "HAVING",
                    "BY",
                    "SET",
                    "NOT",
                    "DISTINCT",
                    "CASE",
                    "WHEN",
                    "THEN",
                    "ELSE",
                    "BETWEEN",
                    "LIKE",
                    "ILIKE",
                    "IN",
                    "IS",
                    "RETURNING",
                ],
            ) {
                return expression(false);
            }
        }
        if comma {
            return match clause {
                Clause::From | Clause::Join => Context::TableName,
                Clause::Limit => Context::Nothing,
                _ => expression(false),
            };
        }
        match self.kind(last) {
            Some(TokenKind::LParen) => {
                if previous.is_some_and(|p| self.is_any(p, &["FROM", "JOIN", "AS"])) {
                    Context::Start
                } else {
                    expression(false)
                }
            }
            Some(TokenKind::Op) => {
                // `*` in a select list or in `count(*)` stands for the columns.
                let star = self.tokens[last].text(self.src) == "*"
                    && previous.is_some_and(|p| {
                        self.is_any(p, &["SELECT", "DISTINCT"])
                            || matches!(
                                self.kind(p),
                                Some(TokenKind::Comma | TokenKind::LParen | TokenKind::Dot)
                            )
                    });
                if star {
                    Context::AfterExpression(clause)
                } else {
                    expression(false)
                }
            }
            // The `)` closing a `WITH` list's last query.
            Some(TokenKind::RParen) if clause == Clause::None => Context::Start,
            _ => match clause {
                Clause::From | Clause::Join | Clause::Update | Clause::Into | Clause::Table => {
                    Context::AfterTable(clause)
                }
                Clause::None => Context::Nothing,
                _ => Context::AfterExpression(clause),
            },
        }
    }

    /// `INSERT INTO [schema.]name (` with its `(` at `open`.
    fn insert_columns(&self, open: usize) -> Option<Context> {
        let name = open.checked_sub(1).filter(|&n| self.is_name(n))?;
        let (schema, keyword) = match name.checked_sub(2) {
            Some(s) if self.kind(s + 1) == Some(TokenKind::Dot) => {
                (Some(self.text(s)), s.checked_sub(1)?)
            }
            _ => (None, name.checked_sub(1)?),
        };
        self.is(keyword, "INTO")
            .then(|| Context::InsertColumns(schema, self.text(name)))
    }

    /// Adds what fits the context. Returns whether hidden tables need their schema.
    fn collect(&self, context: Context, d: Dialect, out: &mut Found<'a, '_>) -> bool {
        match context {
            Context::Nothing => {}
            Context::Words(words) => out.keywords(words),
            Context::Start => {
                out.keywords(&[
                    "SELECT",
                    "INSERT INTO",
                    "UPDATE",
                    "DELETE FROM",
                    "WITH",
                    "CREATE",
                    "ALTER",
                    "DROP",
                    "EXPLAIN",
                    "BEGIN",
                    "COMMIT",
                    "ROLLBACK",
                    "VALUES",
                ]);
                out.keywords(match d {
                    Dialect::Sqlite => &["PRAGMA"],
                    Dialect::Postgres => &["SHOW", "TRUNCATE"],
                });
            }
            Context::TableName => {
                for table in &self.schema.tables {
                    out.table(table);
                }
                for cte in self.ctes() {
                    out.push(2, cte.name.into(), SuggestionKind::Table, Detail::With);
                }
                for schema in &self.schema.schemas {
                    out.push(3, schema.into(), SuggestionKind::Schema, Detail::None);
                }
                return true;
            }
            Context::AfterTable(clause) => match clause {
                Clause::Update => out.keywords(&["SET", "AS"]),
                Clause::Into => out.keywords(&["VALUES", "SELECT", "DEFAULT VALUES"]),
                Clause::Table => {}
                _ => out.keywords(&[
                    "WHERE",
                    "JOIN",
                    "LEFT JOIN",
                    "GROUP BY",
                    "ORDER BY",
                    "LIMIT",
                    "AS",
                    "ON",
                ]),
            },
            Context::AfterExpression(clause) => out.keywords(match clause {
                Clause::Select => &["FROM", "AS"],
                Clause::Where | Clause::Having => &[
                    "AND", "OR", "IN", "IS", "LIKE", "BETWEEN", "NOT", "GROUP BY", "ORDER BY",
                    "LIMIT",
                ],
                Clause::On => &[
                    "AND",
                    "OR",
                    "WHERE",
                    "JOIN",
                    "LEFT JOIN",
                    "IN",
                    "IS",
                    "LIKE",
                    "GROUP BY",
                    "ORDER BY",
                    "LIMIT",
                ],
                Clause::OrderBy => &["ASC", "DESC", "LIMIT", "NULLS FIRST", "NULLS LAST"],
                Clause::GroupBy => &["HAVING", "ORDER BY", "LIMIT"],
                Clause::Set => &["WHERE", "RETURNING"],
                Clause::Values => &["RETURNING", "ON CONFLICT"],
                _ => &[],
            }),
            Context::InsertColumns(schema, name) => {
                if let Some(table) = self.table(schema.as_deref(), &name) {
                    let used: Vec<String> = self
                        .in_level(self.levels[0])
                        .filter(|&i| self.is_name(i))
                        .map(|i| self.text(i))
                        .collect();
                    for column in &table.columns {
                        if !used.iter().any(|u| same(u, &column.name)) {
                            out.column(table, column);
                        }
                    }
                }
            }
            Context::Dotted(schema, name) => return self.dotted(schema, &name, out),
            Context::Expression { clause, after_on } => self.expression(clause, after_on, d, out),
        }
        false
    }

    fn sources(&self, ctes: &[Cte]) -> Vec<Source<'a>> {
        self.levels
            .iter()
            .flat_map(|&level| self.sources_of(level, ctes))
            .collect()
    }

    fn source_columns(&self, source: &Source<'a>, out: &mut Found<'a, '_>) {
        if let Some(table) = source.table {
            for column in &table.columns {
                out.column(table, column);
            }
        }
        for column in source.columns.iter().flatten() {
            let from = source.qualifier().unwrap_or_default().to_string();
            out.ordered(
                column.clone().into(),
                SuggestionKind::Column,
                Detail::Of(from),
            );
        }
    }

    /// Columns after `alias.` or `table.`, or tables after `schema.`.
    fn dotted(&self, schema: Option<String>, name: &str, out: &mut Found<'a, '_>) -> bool {
        if let Some(schema) = schema {
            if let Some(table) = self.table(Some(&schema), name) {
                for column in &table.columns {
                    out.column(table, column);
                }
            }
            return false;
        }
        let mut sources = self.sources(&self.ctes());
        // The `schema.` being typed also reads as a table of that name.
        sources.retain(|s| s.table.is_some() || s.columns.is_some());
        let named = |wanted: &Option<String>| wanted.as_deref().is_some_and(|w| same(w, name));
        let source = sources
            .iter()
            .find(|s| named(&s.alias))
            .or_else(|| sources.iter().find(|s| named(&s.name)));
        if let Some(source) = source {
            self.source_columns(source, out);
            return false;
        }
        let mut in_schema = self
            .schema
            .tables
            .iter()
            .filter(|t| t.schema.as_deref().is_some_and(|s| same(s, name)))
            .peekable();
        if in_schema.peek().is_some() {
            for table in in_schema {
                out.table(table);
            }
        } else if let Some(table) = self.table(None, name) {
            for column in &table.columns {
                out.column(table, column);
            }
        }
        false
    }

    fn expression(&self, clause: Clause, after_on: bool, d: Dialect, out: &mut Found<'a, '_>) {
        let sources = self.sources(&self.ctes());
        if after_on {
            self.join_conditions(&sources, d, out);
        }
        for source in &sources {
            self.source_columns(source, out);
        }
        for source in &sources {
            if let Some(alias) = &source.alias {
                let of = source.name.clone().unwrap_or_else(|| "subquery".into());
                out.ordered(alias.clone().into(), SuggestionKind::Alias, Detail::Of(of));
            }
        }
        let builtin = functions(d).iter().map(|f| Cow::Borrowed(*f));
        for function in builtin {
            out.ordered(function, SuggestionKind::Function, Detail::Builtin);
        }
        for function in &self.schema.functions {
            if !is_keyword(function, d) && !functions(d).iter().any(|f| same(f, function)) {
                out.ordered(function.into(), SuggestionKind::Function, Detail::User);
            }
        }
        let keywords: &[&str] = match clause {
            Clause::Select => &["*", "DISTINCT", "CASE", "NULL"],
            _ => &["NOT", "EXISTS", "CASE", "NULL", "TRUE", "FALSE"],
        };
        out.keywords(keywords);
        if sources.is_empty() {
            for table in &self.schema.tables {
                for column in &table.columns {
                    out.column(table, column);
                }
            }
        }
    }

    /// Foreign keys between the table being joined and the ones before it.
    fn join_conditions(&self, sources: &[Source], d: Dialect, out: &mut Found<'a, '_>) {
        let level = self.levels[0];
        let here: Vec<&Source> = sources
            .iter()
            .filter(|s| self.parent.get(s.at) == Some(&level) && s.at < self.before)
            .collect();
        let Some((joined, others)) = here.split_last() else {
            return;
        };
        for other in others {
            for (from, to) in [(other, joined), (joined, other)] {
                let (Some(table), Some(target)) = (from.table, to.table) else {
                    continue;
                };
                let (Some(left), Some(right)) = (from.qualifier(), to.qualifier()) else {
                    continue;
                };
                let keys = table.foreign_keys.iter().filter(|k| {
                    same(&k.ref_table, &target.name)
                        && k.ref_schema
                            .as_deref()
                            .is_none_or(|s| target.schema.as_deref().is_none_or(|t| same(s, t)))
                });
                for key in keys {
                    let condition: Vec<String> = key
                        .columns
                        .iter()
                        .zip(&key.ref_columns)
                        .map(|(a, b)| {
                            format!(
                                "{}.{} = {}.{}",
                                quote(left, d),
                                quote(a, d),
                                quote(right, d),
                                quote(b, d)
                            )
                        })
                        .collect();
                    out.ordered(
                        condition.join(" AND ").into(),
                        SuggestionKind::JoinCondition,
                        Detail::Of("foreign key".into()),
                    );
                }
            }
        }
    }
}

enum Detail<'a> {
    None,
    With,
    Builtin,
    User,
    Of(String),
    Column(&'a str, &'a str),
    Table(Option<&'a str>, bool),
}

struct Candidate<'a> {
    /// 0 for a prefix match, 1 for a match at a word part.
    class: u8,
    /// How many words were used since this one; high for one not used lately.
    recency: usize,
    order: u32,
    label: Cow<'a, str>,
    kind: SuggestionKind,
    detail: Detail<'a>,
}

impl Candidate<'_> {
    fn build(self, lower: bool, quoted: bool, qualified: bool, d: Dialect) -> Suggestion {
        use SuggestionKind as K;
        let mut label = self.label.into_owned();
        let built_in = matches!(self.detail, Detail::Builtin);
        if lower && (self.kind == K::Keyword || built_in) {
            label = label.to_lowercase();
        }
        let name = |n: &str| {
            if quoted {
                format!("\"{}\"", n.replace('"', "\"\""))
            } else {
                quote(n, d)
            }
        };
        let insert = match self.kind {
            K::Keyword | K::Function | K::JoinCondition => label.clone(),
            _ => match self.detail {
                Detail::Table(Some(schema), false) if qualified => {
                    format!("{}.{}", quote(schema, d), name(&label))
                }
                _ => name(&label),
            },
        };
        let detail = match self.detail {
            Detail::None => String::new(),
            Detail::With => "WITH".into(),
            Detail::Builtin | Detail::User => "function".into(),
            Detail::Of(of) => of,
            Detail::Column("", table) => table.into(),
            Detail::Column(kind, table) => format!("{kind} · {table}"),
            Detail::Table(schema, _) => schema.unwrap_or_default().into(),
        };
        Suggestion {
            label,
            insert,
            kind: self.kind,
            detail,
        }
    }
}

/// `name`, quoted if the database wouldn't read it back as written.
fn quote(name: &str, d: Dialect) -> String {
    let mut chars = name.chars();
    let plain = chars.next().is_some_and(|c| c.is_alphabetic() || c == '_')
        && chars.all(|c| c.is_alphanumeric() || c == '_' || c == '$')
        && !(d == Dialect::Postgres && name.chars().any(char::is_uppercase))
        && !is_reserved(name, d);
    if plain {
        name.into()
    } else {
        format!("\"{}\"", name.replace('"', "\"\""))
    }
}

/// How `label` matches what was typed, ignoring case.
fn match_class(label: &str, prefix: &str) -> Option<u8> {
    let starts = |s: &str| {
        let mut rest = s.chars().flat_map(char::to_lowercase);
        prefix
            .chars()
            .flat_map(char::to_lowercase)
            .all(|c| rest.next() == Some(c))
    };
    if starts(label) {
        return Some(0);
    }
    let mut before: Option<char> = None;
    for (i, c) in label.char_indices() {
        let part = before.is_some_and(|p| p == '_' || p.is_lowercase() && c.is_uppercase());
        if part && starts(&label[i..]) {
            return Some(1);
        }
        before = Some(c);
    }
    None
}

/// Candidates matching what was typed. Only those are kept, so a large schema
/// costs little.
struct Found<'a, 'p> {
    prefix: &'p str,
    items: Vec<Candidate<'a>>,
    next: u32,
    /// Lowercased words used lately, with how many were used since.
    recent: HashMap<String, usize>,
}

impl<'a> Found<'a, '_> {
    fn push(&mut self, order: u32, label: Cow<'a, str>, kind: SuggestionKind, detail: Detail<'a>) {
        if let Some(class) = match_class(&label, self.prefix) {
            let recency = self.recency(&label, kind);
            self.items.push(Candidate {
                class,
                recency,
                order,
                label,
                kind,
                detail,
            });
        }
    }

    /// A keyword of two words goes by its first.
    fn recency(&self, label: &str, kind: SuggestionKind) -> usize {
        // The condition of a foreign key stays on top.
        if kind == SuggestionKind::JoinCondition {
            return 0;
        }
        if self.recent.is_empty() {
            return usize::MAX;
        }
        let word = label.split(' ').next().unwrap_or(label).to_lowercase();
        self.recent.get(&word).copied().unwrap_or(usize::MAX)
    }

    /// Ranked in the order added.
    fn ordered(&mut self, label: Cow<'a, str>, kind: SuggestionKind, detail: Detail<'a>) {
        self.next += 1;
        self.push(self.next, label, kind, detail);
    }

    fn keywords(&mut self, words: &[&'static str]) {
        for word in words {
            self.ordered((*word).into(), SuggestionKind::Keyword, Detail::None);
        }
    }

    fn column(&mut self, table: &'a Table, column: &'a crate::model::TableColumn) {
        self.ordered(
            column.name.as_str().into(),
            SuggestionKind::Column,
            Detail::Column(&column.type_name, &table.name),
        );
    }

    fn table(&mut self, table: &'a Table) {
        let (order, kind) = match table.kind {
            TableKind::Table => (0, SuggestionKind::Table),
            TableKind::View => (1, SuggestionKind::View),
        };
        self.push(
            order,
            table.name.as_str().into(),
            kind,
            Detail::Table(table.schema.as_deref(), table.visible),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{ForeignKey, Table, TableColumn, TableKind};

    fn table(schema: Option<&str>, name: &str, visible: bool, columns: &[&str]) -> Table {
        Table {
            schema: schema.map(Into::into),
            name: name.into(),
            kind: TableKind::Table,
            visible,
            columns: columns
                .iter()
                .map(|c| TableColumn {
                    name: (*c).into(),
                    type_name: "text".into(),
                })
                .collect(),
            foreign_keys: Vec::new(),
        }
    }

    fn schema() -> Schema {
        let mut orders = table(
            None,
            "orders",
            true,
            &["id", "customer_id", "total", "created_at"],
        );
        orders.foreign_keys.push(ForeignKey {
            columns: vec!["customer_id".into()],
            ref_schema: None,
            ref_table: "customers".into(),
            ref_columns: vec!["id".into()],
        });
        let mut recent = table(None, "recent_orders", true, &["id"]);
        recent.kind = TableKind::View;
        Schema {
            tables: vec![
                table(None, "customers", true, &["id", "name", "is_customer"]),
                orders,
                recent,
                table(Some("audit"), "log", false, &["id", "message"]),
                table(None, "MixedCase", true, &["id"]),
            ],
            schemas: vec!["audit".into()],
            functions: Vec::new(),
            truncated: false,
        }
    }

    fn at_in(marked: &str, d: Dialect) -> Suggestions {
        let caret = marked.find('|').unwrap();
        suggest(&marked.replacen('|', "", 1), caret, &schema(), d, &[])
    }

    /// The labels at `|`, with `recent` as the words used last.
    fn after(recent: &[&str], marked: &str) -> Vec<String> {
        let caret = marked.find('|').unwrap();
        let recent: Vec<String> = recent.iter().map(|w| w.to_string()).collect();
        let text = marked.replacen('|', "", 1);
        let found = suggest(&text, caret, &schema(), Dialect::Sqlite, &recent);
        found.items.into_iter().map(|s| s.label).collect()
    }

    #[test]
    fn recently_used_words_come_first() {
        let tables = after(&["ORDERS", "log"], "select * from |");
        assert_eq!(&tables[..2], ["orders", "log"]);
        assert_eq!(after(&["name"], "select | from customers")[0], "name");
        assert_eq!(after(&["update"], "|")[0], "UPDATE");
        // A two-word keyword goes by its first word.
        assert_eq!(after(&["group"], "select * from customers |")[0], "GROUP BY");
        // What the typed letters begin still comes before what only holds them.
        let columns = after(&["is_customer"], "select cu| from customers");
        assert!(
            columns.iter().position(|l| l == "is_customer")
                > columns.iter().position(|l| l == "current_date"),
            "{columns:?}"
        );
    }

    fn at(marked: &str) -> Suggestions {
        at_in(marked, Dialect::Sqlite)
    }

    fn labels(marked: &str) -> Vec<String> {
        at(marked).items.into_iter().map(|i| i.label).collect()
    }

    fn insert_of(marked: &str, label: &str, d: Dialect) -> String {
        let s = at_in(marked, d);
        let found = s.items.iter().find(|i| i.label == label);
        found
            .unwrap_or_else(|| panic!("no {label}: {s:?}"))
            .insert
            .clone()
    }

    #[test]
    fn nothing_in_definitions_and_placeholders() {
        for t in [
            "a := se|",
            "a := \"cu|",
            "select {{se|",
            "select {{se|}}",
            "select {{ se|",
        ] {
            assert!(labels(t).is_empty(), "{t:?}");
            let caret = t.find('|').unwrap();
            let text = t.replacen('|', "", 1);
            assert!(
                !should_open(&text, caret, &text[caret - 1..caret], Dialect::Sqlite),
                "{t:?}"
            );
        }
        // A definition isn't part of the query under it.
        assert_eq!(labels("a := 1\nselect * from |"), labels("select * from |"));
        assert_eq!(
            labels("select * from customers where id = {{a}} |"),
            labels("select * from customers where id = 1 |")
        );
    }

    fn opens(marked: &str, typed: &str) -> bool {
        let caret = marked.find('|').unwrap();
        should_open(&marked.replacen('|', "", 1), caret, typed, Dialect::Sqlite)
    }

    #[test]
    fn after_from_there_are_tables_and_no_columns() {
        for t in [
            "select * from |",
            "select * from customers join |",
            "update |",
            "insert into |",
            "select * from customers, |",
            "SELECT * FROM cu|",
        ] {
            let s = at(t);
            assert!(
                s.items.iter().all(|i| i.kind != SuggestionKind::Column),
                "{t}"
            );
            assert!(s.items.iter().any(|i| i.label == "customers"), "{t}");
        }
    }

    #[test]
    fn uses_tables_after_the_caret() {
        let s = at("select na| from customers");
        assert_eq!(s.items[0].label, "name");
        assert_eq!(s.replace, 7..9);
    }

    #[test]
    fn keeps_the_part_right_of_the_caret() {
        assert_eq!(at("select na|me from customers").replace, 7..9);
    }

    #[test]
    fn start_of_query() {
        assert_eq!(labels("sel|")[0], "select");
        assert_eq!(labels("SEL|")[0], "SELECT");
        assert!(labels("|").contains(&"INSERT INTO".into()));
        assert_eq!(labels("select 1; sel|")[0], "select");
    }

    #[test]
    fn after_table() {
        let l = labels("select * from customers |");
        assert_eq!(l[0], "WHERE");
        assert!(l.contains(&"ORDER BY".into()));
        assert_eq!(labels("update customers |")[0], "SET");
    }

    #[test]
    fn after_an_expression() {
        assert_eq!(labels("select name |")[0], "FROM");
        assert_eq!(labels("select * |")[0], "FROM");
        assert_eq!(labels("select * from customers where id = 1 |")[0], "AND");
        assert_eq!(labels("select * from customers order by name |")[0], "ASC");
        assert_eq!(labels("select * from customers order |"), ["BY"]);
    }

    #[test]
    fn expression_columns_then_aliases() {
        let l = labels("select * from customers c where |");
        assert_eq!(l[..4], ["id", "name", "is_customer", "c"]);
        assert!(l.contains(&"COUNT".into()));
        // With no table yet: functions first, then every column with its table.
        let s = at("select |");
        assert_eq!(s.items[0].kind, SuggestionKind::Function);
        let s = at("select mess|");
        assert_eq!(s.items[0].detail, "text · log");
    }

    #[test]
    fn alias_dot() {
        assert_eq!(
            labels("select o.| from orders o join customers c on true"),
            ["id", "customer_id", "total", "created_at"]
        );
        assert_eq!(labels("select customers.na| from customers"), ["name"]);
    }

    #[test]
    fn schema_dot() {
        assert_eq!(labels("select * from audit.|"), ["log"]);
        assert_eq!(
            insert_of("select * from audit.|", "log", Dialect::Postgres),
            "log"
        );
    }

    #[test]
    fn insert_columns_skip_used() {
        assert_eq!(
            labels("insert into customers (id, |"),
            ["name", "is_customer"]
        );
    }

    #[test]
    fn join_condition_first() {
        assert_eq!(
            at("select * from orders o join customers c on |").items[0].insert,
            "o.customer_id = c.id"
        );
        assert_eq!(
            at("select * from customers join orders on |").items[0].insert,
            "orders.customer_id = customers.id"
        );
    }

    #[test]
    fn word_part_match() {
        assert_eq!(labels("select cust| from customers")[0], "is_customer");
    }

    #[test]
    fn quoting() {
        assert_eq!(
            insert_of("select * from mixed|", "MixedCase", Dialect::Postgres),
            "\"MixedCase\""
        );
        assert_eq!(
            insert_of("select * from lo|", "log", Dialect::Postgres),
            "audit.log"
        );
        assert_eq!(
            insert_of("select * from \"Mix|\"", "MixedCase", Dialect::Sqlite),
            "\"MixedCase\""
        );
        assert_eq!(at("select * from \"Mix|\"").replace, 14..19);
    }

    #[test]
    fn unquoted_names_of_the_query_are_folded_in_postgres() {
        let first = |t: &str| at_in(t, Dialect::Postgres).items[0].insert.clone();
        assert_eq!(
            first("SELECT * FROM Orders O JOIN Customers C ON |"),
            "o.customer_id = c.id"
        );
        assert_eq!(
            insert_of("select * from orders O where |", "o", Dialect::Postgres),
            "o"
        );
        assert_eq!(
            insert_of("with Recent as (select 1 as Total) select * from |", "recent", Dialect::Postgres),
            "recent"
        );
        assert_eq!(
            first("with r as (select 1 as Total) select r.| from r"),
            "total"
        );
        // Quoted names keep their case, and SQLite folds nothing.
        assert_eq!(
            insert_of("select * from orders \"O\" where |", "O", Dialect::Postgres),
            "\"O\""
        );
        assert_eq!(
            insert_of("select * from orders O where |", "O", Dialect::Sqlite),
            "O"
        );
    }

    #[test]
    fn nothing_in_strings_or_comments() {
        assert!(labels("select 'fr|'").is_empty());
        assert!(labels("select 'fr|").is_empty());
        assert!(labels("-- fr|").is_empty());
        assert!(labels("/* fr| */").is_empty());
        assert!(!labels("select 'a' |").is_empty());
        assert!(labels("select 1|").is_empty());
    }

    #[test]
    fn other_queries_do_not_leak() {
        assert!(
            !labels("select * from orders\n\nselect | from customers").contains(&"total".into())
        );
        assert!(!labels("select * from orders; select | from customers").contains(&"total".into()));
    }

    #[test]
    fn with_names_and_subqueries() {
        assert!(labels("with a as (select id from orders) select * from |").contains(&"a".into()));
        assert_eq!(
            labels("with a as (select id, total as t from orders) select a.| from a"),
            ["id", "t"]
        );
        let inner = labels("select * from customers where id in (select | from orders)");
        assert_eq!(inner[0], "id");
        assert_eq!(inner[1], "customer_id");
        assert!(inner.contains(&"is_customer".into()));
        assert_eq!(
            labels("select s.| from (select name from customers) as s"),
            ["name"]
        );
    }

    #[test]
    fn opens_after_from_space_not_after_other_spaces() {
        assert!(opens("select * from |", " "));
        assert!(opens("o.|", "."));
        assert!(opens("s|", "s"));
        assert!(!opens("select 1 |", " "));
        assert!(!opens("select 1|", "1"));
        assert!(!opens("select 'a|", "a"));
        assert!(!opens("select|", "select"));
    }

    #[test]
    fn any_caret_is_safe() {
        let t = "with é as (select 'ש' from \"a\n) select é.| ( , . from";
        for d in [Dialect::Sqlite, Dialect::Postgres] {
            for caret in 0..=t.len() + 2 {
                suggest(t, caret, &schema(), d, &[]);
                should_open(t, caret, " ", d);
            }
        }
    }

    #[test]
    #[cfg_attr(debug_assertions, ignore = "timing: run with --release")]
    fn large_schema_is_fast() {
        let columns: Vec<String> = (0..20).map(|c| format!("column_{c}")).collect();
        let names: Vec<&str> = columns.iter().map(String::as_str).collect();
        let schema = Schema {
            tables: (0..5000)
                .map(|i| table(None, &format!("table_{i}"), true, &names))
                .collect(),
            ..Schema::default()
        };
        for t in ["select ", "select col", "select * from "] {
            let start = std::time::Instant::now();
            let s = suggest(t, t.len(), &schema, Dialect::Sqlite, &[]);
            assert_eq!(s.items.len(), 50, "{t}");
            assert!(
                start.elapsed().as_millis() < 20,
                "{t}: {:?}",
                start.elapsed()
            );
        }
    }
}
