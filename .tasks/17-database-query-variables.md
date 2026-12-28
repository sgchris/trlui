# Task 17 — Variables in database queries

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Define a value once in a query tab (`c_id := 10`) and use it in the queries below as `{{c_id}}`.

**Architecture:** The lexer in `trlui-db` learns two tokens, a definition's name and a placeholder. A new pure module fills the placeholders in and maps positions back to the editor's text. `DbSession::request_run` fills the query in before it classifies or sends it, so everything after that sees ordinary SQL.

**Tech stack:** Rust, `trlui-db`, `gpui`. No new crates, no new saved data.

**Depends on:** 11–14, 16 (their code is merged). **Spec:** the Behavior section below, which Step 1.1 copies into the [database spec](../.foundation/trlui_database_client_specification.md). It reverses "query parameters" in §1.3 there.

## Behavior

```sql
c_id := 10            -- the test company
c_name := "Acme"      -- quotes mean text

select * from logs
where company_id = {{c_id}}
  and company = {{c_name}}
  and message = 'company {{c_name}} log'
```

Sent: `company_id = 10`, `company = 'Acme'`, `message = 'company Acme log'`.

Status: **Confirmed** by the owner, or **Proposed** (added while planning, open to change).

| Topic | Rule | Status |
| :--- | :--- | :--- |
| Definition | `name := value` on one line. A name is a letter or `_`, then letters, digits or `_`; letter case matters. | Confirmed |
| Comment | A comment after the value is ignored. `--` inside quotes is part of the value. | Confirmed |
| Placeholder | `{{name}}`; spaces just inside the braces are allowed. | Confirmed |
| Text value | `"Acme"` and `'Acme'` are the same. Outside a string it is sent in single quotes. Inside a string or quoted name it goes in without its quotes, and the surrounding quote character is escaped. | Confirmed |
| Other values | `10`, `(1, 2, 3)`, `now()`, `orders` go in exactly as written. A table name is therefore written without quotes. | Confirmed |
| Missing variable | The query isn't sent, also when the placeholder is inside a string. | Confirmed |
| Comments in the query | Placeholders in them are ignored. | Confirmed |
| Scope | A definition applies to the queries below it in the same tab; the last one above the query wins. | Confirmed |
| Run on a definition | Nothing runs, with a message. | Confirmed |
| Safety | The write check, its dialog and **Download** use the filled-in query. | Confirmed |
| Editor | Definition names and placeholders have the parameter colour, inside strings too. An error's line and column point at the editor's text; one inside a value points at its placeholder. | Confirmed |
| Where one can start | At the start of a block, after a `;`, or after another definition. An optional `;` ends it. A blank line before the first query isn't needed. | Proposed |
| Bad value | An empty value, an unclosed quote, or a value that uses `{{…}}`: queries that use the variable aren't sent. | Proposed |
| Caret on a blank line between a definition and a query | Runs the query; the definition doesn't count as a neighbour. | Proposed |
| Suggestions | None on a definition line or inside `{{…}}`. | Proposed |

**Known limit:** the PostgreSQL array text `'{{abc}}'` reads as a placeholder. `'{ {abc} }'` means the same to PostgreSQL and works. `'{{1,2},{3,4}}'` is not affected.

**Non-goals:** variables that use other variables, sharing them between tabs, suggesting their names, a panel for them.

**Messages (exact):**
- `` `c_id` is not defined above this query. ``
- `` `a` and `b` are not defined above this query. `` (three or more: `` `a`, `b` and `c` ``; in order of first use, each once)
- `` The value of `c_id` is missing or not finished. ``
- `` The value of `c_id` uses another variable. Write the value itself. ``
- `The values of the variables split this query in two. Nothing was run.`
- `This line defines a variable. Move the caret into a query.`

## Approaches considered

| | Approach | For | Against |
| :--- | :--- | :--- | :--- |
| **A (chosen)** | Definitions in the query text, values filled in by the app | Visible beside the queries, saved with the tab, no new UI | Each tab needs its own definitions |
| B | A variables panel | Can be shared by the tabs of a connection | New UI and saved data, 2–3 times the work |
| C | Real bound parameters | The database handles quoting | Can't work inside strings, for lists or for table names; the cursor and `raw_sql` paths take none |

`:name` was rejected as the placeholder: strings such as `'{"active":true}'` contain it, so a missing variable couldn't safely block a query.

## Global Constraints

- `trlui-db` never depends on `gpui`, `gpui-component`, `alacritty_terminal` or `tokio`.
- Never log query text, values or results.
- UI colours only from `theme::tokens`; the existing `Highlight::Param` style is used, nothing new.
- Comments describe current behaviour only and stay short.
- Stay on the current branch. Version goes from `0.14.0` to `0.15.0`, once, in Task 4.

## Review Focus

1. **`5-{{x}}` with `x := -1`** must not become `5--1`, which is a comment that hides the rest of the line. (Task 2)
2. **`name := …` inside a `$$…$$` PL/pgSQL body** is part of the function, not a definition. (Task 1)
3. **An unclosed quote in a definition** must not swallow the queries below it. (Task 1)
4. **An apostrophe or backslash in a text value** (`"O'Brien"`, `"a\b"` in `E'…'`) must not end the string early. (Task 2)
5. **A variable holding SQL that writes** (`w := delete from t`, then `{{w}}`) must still ask first. (Task 3)

## Files

| File | Change |
| :--- | :--- |
| `crates/trlui-db/src/sql/lexer.rs` | Tokens `VarDef`, `Var`; a definition is confined to its line |
| `crates/trlui-db/src/sql/statements.rs` | Definitions are split off; `AtCaret::Definition` |
| `crates/trlui-db/src/sql/highlight.rs` | Colours |
| `crates/trlui-db/src/sql/complete.rs` | No suggestions in definitions and placeholders |
| `crates/trlui-db/src/sql/variables.rs` (new) | Definitions, filling in, position map, errors |
| `crates/trlui-app/src/database/{run,session,view,results,editor}.rs` | Use it |

---

### Task 1: Recognise definitions and placeholders

**Files:** Modify the database spec, `lexer.rs`, `statements.rs`, `highlight.rs`, `crates/trlui-app/src/database/{editor,run,session}.rs`. Tests are in each file's `mod tests`.

**Interfaces — produces:**
```rust
// lexer.rs
TokenKind::VarDef   // the name in `name := value`
TokenKind::Var      // a whole `{{name}}` outside strings, names and comments
pub(super) struct Placeholder { pub range: Range<usize>, pub name: Range<usize> }  // absolute
/// Every `{{name}}` in `text[range]`, in order.
pub(super) fn placeholders(text: &str, range: Range<usize>) -> Vec<Placeholder>;
// statements.rs
pub struct Statement { pub span, pub sql, pub definition: bool }
pub enum AtCaret { Run(Statement), BetweenTwo, Definition, Nothing }
```
`split` returns definitions too, flagged. For a definition, `sql` runs from the name to the last value token, and `span` includes its `;` and trailing comment.

- [ ] **Step 1.1: Update the spec.** Remove "query parameters" from §1.3. Add §6.8 "Variables" with the Behavior rules, known limit, non-goals and messages above. Mention definitions in §6.1, the last two message/caret rules in §6.2, and the colour in §5.2. Add decision 20 to §16 and row 17 to §15. In `.tasks/INDEX.md`, add §6.8 to the traceability table and set this task to `In Progress`.

- [ ] **Step 1.2: Write the failing lexer tests**

```rust
#[test]
fn definitions_and_placeholders() {
    for d in [Dialect::Sqlite, Dialect::Postgres] {
        assert_eq!(
            kinds("c_id := 10 -- it's\nselect {{c_id}}, {{ b }}", d),
            owned(&[
                (VarDef, "c_id"), (Op, ":="), (Number, "10"), (LineComment, "-- it's"),
                (Word, "select"), (Var, "{{c_id}}"), (Comma, ","), (Var, "{{ b }}"),
            ])
        );
        // After a `;`, a comment or another definition; not in the middle of a query.
        for t in ["select 1; a := 1", "-- x\na := 1", "b := 2;\na := 1", "b := 2\na := 1"] {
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
        assert_eq!(kinds(&t, Dialect::Postgres).last().unwrap(), &(Number, "1".into()), "{t:?}");
    }
}

#[test]
fn assignments_in_a_function_body_are_not_definitions() {
    let t = "create function f() returns int as $$\nbegin\n  x := 1;\nend $$ language plpgsql";
    assert!(!kinds(t, Dialect::Postgres).iter().any(|k| k.0 == VarDef));
}
```

- [ ] **Step 1.3: Run them.** `cargo test -p trlui-db lexer` — expected: compile error, `VarDef` not found.

- [ ] **Step 1.4: Implement in `lex_block`.** Track two locals: `fresh` (no code token since the block's start, a `Semicolon`, or the end of a definition; comments keep it) and `limit: Option<usize>`. When `fresh` and the text at `at` is a name, optional spaces or tabs, then `:=`, emit `VarDef` and set `limit` to the end of that line. While `limit` is set, pass `next_token` only the text up to it. Clear it at the limit or after a `Semicolon`; at the limit also reset `escaped` and set `fresh`. `next_token` returns `Var` where the text starts with a placeholder.

- [ ] **Step 1.5: Write the failing splitter tests**

```rust
#[test]
fn definitions_are_not_queries() {
    let t = "a := 1 -- one\nb := 'x;y'; select {{a}}\n\nselect 2";
    let got: Vec<_> = split(t, Dialect::Sqlite).into_iter().map(|s| (&t[s.sql], s.definition)).collect();
    assert_eq!(got, [("a := 1", true), ("b := 'x;y'", true), ("select {{a}}", false), ("select 2", false)]);
}

#[test]
fn caret_near_definitions() {
    let at = |marked: &str| {
        let caret = marked.find('|').unwrap();
        at_caret(&marked.replacen('|', "", 1), caret, Dialect::Sqlite)
    };
    for t in ["a :=| 1", "a := 1 -- no|te", "a := 1\n|", "a := 1|\nselect 1"] {
        assert_eq!(at(t), AtCaret::Definition, "{t:?}");
    }
    for t in ["a := 1\n|\nselect 1", "select 1\n|\na := 1", "a := 1\nsel|ect 1"] {
        assert!(matches!(at(t), AtCaret::Run(s) if !s.definition), "{t:?}");
    }
}
```

- [ ] **Step 1.6: Implement in `split_block`, `at_caret` and `run`.** A `VarDef` opens a definition; it closes at its `Semicolon` or before the first token on a later line. The existing `closed` index attaches a same-line comment. With a definition on one side of a blank line and a query on the other, the query runs; definitions on both sides give `Definition`. Make callers compile: `editor.rs::mark_target` treats `Definition` as no target; `run.rs` gets `pub const DEFINITION: &str` with the exact message; `request_run` refuses with it.

- [ ] **Step 1.7: Write the failing highlight test, then implement.** In `highlight`, split `Str` and `QuotedIdent` tokens at their `placeholders`. `VarDef` and `Var` are `Param`.

```rust
#[test]
fn variables_have_the_parameter_colour() {
    let t = "c := 1\nselect {{c}}, 'id {{c}} x' -- {{c}}";
    let params: Vec<&str> = highlight(t, 0..t.len(), Dialect::Sqlite)
        .into_iter().filter(|(_, k)| *k == Highlight::Param).map(|(r, _)| &t[r]).collect();
    assert_eq!(params, ["c", "{{c}}", "{{c}}"]);
}
```
Add `"a := 1\nselect '{{a}} b', {{a}}"` to the texts in `highlight_covers_the_range_without_overlap`, and `"a := "`, `"{{"`, `"}}"` to `PIECES` in `editor.rs`.

- [ ] **Step 1.8: Verify.** `cargo test -p trlui-db` and `cargo test -p trlui-app database::` — expected: all pass.

- [ ] **Step 1.9: Commit.** `feat(db): recognise variable definitions and placeholders`

---

### Task 2: Fill the variables in

**Files:** Create `crates/trlui-db/src/sql/variables.rs`; add `pub mod variables;` to `sql/mod.rs`.

**Interfaces**
- Consumes: Task 1's `Statement`, `split`, `placeholders`, `TokenKind::{VarDef, Var}`.
- Produces:
```rust
/// Maps a byte offset in the sent SQL to one in the editor's text.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SourceMap { start: usize, swaps: Vec<Swap> }   // Swap: range in the sent SQL, placeholder range in the text
impl SourceMap { pub fn offset(&self, sent: usize) -> usize }
impl From<usize> for SourceMap    // nothing filled in; the SQL began at this offset

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Filled { pub sql: String, pub source: SourceMap }

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum VariableError { Undefined(Vec<String>), Unfinished(String), Nested(String), Splits }   // Display = the exact messages

pub fn fill(text: &str, query: &Statement, d: Dialect) -> Result<Filled, VariableError>;
```

- [ ] **Step 2.1: Write the failing tests**

```rust
/// Fills in the last query of `text`.
fn filled(text: &str, d: Dialect) -> Result<String, String> {
    let query = split(text, d).pop().unwrap();
    fill(text, &query, d).map(|f| f.sql).map_err(|e| e.to_string())
}
```

| Test | Text (last query is filled) | Expected |
| :--- | :--- | :--- |
| `values` | `c := 10 -- x⏎⏎select {{c}}` | `select 10` |
| | `c := "Acme"⏎select {{c}}, 'a {{c}} b'` | `select 'Acme', 'a Acme b'` |
| | `c := 'Acme'⏎select {{c}}` | `select 'Acme'` |
| | `c := "a -- b" -- note⏎select {{c}}` | `select 'a -- b'` |
| | `c := (1, 2, 3)⏎select 1 in {{ c }}` | `select 1 in (1, 2, 3)` |
| | `t := orders⏎select * from {{t}}, "{{t}}"` | `select * from orders, "orders"` |
| | `c := 1⏎select 'log_{{c}}_old'` | `select 'log_1_old'` |
| `escaping` | `c := "O'Brien"⏎select {{c}}, 'x {{c}}'` | `select 'O''Brien', 'x O''Brien'` |
| | `c := 'a"b'⏎select 1 as "{{c}}"` | `select 1 as "a""b"` |
| | `c := ('a', 'b')⏎select 'in {{c}}'` | `select 'in (''a'', ''b'')'` |
| | PostgreSQL: `c := "a\b"⏎select E'{{c}}', '{{c}}'` | `select E'a\\b', 'a\b'` |
| `a_minus_never_makes_a_comment` | `x := -1⏎select 5-{{x}}, 2` | `select 5- -1, 2` |
| `the_last_definition_above_wins` | `c := 1⏎c := 2⏎select {{c}}` | `select 2` |
| | `c := 1⏎⏎select 0⏎⏎c := 2⏎⏎select {{c}}` | `select 2` |
| `comments_are_left_alone` | `select 1 /* {{no}} */, 2` | unchanged |
| `untouched_text` | `select '{{1,2},{3,4}}', '{"a":true}', a[1:2]` (PostgreSQL) | unchanged |
| `errors` | `select {{a}}` | `` `a` is not defined above this query. `` |
| | `select '{{b}}', {{a}}, {{b}}` | `` `b` and `a` are not defined above this query. `` |
| | `C := 1⏎select {{c}}` | `` `c` is not defined above this query. `` |
| | `c := 1⏎c := -- x⏎select {{c}}` | `` The value of `c` is missing or not finished. `` |
| | `c := "x⏎select {{c}}` | `` The value of `c` is missing or not finished. `` |
| | `a := 1⏎c := {{a}}⏎select {{c}}` and `c := '{{a}}'` | `` The value of `c` uses another variable. Write the value itself. `` |
| | PostgreSQL: `c := "$$; drop table t; --"⏎select $${{c}}$$` | `The values of the variables split this query in two. Nothing was run.` |

Run every row in both dialects unless it names one. Then:

```rust
#[test]
fn a_definition_below_is_not_seen() {
    let t = "select {{c}}\n\nc := 1";
    let query = split(t, Dialect::Sqlite).remove(0);
    assert_eq!(fill(t, &query, Dialect::Sqlite), Err(VariableError::Undefined(vec!["c".into()])));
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
```

- [ ] **Step 2.2: Run them.** `cargo test -p trlui-db variables` — expected: compile error.

- [ ] **Step 2.3: Implement `fill`.**
  - A value is **text** when it is exactly one closed token: a `Str` starting with `'`, or a `QuotedIdent` starting with `"`. Decode its doubled quotes. Anything else is raw source from the first to the last non-comment value token.
  - Walk the query's tokens and handle each placeholder by the token it is in:

| Placeholder in | Inserted |
| :--- | :--- |
| Code (`Var`) | Text: single-quoted with `'` doubled. Raw: as is, with a space first when both the output so far ends and the value begins with `-` |
| `'…'` | Decoded text or raw, with `'` doubled |
| `E'…'` (PostgreSQL) | The same, with `\` doubled too |
| `"…"` or `` `…` `` | Decoded text or raw, with that quote doubled |
| `[…]` or `$$…$$` | Decoded text or raw, as is |
| Comment | Left alone |

  - Undefined names win over bad values. Last, `split` the result: anything but one query is `Splits`.

- [ ] **Step 2.4: Verify.** `cargo test -p trlui-db` — expected: all pass.

- [ ] **Step 2.5: Commit.** `feat(db): fill variables into a query`

---

### Task 3: Run queries with variables

**Files:** Modify `crates/trlui-app/src/database/{session,view,results}.rs`; test in `session.rs` and `results.rs`.

**Interfaces**
- Consumes: `fill`, `Filled`, `SourceMap`, `VariableError`.
- Produces, all in `session.rs`:
  - `Ran.sql_start: usize`, `Query.start` and `RunRequest::Confirm.start` become `source: SourceMap`
  - `RunRequest::Refused(String)` and `fn refuse(&mut self, why: impl Into<String>, …)`
  - `pub fn run_now(&mut self, sql: String, source: impl Into<SourceMap>, cx: …)`, so existing calls with `0` still compile

- [ ] **Step 3.1: Write the failing tests** in `session.rs`

```rust
#[gpui::test]
fn variables_are_filled_in(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let s = session(cx, &dir, "a");
    let text = "n := 2 -- rows\n\nselect 1 where 2 = {{n}}";
    assert_eq!(s.update(cx, |s, cx| s.request_run(text, text.len(), cx)), RunRequest::Started);
    wait(cx, &s, idle);
    assert_eq!(rows(cx, &s), 1);
    s.read_with(cx, |s, _| assert_eq!(s.last().unwrap().sql, "select 1 where 2 = 2"));
}

#[gpui::test]
fn a_missing_variable_runs_nothing(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let s = session(cx, &dir, "a");
    run(cx, &s, "select 1");
    for text in ["select {{x}}", "select 'a {{x}}'", "delete from t where id = {{x}}"] {
        let why = "`x` is not defined above this query.";
        s.update(cx, |s, cx| {
            assert_eq!(s.request_run(text, 0, cx), RunRequest::Refused(why.into()));
            assert_eq!(s.message(), Some(why));
            assert!(matches!(s.activity(), Activity::Idle));
            assert_eq!(s.last().unwrap().sql, "select 1");
        });
    }
}

#[gpui::test]
fn the_write_check_sees_the_values(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let s = session(cx, &dir, "a");
    let text = "w := delete from t\n\n{{w}}";
    let asked = s.update(cx, |s, cx| s.request_run(text, text.len(), cx));
    assert!(matches!(&asked, RunRequest::Confirm { sql, destructive: true, .. } if sql == "delete from t"), "{asked:?}");
}
```
In `results.rs`, add a test beside the existing error tests: for an error whose `position` falls after a filled-in value, the link reads the line and column in the editor's text.

- [ ] **Step 3.2: Run them.** `cargo test -p trlui-app database::session` — expected: compile error on `Refused(String)`.

- [ ] **Step 3.3: Implement.** In `request_run`, call `fill` right after `at_caret` and before `classify`; refuse with the error's text. `view.rs` passes `source.clone()` on. `results.rs` uses `ran.source.offset(position)`. Update existing tests to the new field and `String`; `sql_start == 10` becomes `source.offset(0) == 10`.

- [ ] **Step 3.4: Verify.** `cargo test -p trlui-app database::` — expected: all pass.

- [ ] **Step 3.5: Commit.** `feat(db): run queries with variables`

---

### Task 4: Suggestions, version and install

**Files:** Modify `complete.rs`, root `Cargo.toml`, `Cargo.lock`, `.tasks/INDEX.md`.

- [ ] **Step 4.1: Write the failing test** in `complete.rs`

```rust
#[test]
fn nothing_in_definitions_and_placeholders() {
    for t in ["a := se|", "a := \"cu|", "select {{se|", "select {{se|}}", "select {{ se|"] {
        assert!(labels(t).is_empty(), "{t:?}");
        let caret = t.find('|').unwrap();
        let text = t.replacen('|', "", 1);
        assert!(!should_open(&text, caret, &text[caret - 1..caret], Dialect::Sqlite), "{t:?}");
    }
    // A definition isn't part of the query under it.
    assert_eq!(labels("a := 1\nselect * from |"), labels("select * from |"));
    assert_eq!(labels("select * from customers where id = {{a}} |"), labels("select * from customers where id = 1 |"));
}
```

- [ ] **Step 4.2: Run it.** `cargo test -p trlui-db complete` — expected: FAIL.

- [ ] **Step 4.3: Implement.** `suggest` and `should_open` return early when the caret is after the start of a definition on its line and before its `;`, inside a `Var`, or after an unclosed `{{` followed only by spaces and name characters. `statement_tokens` starts after the last definition before the caret.

- [ ] **Step 4.4: Verify everything.** `cargo test -p trlui-db`, `cargo test -p trlui-app`, `cargo clippy --workspace --all-targets` — expected: all pass, no new warnings. With `TRLUI_TEST_POSTGRES_URL` set, also `cargo test -p trlui-db --test postgres_tests`; if it isn't set, say that PostgreSQL wasn't run.

- [ ] **Step 4.5: Finish.** Set the version to `0.15.0`, run `cargo check`, mark this task `Done` in `.tasks/INDEX.md`, and commit: `feat(db): variables in queries`.

- [ ] **Step 4.6: Install and look.** Follow `.claude/rules/local-install.md`. Run the example from Behavior against a SQLite file, and compare a screenshot with the current Database screen. Then ask the user to restart Trlui.

## Definition of Done

- [x] The example in Behavior runs and sends the SQL shown there.
- [x] No query with a missing or bad variable reaches the database.
- [x] Every message matches the text above.
- [ ] The spec, index and version are updated; the app is installed.
