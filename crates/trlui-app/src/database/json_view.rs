//! Results as JSON: one object a row, striped by record (database spec §8.4).

use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{App, AppContext as _, Context, Entity, Window};
use gpui_component::input::{EditorState, LineDecoration, LineDecorationProvider};
use trlui_db::json::{json_keys, record};
use trlui_db::model::ResultSet;

use crate::theme::{color, tokens};

/// The view's text is cut here.
pub const MAX_JSON_BYTES: usize = 5_000_000;

pub struct JsonText {
    pub text: String,
    /// The first line of each record.
    pub first_lines: Vec<usize>,
    pub shown: usize,
    pub total: usize,
}

/// Whole records only; none when the first is already too large.
pub fn json_text(r: &ResultSet, max_bytes: usize) -> JsonText {
    let keys = json_keys(&r.columns);
    let mut text = String::new();
    let mut first_lines = Vec::new();
    let mut line = 0;
    for row in &r.rows {
        let next = record(&keys, row, 0);
        let newline = usize::from(!text.is_empty());
        if text.len() + newline + next.len() > max_bytes {
            break;
        }
        if newline == 1 {
            text.push('\n');
        }
        first_lines.push(line);
        line += next.matches('\n').count() + 1;
        text.push_str(&next);
    }
    JsonText {
        shown: first_lines.len(),
        total: r.rows.len(),
        text,
        first_lines,
    }
}

/// Whether `line` belongs to the 2nd, 4th… record.
pub fn is_striped(first_lines: &[usize], line: usize) -> bool {
    first_lines.partition_point(|&first| first <= line) % 2 == 0 && !first_lines.is_empty()
}

struct Stripes(Arc<Vec<usize>>);

impl LineDecorationProvider for Stripes {
    fn line_decorations(&self, rows: Range<usize>, _cx: &App) -> Vec<LineDecoration> {
        rows.filter(|&row| is_striped(&self.0, row))
            .map(|row| LineDecoration::new(row).with_background(color(tokens::STRIPE)))
            .collect()
    }
}

/// A striped editor holding `json`, to be drawn read-only.
pub fn editor<V: 'static>(
    text: String,
    first_lines: Vec<usize>,
    window: &mut Window,
    cx: &mut Context<V>,
) -> Entity<EditorState> {
    let state = cx.new(|cx| {
        EditorState::new(window, cx)
            .language("json")
            .line_number(false)
            .soft_wrap(false)
            .folding(false)
            .searchable(true)
            .default_value(text)
    });
    state.update(cx, |s, cx| {
        s.create_line_decorations_collection(Rc::new(Stripes(Arc::new(first_lines))), cx);
    });
    state
}

#[cfg(test)]
mod tests {
    use trlui_db::model::{Cell, Column, ResultSet, Rest};

    use super::*;

    fn result(names: &[&str], rows: Vec<Vec<Cell>>) -> ResultSet {
        ResultSet {
            columns: names
                .iter()
                .map(|n| Column {
                    name: n.to_string(),
                    type_name: None,
                    numeric: false,
                })
                .collect(),
            rows,
            rest: Rest::None,
            size_limited: false,
            sql: String::new(),
            replayable: true,
        }
    }

    fn number(n: i32) -> Cell {
        Cell::Number(n.to_string())
    }

    #[test]
    fn records_follow_each_other_without_brackets() {
        let address = r#"{"city":"London","tags":["home","billing"]}"#;
        let r = result(
            &["id", "name", "address"],
            vec![
                vec![number(1), Cell::Text("Ada".into()), Cell::Json(address.into())],
                vec![number(2), Cell::Text("Grace".into()), Cell::Null],
            ],
        );
        let json = json_text(&r, MAX_JSON_BYTES);
        assert_eq!(
            json.text,
            r#"{
  "id": 1,
  "name": "Ada",
  "address": {
    "city": "London",
    "tags": ["home", "billing"]
  }
}
{
  "id": 2,
  "name": "Grace",
  "address": null
}"#
        );
        assert_eq!(json.first_lines, [0, 8]);
        assert_eq!((json.shown, json.total), (2, 2));
    }

    #[test]
    fn stripes_alternate_by_record() {
        // Records of 4, 6 and 4 lines.
        let first_lines = [0, 4, 10];
        let striped: Vec<usize> = (0..14).filter(|&l| is_striped(&first_lines, l)).collect();
        assert_eq!(striped, [4, 5, 6, 7, 8, 9]);
        assert!(!is_striped(&[], 0));
    }

    #[test]
    fn cut_keeps_whole_records() {
        let r = result(&["id"], (0..10).map(|i| vec![number(i)]).collect());
        let one = json_text(&result(&["id"], vec![vec![number(0)]]), MAX_JSON_BYTES).text;
        let json = json_text(&r, 3 * one.len() + 2);
        assert_eq!((json.shown, json.total), (3, 10));
        assert_eq!(json.first_lines.len(), 3);
        assert!(json.text.ends_with('}') && json.text.len() <= 3 * one.len() + 2);
        // A record over the limit isn't shown at all.
        let json = json_text(&r, one.len() - 1);
        assert_eq!((json.shown, json.total, json.text.as_str()), (0, 10, ""));
    }

    #[test]
    fn no_rows_is_empty() {
        let json = json_text(&result(&["id"], vec![]), MAX_JSON_BYTES);
        assert_eq!(
            (json.text.as_str(), json.first_lines.len(), json.shown, json.total),
            ("", 0, 0, 0)
        );
    }
}
