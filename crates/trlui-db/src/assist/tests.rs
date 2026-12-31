use super::*;
use crate::model::{ForeignKey, Table, TableColumn, TableKind};

fn table(schema: Option<&str>, name: &str, columns: &[(&str, &str)]) -> Table {
    Table {
        schema: schema.map(String::from),
        name: name.into(),
        kind: TableKind::Table,
        visible: true,
        columns: columns
            .iter()
            .map(|(name, type_name)| TableColumn {
                name: (*name).into(),
                type_name: (*type_name).into(),
            })
            .collect(),
        foreign_keys: vec![],
    }
}

fn schema(tables: Vec<Table>) -> Schema {
    Schema { tables, ..Schema::default() }
}

fn asked(question: &str) -> Asked<'_> {
    Asked {
        question,
        marked: None,
        statement: None,
        query: "",
        failed: None,
        schema: SchemaPart::Known,
    }
}

#[test]
fn the_system_prompt_is_one_plain_line_naming_the_dialect() {
    for (dialect, name) in [(Dialect::Postgres, "PostgreSQL"), (Dialect::Sqlite, "SQLite")] {
        let prompt = system_prompt(dialect);
        assert!(prompt.contains(name), "{prompt}");
        assert!(!prompt.contains(['\n', '\r', '"', '%', '^', '&', '|', '<', '>']), "{prompt}");
    }
}

#[test]
fn a_table_is_one_line_with_its_keys() {
    let mut orders = table(Some("public"), "orders", &[("id", "bigint"), ("customer_id", "bigint")]);
    orders.foreign_keys.push(ForeignKey {
        columns: vec!["customer_id".into()],
        ref_schema: Some("public".into()),
        ref_table: "customers".into(),
        ref_columns: vec!["id".into()],
    });
    let mut hidden = table(Some("audit"), "events", &[("at", "")]);
    hidden.visible = false;
    hidden.kind = TableKind::View;
    assert_eq!(
        schema_text(&schema(vec![orders, hidden])),
        "orders(id bigint, customer_id bigint) FK (customer_id) -> public.customers(id)\n\
         view audit.events(at)\n"
    );
}

#[test]
fn a_big_schema_is_cut_at_a_table_and_says_so() {
    let wide: Vec<(String, String)> = (0..50).map(|i| (format!("column_{i}"), "text".into())).collect();
    let columns: Vec<(&str, &str)> = wide.iter().map(|(n, t)| (n.as_str(), t.as_str())).collect();
    let tables = (0..200).map(|i| table(None, &format!("t{i}"), &columns)).collect();
    let text = schema_text(&schema(tables));
    assert!(text.len() <= SCHEMA_LIMIT + 100, "{}", text.len());
    let listed = text.lines().filter(|l| l.starts_with('t')).count();
    assert!(text.ends_with(&format!("({} more tables not listed)\n", 200 - listed)), "{text}");
    assert!(text.lines().filter(|l| l.starts_with('t')).all(|l| l.ends_with(')')));
}

#[test]
fn a_schema_that_was_not_read_whole_says_so() {
    let mut partial = schema(vec![table(None, "a", &[])]);
    partial.truncated = true;
    assert!(schema_text(&partial).ends_with("(the database has more than was read)\n"));
}

#[test]
fn the_question_leads_and_empty_parts_are_left_out() {
    let text = message(&asked("why is it slow?"));
    assert_eq!(text, "why is it slow?");
}

#[test]
fn every_part_is_sent_under_its_name() {
    let text = message(&Asked {
        marked: Some("WHERE total > 10"),
        statement: Some("select * from orders\nWHERE total > 10"),
        query: "select 1;\n\nselect * from orders\nWHERE total > 10",
        failed: Some(Failed {
            sql: "select totl\nfrom orders",
            message: "column \"totl\" does not exist",
            position: Some(7),
        }),
        schema: SchemaPart::Send("orders(total numeric)\n"),
        ..asked("fix it")
    });
    assert!(text.starts_with("fix it\n\n<marked>\nWHERE total > 10\n</marked>"), "{text}");
    assert!(text.contains("<query_at_caret>\nselect * from orders\n"), "{text}");
    assert!(text.contains("<query_tab>\nselect 1;\n"), "{text}");
    assert!(
        text.contains(
            "<last_error>\nselect totl\nfrom orders\n\ncolumn \"totl\" does not exist (line 1, column 8)\n</last_error>"
        ),
        "{text}"
    );
    assert!(text.contains("<schema>\norders(total numeric)\n</schema>"), "{text}");
}

#[test]
fn the_query_at_the_caret_is_not_sent_twice() {
    let text = message(&Asked {
        statement: Some("select 1"),
        query: "select 1\n",
        ..asked("q")
    });
    assert!(!text.contains("<query_at_caret>"), "{text}");
}

#[test]
fn an_unknown_schema_is_said() {
    let text = message(&Asked { schema: SchemaPart::Unknown, ..asked("q") });
    assert!(text.contains("<schema>\nNot known: the database is not connected or not read yet.\n</schema>"), "{text}");
}

#[test]
fn a_long_query_is_cut_between_characters() {
    let query = "é".repeat(TEXT_LIMIT);
    let text = message(&Asked { query: &query, ..asked("q") });
    assert!(text.len() < TEXT_LIMIT + 200, "{}", text.len());
    assert!(text.contains(&format!("(cut: {} more characters)", TEXT_LIMIT / 2)), "cut not said");
}

#[test]
fn what_is_shown_comes_apart_again() {
    assert_eq!(shown("why?", None), "why?");
    assert_eq!(split_shown("why?"), ("why?", None));
    let both = shown("why?", Some("select `a`\nfrom t"));
    assert_eq!(split_shown(&both), ("why?", Some("select `a`\nfrom t")));
    // A question that holds code of its own stays whole.
    let fenced = "what is\n\n```sql\nselect 1\n```\n\nfor?";
    assert_eq!(split_shown(fenced), (fenced, None));
}
