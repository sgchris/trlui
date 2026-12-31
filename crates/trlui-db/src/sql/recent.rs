//! The names and keywords used last, which suggestions list first.

use super::keywords::{functions, is_keyword};
use super::lexer::{TokenKind, blocks, lex_block};
use crate::Dialect;
use crate::model::Schema;

/// The list is cut here.
pub const MAX_RECENT: usize = 200;

/// Put `word` first, once whatever its case. Says whether the list changed.
pub fn remember(recent: &mut Vec<String>, word: String) -> bool {
    if recent.first() == Some(&word) {
        return false;
    }
    recent.retain(|w| !same(w, &word));
    recent.insert(0, word);
    recent.truncate(MAX_RECENT);
    true
}

fn same(a: &str, b: &str) -> bool {
    a.chars()
        .flat_map(char::to_lowercase)
        .eq(b.chars().flat_map(char::to_lowercase))
}

/// The word an edit that added `inserted` bytes before `caret` has just used:
/// one a separator now ends, or one put in whole. Only keywords, functions and
/// names of the database count, so no value is ever kept.
pub fn used_word(
    text: &str,
    caret: usize,
    inserted: usize,
    schema: &Schema,
    d: Dialect,
) -> Option<String> {
    let part = |c: char| c.is_alphanumeric() || matches!(c, '_' | '$' | '"' | '`');
    let before = text.get(..caret)?;
    // A single letter is still being typed.
    if inserted == 0 || (inserted == 1 && before.chars().next_back().is_some_and(part)) {
        return None;
    }
    let end = before.trim_end_matches(|c| !part(c)).len();
    let block = blocks(text)
        .into_iter()
        .find(|b| b.start < end && end <= b.end)?;
    let token = lex_block(text, block, d)
        .into_iter()
        .find(|t| t.range.end == end)?;
    let word = match token.kind {
        TokenKind::Word => token.text(text),
        TokenKind::QuotedIdent => token.text(text).trim_matches(['"', '`', '[', ']']),
        _ => return None,
    };
    let is = |name: &str| same(name, word);
    let known = is_keyword(word, d)
        || functions(d).iter().any(|f| is(f))
        || schema.functions.iter().any(|f| is(f))
        || schema.schemas.iter().any(|s| is(s))
        || schema
            .tables
            .iter()
            .any(|t| is(&t.name) || t.columns.iter().any(|c| is(&c.name)));
    known.then(|| word.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Table, TableColumn, TableKind};

    fn schema() -> Schema {
        Schema {
            tables: vec![Table {
                schema: None,
                name: "Orders".into(),
                kind: TableKind::Table,
                visible: true,
                columns: vec![TableColumn {
                    name: "total".into(),
                    type_name: "int".into(),
                }],
                foreign_keys: Vec::new(),
            }],
            schemas: vec!["audit".into()],
            functions: vec!["my_func".into()],
            truncated: false,
        }
    }

    /// The word recorded when the text grew by `inserted` bytes up to the `|`.
    fn used(marked: &str, inserted: usize) -> Option<String> {
        let caret = marked.find('|').unwrap();
        let text = marked.replacen('|', "", 1);
        used_word(&text, caret, inserted, &schema(), Dialect::Postgres)
    }

    #[test]
    fn a_word_counts_once_it_is_finished() {
        assert_eq!(used("select * from orders |", 1).as_deref(), Some("orders"));
        assert_eq!(used("select total,|", 1).as_deref(), Some("total"));
        assert_eq!(used("select|", 1), None, "still being typed");
        assert_eq!(used("select |", 1).as_deref(), Some("select"));
        assert_eq!(used("select my_func(|", 1).as_deref(), Some("my_func"));
        assert_eq!(used("from audit.|", 1).as_deref(), Some("audit"));
        assert_eq!(used("from \"Orders\"\n  |", 3).as_deref(), Some("Orders"));
        // Taken from the list or pasted: it is whole at once.
        assert_eq!(used("select * from Orders|", 5).as_deref(), Some("Orders"));
        assert_eq!(used("select * from orders |", 0), None, "nothing was added");
    }

    /// Only names of the database and words of SQL are kept.
    #[test]
    fn values_are_never_recorded() {
        for marked in [
            "where name = 'orders' |",
            "where name = 'total|",
            "-- orders |",
            "/* total */ |",
            "where id = 42 |",
            "where name = jane |",
            "password |x",
        ] {
            let word = used(marked, 1);
            assert!(word.as_deref() != Some("orders") && word.as_deref() != Some("total"), "{marked}");
        }
        assert_eq!(used("select * from secrets |", 1), None);
        assert_eq!(used("|", 0), None);
    }

    #[test]
    fn the_last_used_word_is_first_and_listed_once() {
        let mut recent = Vec::new();
        assert!(remember(&mut recent, "orders".into()));
        assert!(remember(&mut recent, "select".into()));
        assert!(remember(&mut recent, "ORDERS".into()));
        assert_eq!(recent, ["ORDERS", "select"]);
        assert!(!remember(&mut recent, "ORDERS".into()), "already first");
        for i in 0..MAX_RECENT + 10 {
            remember(&mut recent, format!("w{i}"));
        }
        assert_eq!(recent.len(), MAX_RECENT);
        assert_eq!(recent[0], format!("w{}", MAX_RECENT + 9));
    }
}
