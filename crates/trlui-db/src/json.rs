//! JSON as shown and saved (database spec §8.4). Works on the raw text, so
//! digits, key order and escapes are unchanged.

use std::collections::HashSet;

use serde::de::IgnoredAny;

use crate::export::plain;
use crate::model::{Cell, Column};

/// An array of scalars no longer than this stays on one line.
const INLINE_WIDTH: usize = 80;

/// Column names as property names; repeated names get `_2`, `_3`.
pub fn json_keys(columns: &[Column]) -> Vec<String> {
    let mut used = HashSet::new();
    columns
        .iter()
        .map(|column| {
            let mut key = column.name.clone();
            let mut n = 2;
            while !used.insert(key.clone()) {
                key = format!("{}_{n}", column.name);
                n += 1;
            }
            key
        })
        .collect()
}

fn is_json(text: &str) -> bool {
    serde_json::from_str::<IgnoredAny>(text).is_ok()
}

/// Parses, and is an object or array.
pub fn is_json_container(text: &str) -> bool {
    text.trim_start().starts_with(['{', '[']) && is_json(text)
}

/// Strings, scalars and punctuation of valid JSON, without whitespace.
fn tokens(raw: &str) -> Vec<&str> {
    let bytes = raw.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let start = i;
        match bytes[i] {
            b' ' | b'\t' | b'\r' | b'\n' => {
                i += 1;
                continue;
            }
            b'{' | b'}' | b'[' | b']' | b':' | b',' => i += 1,
            b'"' => {
                i += 1;
                while i < bytes.len() && bytes[i] != b'"' {
                    i += if bytes[i] == b'\\' { 2 } else { 1 };
                }
                i += 1;
            }
            _ => {
                while i < bytes.len() && !b" \t\r\n{}[]:,".contains(&bytes[i]) {
                    i += 1;
                }
            }
        }
        out.push(&raw[start..i.min(bytes.len())]);
    }
    out
}

/// The array starting at `tokens[0]` on one line and how many tokens it takes,
/// if it holds only scalars and fits.
fn inline_array(tokens: &[&str]) -> Option<(String, usize)> {
    let mut line = String::from("[");
    for (i, token) in tokens.iter().enumerate().skip(1) {
        match *token {
            "]" => {
                line.push(']');
                return Some((line, i + 1));
            }
            "{" | "[" => return None,
            "," => line.push_str(", "),
            scalar => line.push_str(scalar),
        }
        if line.chars().count() >= INLINE_WIDTH {
            return None;
        }
    }
    None
}

fn new_line(out: &mut String, spaces: usize) {
    out.push('\n');
    out.extend(std::iter::repeat_n(' ', spaces));
}

/// `raw` indented by two spaces a level, with `indent` spaces before every line
/// after the first. `None` if it isn't valid JSON.
pub fn pretty(raw: &str, indent: usize) -> Option<String> {
    if !is_json(raw) {
        return None;
    }
    let tokens = tokens(raw);
    let mut out = String::new();
    let mut depth = 0;
    let mut i = 0;
    while i < tokens.len() {
        let token = tokens[i];
        match token {
            "{" | "[" => {
                if token == "["
                    && let Some((line, used)) = inline_array(&tokens[i..])
                {
                    out.push_str(&line);
                    i += used;
                    continue;
                }
                out.push_str(token);
                if matches!(tokens.get(i + 1), Some(&"}" | &"]")) {
                    out.push_str(tokens[i + 1]);
                    i += 2;
                    continue;
                }
                depth += 1;
                new_line(&mut out, indent + 2 * depth);
            }
            "}" | "]" => {
                depth -= 1;
                new_line(&mut out, indent + 2 * depth);
                out.push_str(token);
            }
            "," => {
                out.push(',');
                new_line(&mut out, indent + 2 * depth);
            }
            ":" => out.push_str(": "),
            scalar => out.push_str(scalar),
        }
        i += 1;
    }
    Some(out)
}

fn string(text: &str) -> String {
    serde_json::Value::from(text).to_string()
}

fn value(cell: &Cell, indent: usize) -> String {
    match cell {
        Cell::Null => "null".into(),
        Cell::Bool(b) => b.to_string(),
        // `NaN` and the like aren't JSON numbers.
        Cell::Number(n) => match n.starts_with(|c: char| c == '-' || c.is_ascii_digit())
            && n.trim_end() == n
            && is_json(n)
        {
            true => n.clone(),
            false => string(n),
        },
        Cell::Text(s) if is_json_container(s) => pretty(s, indent).unwrap_or_else(|| string(s)),
        Cell::Json(s) => pretty(s, indent).unwrap_or_else(|| string(s)),
        Cell::Text(s) => string(s),
        Cell::Binary(_) => string(&plain(cell)),
    }
}

/// One object for a row. `indent` is the indentation of the object itself; its
/// first line is not indented.
pub fn record(keys: &[String], row: &[Cell], indent: usize) -> String {
    let mut out = String::from("{");
    for (i, (key, cell)) in keys.iter().zip(row).enumerate() {
        if i > 0 {
            out.push(',');
        }
        new_line(&mut out, indent + 2);
        out.push_str(&string(key));
        out.push_str(": ");
        out.push_str(&value(cell, indent + 2));
    }
    if out.len() > 1 {
        new_line(&mut out, indent);
    }
    out.push('}');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn columns(names: &[&str]) -> Vec<Column> {
        names
            .iter()
            .map(|n| Column {
                name: n.to_string(),
                type_name: None,
                numeric: false,
            })
            .collect()
    }

    #[test]
    fn record_nests_json_and_keeps_digits() {
        let keys = ["id", "name", "address", "big", "nan", "note"].map(String::from);
        let row = [
            Cell::Number("1".into()),
            Cell::Text("Ada".into()),
            Cell::Text(r#"{"city":"London","tags":["home","billing"]}"#.into()),
            Cell::Number("12345678901234567890.10".into()),
            Cell::Number("NaN".into()),
            Cell::Text("123".into()),
        ];
        assert_eq!(
            record(&keys, &row, 0),
            r#"{
  "id": 1,
  "name": "Ada",
  "address": {
    "city": "London",
    "tags": ["home", "billing"]
  },
  "big": 12345678901234567890.10,
  "nan": "NaN",
  "note": "123"
}"#
        );
    }

    #[test]
    fn other_values() {
        let keys = ["a", "b", "c", "d", "e"].map(String::from);
        let row = [
            Cell::Null,
            Cell::Bool(true),
            Cell::Binary(vec![0, 255]),
            Cell::Json("\"s\"".into()),
            Cell::Json("{bad".into()),
        ];
        assert_eq!(
            record(&keys, &row, 2),
            "{\n    \"a\": null,\n    \"b\": true,\n    \"c\": \"0x00ff\",\n    \"d\": \"s\",\n    \"e\": \"{bad\"\n  }"
        );
        assert_eq!(record(&[], &[], 0), "{}");
    }

    #[test]
    fn pretty_keeps_order_escapes_and_digits() {
        assert_eq!(
            pretty(
                r#" { "z" : 1.50 , "a":"\u00e9 { , }", "e":{}, "l":[ ] } "#,
                0
            )
            .unwrap(),
            "{\n  \"z\": 1.50,\n  \"a\": \"\\u00e9 { , }\",\n  \"e\": {},\n  \"l\": []\n}"
        );
        assert_eq!(pretty("[[1],2]", 0).unwrap(), "[\n  [1],\n  2\n]");
        let long = format!("[\"{}\",1]", "x".repeat(80));
        assert!(pretty(&long, 0).unwrap().starts_with("[\n  \"x"));
        assert_eq!(pretty("{oops", 0), None);
        assert_eq!(pretty("[1] [2]", 0), None);
    }

    #[test]
    fn broken_json_text_stays_text() {
        assert!(!is_json_container("{oops"));
        assert!(!is_json_container("true"));
        assert!(!is_json_container("\"{}\""));
        assert!(is_json_container(" [1] "));
    }

    #[test]
    fn repeated_names() {
        assert_eq!(
            json_keys(&columns(&["id", "id", "id_2", "id"])),
            ["id", "id_2", "id_2_2", "id_3"]
        );
    }
}
