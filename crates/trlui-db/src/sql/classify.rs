//! What a query does, decided from its tokens (database spec §6.3).

use super::lexer::{Token, TokenKind, blocks, lex_block};
use crate::Dialect;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Destructive {
    Drop(String),
    Truncate(String),
    DeleteAll(String),
    UpdateAll(String),
}

impl Destructive {
    /// The confirmation shown before the query runs.
    pub fn question(&self) -> String {
        let (does, name) = match self {
            Self::Drop(name) => ("drops", name),
            Self::Truncate(name) => ("empties", name),
            Self::DeleteAll(name) => ("deletes every row in", name),
            Self::UpdateAll(name) => ("changes every row in", name),
        };
        format!("This {does} `{name}`. Run it?")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TxCommand {
    Begin,
    End,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Class {
    /// Safe to run again for a download.
    pub replayable: bool,
    pub changes_data: bool,
    pub changes_schema: bool,
    pub destructive: Option<Destructive>,
    /// Not known to only read, so it is asked about before it runs.
    pub writes: bool,
    pub tx: Option<TxCommand>,
}

/// The query without its comments.
struct Code<'a> {
    src: &'a str,
    tokens: Vec<Token>,
}

impl Code<'_> {
    /// True if token `i` is this unquoted word.
    fn is(&self, i: usize, upper: &str) -> bool {
        self.tokens
            .get(i)
            .is_some_and(|t| t.is_word(self.src, upper))
    }

    fn is_any(&self, i: usize, words: &[&str]) -> bool {
        words.iter().any(|w| self.is(i, w))
    }

    fn kind(&self, i: usize) -> Option<TokenKind> {
        self.tokens.get(i).map(|t| t.kind)
    }

    /// SQLite also takes a string, as in `DELETE FROM 't'`.
    fn is_name(&self, i: usize) -> bool {
        matches!(
            self.kind(i),
            Some(TokenKind::Word | TokenKind::QuotedIdent | TokenKind::Str)
        )
    }

    /// The name, possibly dotted, starting at `i`, as typed. Words in `skip`
    /// before it are passed over, but never the last possible name.
    fn name(&self, mut i: usize, skip: &[&str]) -> Option<String> {
        while self.is_any(i, skip) && self.is_name(i + 1) {
            i += 1;
        }
        if !self.is_name(i) {
            return None;
        }
        let first = i;
        while self.kind(i + 1) == Some(TokenKind::Dot) && self.is_name(i + 2) {
            i += 2;
        }
        Some(self.src[self.tokens[first].range.start..self.tokens[i].range.end].to_string())
    }

    /// True if a `WHERE` follows `from` at its own nesting level.
    fn has_where(&self, from: usize) -> bool {
        let mut depth = 0usize;
        for i in from..self.tokens.len() {
            match self.tokens[i].kind {
                TokenKind::LParen => depth += 1,
                TokenKind::RParen if depth == 0 => return false,
                TokenKind::RParen => depth -= 1,
                _ if depth == 0 && self.is(i, "WHERE") => return true,
                _ => {}
            }
        }
        false
    }

    /// The first statement verb outside parentheses.
    fn main_verb_changes_data(&self) -> bool {
        const CHANGES: &[&str] = &["INSERT", "UPDATE", "DELETE", "MERGE", "REPLACE"];
        if !self.is(0, "WITH") {
            return self.is_any(0, CHANGES);
        }
        let mut depth = 0usize;
        for i in 0..self.tokens.len() {
            match self.tokens[i].kind {
                TokenKind::LParen => depth += 1,
                TokenKind::RParen => depth = depth.saturating_sub(1),
                _ if depth == 0 && self.is_any(i, CHANGES) => return true,
                _ if depth == 0 && self.is_any(i, &["SELECT", "VALUES"]) => return false,
                _ => {}
            }
        }
        false
    }

    /// True if token `i` begins a statement, a `WITH` body or the query after
    /// `EXPLAIN ANALYZE`. Rules out `ON DELETE`, `FOR UPDATE` and `DO UPDATE`.
    fn starts_statement(&self, i: usize) -> bool {
        i == 0
            || matches!(
                self.kind(i - 1),
                Some(TokenKind::LParen | TokenKind::RParen)
            )
            || self.is_any(i - 1, &["ANALYZE", "VERBOSE"])
    }

    fn destructive(&self) -> Option<Destructive> {
        const OBJECTS: &[&str] = &[
            "AGGREGATE",
            "COLLATION",
            "COLUMN",
            "CONCURRENTLY",
            "CONSTRAINT",
            "DATABASE",
            "DOMAIN",
            "EXISTS",
            "EXTENSION",
            "FOREIGN",
            "FUNCTION",
            "IF",
            "INDEX",
            "LANGUAGE",
            "MATERIALIZED",
            "OWNED",
            "BY",
            "POLICY",
            "PROCEDURE",
            "PUBLICATION",
            "ROLE",
            "RULE",
            "SCHEMA",
            "SEQUENCE",
            "SERVER",
            "SUBSCRIPTION",
            "TABLE",
            "TABLESPACE",
            "TEMP",
            "TEMPORARY",
            "TRIGGER",
            "TYPE",
            "USER",
            "VIEW",
            "VIRTUAL",
        ];
        if self.is(0, "TRUNCATE") {
            return self.name(1, &["TABLE", "ONLY"]).map(Destructive::Truncate);
        }
        if self.is(0, "DROP") {
            return self.name(1, OBJECTS).map(Destructive::Drop);
        }
        for i in 0..self.tokens.len() {
            if self.is(0, "ALTER") && self.is(i, "DROP") {
                // `DROP NOT NULL` names a rule of the column, not an object.
                if self.is(i + 1, "NOT") && self.is(i + 2, "NULL") {
                    let range = self.tokens[i + 1].range.start..self.tokens[i + 2].range.end;
                    return Some(Destructive::Drop(self.src[range].to_string()));
                }
                return self.name(i + 1, OBJECTS).map(Destructive::Drop);
            }
            if !self.starts_statement(i) {
                continue;
            }
            if self.is(i, "DELETE") && self.is(i + 1, "FROM") && !self.has_where(i + 2) {
                return self.name(i + 2, &["ONLY"]).map(Destructive::DeleteAll);
            }
            if self.is(i, "UPDATE") {
                // `UPDATE OR IGNORE t` (SQLite) and `UPDATE ONLY t` (PostgreSQL).
                let table = if self.is(i + 1, "OR") { i + 3 } else { i + 1 };
                if !self.has_where(table) {
                    return self.name(table, &["ONLY"]).map(Destructive::UpdateAll);
                }
            }
        }
        None
    }

    /// Anything not known to only read, so that a statement left out of these
    /// lists is asked about. A `SELECT` that calls a writing function can't be
    /// told from any other.
    fn writes(&self) -> bool {
        const READS: &[&str] = &["SELECT", "VALUES", "TABLE", "WITH", "DECLARE"];
        // Transaction, session and cursor commands, which change no data.
        const HARMLESS: &[&str] = &[
            "ABORT", "BEGIN", "CLOSE", "COMMIT", "DEALLOCATE", "DISCARD", "END", "FETCH",
            "LISTEN", "MOVE", "PREPARE", "RELEASE", "RESET", "ROLLBACK", "SAVEPOINT", "SET",
            "SHOW", "START", "UNLISTEN",
        ];
        let Some(first) = self.tokens.iter().position(|t| t.kind != TokenKind::LParen) else {
            return false;
        };
        if self.is_any(first, HARMLESS) {
            false
        } else if self.is(first, "PRAGMA") {
            self.pragma_writes(first + 1)
        } else if self.is(first, "EXPLAIN") {
            // Only `ANALYZE` runs the statement.
            let has = |words: &[&str]| (first..self.tokens.len()).any(|i| self.is_any(i, words));
            has(&["ANALYZE", "ANALYSE"]) && (self.holds_a_write() || has(&["CREATE"]))
        } else if self.is_any(first, READS) {
            self.holds_a_write()
        } else {
            true
        }
    }

    /// A write inside a query that reads, such as in a `WITH` body.
    fn holds_a_write(&self) -> bool {
        (0..self.tokens.len()).any(|i| {
            self.is_any(i, &["INSERT", "DELETE", "MERGE", "INTO"])
                // Not `FOR UPDATE` or `FOR NO KEY UPDATE`, which only lock.
                || (self.is(i, "UPDATE") && !(i > 0 && self.is_any(i - 1, &["FOR", "KEY"])))
        })
    }

    /// `name` is where the pragma's name, perhaps after a schema, begins.
    fn pragma_writes(&self, mut name: usize) -> bool {
        const READ_WITH_ARGUMENT: &[&str] = &[
            "FOREIGN_KEY_CHECK", "FOREIGN_KEY_LIST", "INDEX_INFO", "INDEX_LIST", "INDEX_XINFO",
            "INTEGRITY_CHECK", "QUICK_CHECK", "TABLE_INFO", "TABLE_XINFO",
        ];
        const ALWAYS_WRITE: &[&str] = &["INCREMENTAL_VACUUM", "OPTIMIZE", "WAL_CHECKPOINT"];
        if self.kind(name + 1) == Some(TokenKind::Dot) {
            name += 2;
        }
        let assigns = self
            .tokens
            .iter()
            .any(|t| &self.src[t.range.clone()] == "=");
        assigns
            || self.is_any(name, ALWAYS_WRITE)
            || (self.kind(name + 1) == Some(TokenKind::LParen)
                && !self.is_any(name, READ_WITH_ARGUMENT))
    }

    fn tx(&self) -> Option<TxCommand> {
        if self.is(0, "BEGIN") || (self.is(0, "START") && self.is(1, "TRANSACTION")) {
            Some(TxCommand::Begin)
        } else if self.is_any(0, &["COMMIT", "END", "ABORT"])
            || (self.is(0, "ROLLBACK") && !(0..self.tokens.len()).any(|i| self.is(i, "TO")))
        {
            Some(TxCommand::End)
        } else {
            None
        }
    }
}

pub fn classify(sql: &str, d: Dialect) -> Class {
    let tokens = blocks(sql)
        .into_iter()
        .flat_map(|block| lex_block(sql, block, d))
        .filter(|t| !matches!(t.kind, TokenKind::LineComment | TokenKind::BlockComment))
        .collect();
    let code = Code { src: sql, tokens };
    let writes = (0..code.tokens.len())
        .any(|i| code.is_any(i, &["INSERT", "UPDATE", "DELETE", "MERGE", "INTO"]));
    Class {
        replayable: code.is_any(0, &["SELECT", "VALUES", "TABLE", "WITH"]) && !writes,
        changes_data: code.main_verb_changes_data(),
        changes_schema: code.is_any(0, &["CREATE", "ALTER", "DROP"]),
        destructive: code.destructive(),
        writes: code.writes(),
        tx: code.tx(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pg(sql: &str) -> Class {
        classify(sql, Dialect::Postgres)
    }

    #[test]
    fn replayable_table() {
        for (sql, want) in [
            ("select 1", true),
            ("-- c\nSELECT 1", true),
            ("with a as (select 1) select * from a", true),
            ("values (1)", true),
            ("table t", true),
            ("select 'delete'", true),
            ("select \"update\" from t -- into x", true),
            ("select * into x from t", false),
            ("select 1 for update", false),
            (
                "with d as (delete from t returning *) select * from d",
                false,
            ),
            ("insert into t select 1", false),
            ("explain select 1", false),
            ("pragma table_info(t)", false),
            ("", false),
        ] {
            assert_eq!(pg(sql).replayable, want, "{sql}");
        }
    }

    #[test]
    fn data_and_schema_changes() {
        for (sql, data, schema) in [
            ("insert into t values (1)", true, false),
            ("update t set a = 1", true, false),
            ("replace into t values (1)", true, false),
            ("with a as (select 1) delete from t", true, false),
            ("with a as (select 1) select * from a", false, false),
            ("create table t (a)", false, true),
            ("ALTER TABLE t ADD b", false, true),
            ("drop view v", false, true),
            ("select replace(a, 'x', 'y') from t", false, false),
        ] {
            let c = pg(sql);
            assert_eq!((c.changes_data, c.changes_schema), (data, schema), "{sql}");
        }
    }

    #[test]
    fn writes_table() {
        for sql in [
            "insert into t values (1)",
            "update t set a = 1 where id = 1",
            "delete from t where id = 1",
            "merge into t using u on true when matched then delete",
            "replace into t values (1)",
            "create table t (a)",
            "alter table t add b",
            "drop view v",
            "truncate t",
            "grant select on t to bob",
            "vacuum",
            "call p()",
            "do $$ begin end $$",
            "attach database 'a.db' as a",
            "copy t from '/tmp/a'",
            "select * into x from t",
            "with d as (delete from t where 1 = 1 returning *) select * from d",
            "with a as (select 1) update t set x = 1 where y",
            "explain analyze delete from t where id = 1",
            "explain (analyze) create table x as select 1",
            "pragma user_version = 3",
            "pragma main.user_version(3)",
            "pragma wal_checkpoint",
        ] {
            assert!(pg(sql).writes, "{sql}");
        }
        for sql in [
            "",
            "select 1",
            "(select 1) union (select 2)",
            "values (1)",
            "table t",
            "with a as (select 1) select * from a",
            "select * from t for update",
            "select * from t for no key update",
            "select 'delete from t'",
            "explain delete from t",
            "explain analyze select 1",
            "show search_path",
            "pragma user_version",
            "pragma table_info(t)",
            "begin",
            "commit",
            "rollback",
            "savepoint a",
            "release a",
            "set search_path = x",
        ] {
            assert!(!pg(sql).writes, "{sql}");
        }
    }

    #[test]
    fn destructive_table() {
        use Destructive::*;
        let q = |s: &str| pg(s).destructive;
        assert_eq!(q("delete from orders"), Some(DeleteAll("orders".into())));
        assert_eq!(q("delete from orders where id = 1"), None);
        assert_eq!(
            q("update public.t set a = (select b from c where c.id = 1)"),
            Some(UpdateAll("public.t".into()))
        );
        assert_eq!(q("update only t set a = 1 where b"), None);
        assert_eq!(
            q("drop table if exists \"My T\""),
            Some(Drop("\"My T\"".into()))
        );
        assert_eq!(q("drop table type"), Some(Drop("type".into())));
        assert_eq!(q("truncate table t"), Some(Truncate("t".into())));
        assert_eq!(q("truncate only a, b"), Some(Truncate("a".into())));
        assert_eq!(
            q("with d as (delete from t returning *) select * from d where 1=1"),
            Some(DeleteAll("t".into()))
        );
        assert_eq!(
            q("with a as (select 1) update t set x = 1"),
            Some(UpdateAll("t".into()))
        );
        assert_eq!(
            q("explain analyze delete from t"),
            Some(DeleteAll("t".into()))
        );
        assert_eq!(q("alter table t drop column c"), Some(Drop("c".into())));
        assert_eq!(
            q("alter table t alter c drop not null"),
            Some(Drop("not null".into()))
        );
        assert_eq!(
            q("insert into t values (1) on conflict (id) do update set a = 1"),
            None
        );
        assert_eq!(q("select * from t for update"), None);
        assert_eq!(q("create temp table x (a int) on commit drop"), None);
        assert_eq!(
            q("create table c (p int references p on delete cascade on update cascade)"),
            None
        );
        assert_eq!(q("select 'drop table t'"), None);
        assert_eq!(
            classify(
                "create trigger x after delete on t begin delete from u; update v set a = 1; end",
                Dialect::Sqlite
            )
            .destructive,
            None
        );
    }

    #[test]
    fn where_in_comment_does_not_count() {
        assert!(
            classify("DELETE FROM t -- WHERE id = 1", Dialect::Sqlite)
                .destructive
                .is_some()
        );
    }

    #[test]
    fn questions() {
        let t = || "orders".to_string();
        assert_eq!(
            Destructive::Drop(t()).question(),
            "This drops `orders`. Run it?"
        );
        assert_eq!(
            Destructive::Truncate(t()).question(),
            "This empties `orders`. Run it?"
        );
        assert_eq!(
            Destructive::DeleteAll(t()).question(),
            "This deletes every row in `orders`. Run it?"
        );
        assert_eq!(
            Destructive::UpdateAll(t()).question(),
            "This changes every row in `orders`. Run it?"
        );
    }

    #[test]
    fn transactions() {
        use TxCommand::*;
        for (sql, want) in [
            ("begin", Some(Begin)),
            ("BEGIN IMMEDIATE", Some(Begin)),
            ("start transaction", Some(Begin)),
            ("commit", Some(End)),
            ("end", Some(End)),
            ("abort", Some(End)),
            ("rollback", Some(End)),
            ("rollback to savepoint a", None),
            ("rollback transaction to a", None),
            ("select 1", None),
        ] {
            assert_eq!(pg(sql).tx, want, "{sql}");
        }
    }

    #[test]
    fn a_table_named_like_a_string_is_still_flagged() {
        use Destructive::*;
        let q = |s| classify(s, Dialect::Sqlite).destructive;
        assert_eq!(q("delete from 't'"), Some(DeleteAll("'t'".into())));
        assert_eq!(
            q("delete from main.'t'"),
            Some(DeleteAll("main.'t'".into()))
        );
        assert_eq!(q("update 't' set a = 1"), Some(UpdateAll("'t'".into())));
        assert_eq!(q("drop table 'z'"), Some(Drop("'z'".into())));
    }

    #[test]
    fn a_bom_hides_nothing() {
        for d in [Dialect::Sqlite, Dialect::Postgres] {
            assert!(classify("\u{FEFF}delete from t", d).destructive.is_some());
            assert_eq!(classify("\u{FEFF}begin", d).tx, Some(TxCommand::Begin));
        }
    }

    #[test]
    fn a_lone_carriage_return_ends_a_comment_only_in_postgres() {
        let sql = "delete from t -- old\r where id = 1";
        assert!(classify(sql, Dialect::Sqlite).destructive.is_some());
        assert!(classify(sql, Dialect::Postgres).destructive.is_none());
    }
}
