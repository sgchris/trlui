//! The SQL editor of one query tab: highlighting, keys and the mark beside the
//! query that would run.

use std::ops::Range;
use std::rc::Rc;

use gpui::{
    App, AppContext as _, Context, Entity, EventEmitter, HighlightStyle, InteractiveElement as _,
    IntoElement, KeyBinding, ParentElement as _, Render, SharedString, Styled as _, Subscription,
    Window, actions, div, px,
};
use gpui_component::input::{
    Editor, EditorState, Enter, FoldRange, GutterDecoration, GutterDecorationCollection,
    HighlightStyleResolver, IndentInline, InputEdit, InputEvent, InputHighlighter, Position, Rope,
    RopeExt as _, ShowCompletions,
};
use trlui_code::edit;
use trlui_core::ids::TabId;
use trlui_db::Dialect;
use trlui_db::sql::highlight::{Highlight, highlight};
use trlui_db::sql::recent::used_word;
use trlui_db::sql::statements::{AtCaret, at_caret};

use super::completion::SqlCompletion;
use super::state::DbState;
use crate::theme::{color, tokens};
use crate::ui::line_commands::command;

actions!(
    database,
    [RunQuery, StopQuery, AcceptOrNewLine, AcceptOrIndent, DuplicateLines]
);

const CONTEXT: &str = "SqlEditor";
/// The component's own key, for accepting a suggestion and for a new line.
const ENTER: Enter = Enter {
    secondary: false,
    shift: false,
};
/// The component's own input, inside this editor.
pub(super) const INPUT_CONTEXT: &str = "SqlEditor > Input";
/// The text itself, not the fields of the find panel drawn over it.
const TEXT_CONTEXT: &str = "SqlEditor > (Input && mode == editor)";
/// Where `StopQuery` applies; deeper than the app-wide `Ctrl+.`.
pub(super) const SCREEN_CONTEXT: &str = "Database";

/// Call after `gpui_component::init`, so these win over the component's keys.
pub fn bind_keys(cx: &mut App) {
    let (run, stop, duplicate) = if cfg!(target_os = "macos") {
        ("cmd-enter", "cmd-.", "cmd-d")
    } else {
        ("ctrl-enter", "ctrl-.", "ctrl-d")
    };
    cx.bind_keys([
        KeyBinding::new(run, RunQuery, Some(INPUT_CONTEXT)),
        KeyBinding::new(run, RunQuery, Some(SCREEN_CONTEXT)),
        KeyBinding::new("enter", AcceptOrNewLine, Some(INPUT_CONTEXT)),
        KeyBinding::new("tab", AcceptOrIndent, Some(INPUT_CONTEXT)),
        KeyBinding::new("ctrl-space", ShowCompletions, Some(INPUT_CONTEXT)),
        KeyBinding::new(duplicate, DuplicateLines, Some(TEXT_CONTEXT)),
        KeyBinding::new(stop, StopQuery, Some(SCREEN_CONTEXT)),
        KeyBinding::new(stop, StopQuery, Some(INPUT_CONTEXT)),
    ]);
    super::tab_bar::bind_keys(cx);
}

/// Joins neighbouring spans of one kind, which paint the same.
fn merged(spans: Vec<(Range<usize>, Highlight)>) -> Vec<(Range<usize>, Highlight)> {
    let mut out: Vec<(Range<usize>, Highlight)> = Vec::with_capacity(spans.len());
    for (range, kind) in spans {
        match out.last_mut() {
            Some((last, last_kind)) if *last_kind == kind && last.end == range.start => {
                last.end = range.end;
            }
            _ => out.push((range, kind)),
        }
    }
    out
}

fn is_blank(line: &str) -> bool {
    line.trim().is_empty()
}

/// The end of the last blank line before the line holding `at`.
fn blank_before(text: &str, at: usize) -> usize {
    let mut start = text[..at].rfind('\n').map_or(0, |i| i + 1);
    while start > 0 {
        let previous = text[..start - 1].rfind('\n').map_or(0, |i| i + 1);
        if is_blank(&text[previous..start]) {
            return start;
        }
        start = previous;
    }
    0
}

/// The start of the first blank line after the line holding `at`.
fn blank_after(text: &str, at: usize) -> usize {
    let mut start = text[at..].find('\n').map_or(text.len(), |i| at + i + 1);
    while start < text.len() {
        let end = text[start..].find('\n').map_or(text.len(), |i| start + i + 1);
        if is_blank(&text[start..end]) {
            return start;
        }
        start = end;
    }
    text.len()
}

/// Colours from Trlui's own lexer, which needs no valid SQL.
pub struct SqlHighlighter {
    dialect: Dialect,
    /// Length of the text `spans` colour.
    len: usize,
    spans: Vec<(Range<usize>, Highlight)>,
}

impl SqlHighlighter {
    pub fn new(dialect: Dialect) -> Self {
        Self {
            dialect,
            len: 0,
            spans: Vec::new(),
        }
    }

    /// `edit` is the replaced range and the new end. Only the text between the
    /// blank lines around it is lexed again.
    fn apply(&mut self, edit: Option<(usize, usize, usize)>, text: String) {
        // An edit that doesn't lead from the coloured text to this one, such as
        // the first report of a new text, needs a full pass.
        let previous = std::mem::replace(&mut self.len, text.len());
        let edit = edit.filter(|(_, old_end, new_end)| {
            *old_end <= previous && previous + new_end == text.len() + old_end
        });
        let Some((start, old_end, new_end)) = edit else {
            self.spans = merged(highlight(&text, 0..text.len(), self.dialect));
            return;
        };
        let from = blank_before(&text, start);
        let to = blank_after(&text, new_end);
        // Where `to` was before the edit.
        let old_to = to + old_end - new_end;
        let kept = self.spans.iter().filter(|(r, _)| r.start < from);
        let mut spans: Vec<_> = kept
            .map(|(r, k)| (r.start..r.end.min(from), *k))
            .collect();
        spans.extend(highlight(&text, from..to, self.dialect));
        spans.extend(
            self.spans
                .iter()
                .filter(|(r, _)| r.end > old_to)
                .map(|(r, k)| (r.start.max(old_to) + new_end - old_end..r.end + new_end - old_end, *k)),
        );
        self.spans = merged(spans);
    }
}

/// The component's name for each colour.
fn style_name(kind: Highlight) -> Option<&'static str> {
    Some(match kind {
        Highlight::Keyword => "keyword",
        Highlight::Function => "function",
        Highlight::Str => "string",
        Highlight::Number => "number",
        Highlight::Comment => "comment",
        Highlight::QuotedIdent => "property",
        Highlight::Param => "variable",
        Highlight::Operator => "operator",
        Highlight::Plain => return None,
    })
}

impl InputHighlighter for SqlHighlighter {
    fn language(&self) -> SharedString {
        "sql".into()
    }

    fn update(
        &mut self,
        edit: Option<InputEdit>,
        text: &Rope,
        _folding: bool,
        _window: &mut Window,
        _cx: &mut Context<EditorState>,
    ) {
        let edit = edit.map(|e| (e.start_byte, e.old_end_byte, e.new_end_byte));
        self.apply(edit, text.to_string());
    }

    fn styles(
        &self,
        range: &Range<usize>,
        resolver: &dyn HighlightStyleResolver,
    ) -> Vec<(Range<usize>, HighlightStyle)> {
        let first = self.spans.partition_point(|(r, _)| r.end <= range.start);
        let mut out = Vec::new();
        let mut at = range.start;
        for (span, kind) in &self.spans[first..] {
            let (start, end) = (span.start.max(at), span.end.min(range.end));
            if start >= end {
                break;
            }
            if at < start {
                out.push((at..start, HighlightStyle::default()));
            }
            let style = style_name(*kind).and_then(|name| resolver.style(name));
            out.push((start..end, style.unwrap_or_default()));
            at = end;
        }
        if at < range.end {
            out.push((at..range.end, HighlightStyle::default()));
        }
        out
    }

    fn fold_ranges(&self, _text: &Rope) -> Vec<FoldRange> {
        Vec::new()
    }
}

pub enum SqlEditorEvent {
    Run,
}

pub struct SqlEditor {
    state: Entity<EditorState>,
    db: Entity<DbState>,
    tab: TabId,
    dialect: Dialect,
    /// The bar beside the query that would run.
    bar: GutterDecorationCollection,
    target: Option<Range<usize>>,
    /// Bytes of the text at its last change.
    len: usize,
    /// Caret and first visible line, as last stored.
    position: (usize, usize),
    /// A scroll line to restore once the editor knows its line height.
    restore: Option<usize>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<SqlEditorEvent> for SqlEditor {}

impl SqlEditor {
    pub fn new(
        db: Entity<DbState>,
        tab: TabId,
        dialect: Dialect,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (text, caret, line) = {
            let db = db.read(cx);
            let (caret, line) = db
                .connection_of(&tab)
                .and_then(|c| c.tabs.get(&tab))
                .map_or((0, 0), |t| (t.caret, t.scroll_line));
            (db.query_text(&tab), caret, line)
        };
        let mut caret = caret.min(text.len());
        while !text.is_char_boundary(caret) {
            caret -= 1;
        }
        let len = text.len();
        let state = cx.new(|cx| {
            EditorState::new(window, cx)
                .language("sql")
                .line_number(true)
                .soft_wrap(false)
                .searchable(true)
                .folding(false)
                .default_value(text)
        });
        let completion = Rc::new(SqlCompletion::new(db.downgrade(), tab.clone(), dialect));
        let bar = state.update(cx, |s, cx| {
            s.lsp_mut().completion_provider = Some(completion);
            s.set_highlighter_factory(
                Rc::new(move |_| {
                    Some(Box::new(SqlHighlighter::new(dialect)) as Box<dyn InputHighlighter>)
                }),
                cx,
            );
            s.set_selected_range(caret..caret, cx);
            s.create_gutter_decorations_collection(Vec::new(), cx)
        });
        let changes = cx.subscribe(&state, |this, _, event: &InputEvent, cx| {
            if let InputEvent::Change = event {
                this.remember_word(cx);
                this.store(cx);
                this.mark_target(cx);
            }
        });
        // Caret moves and scrolling only notify.
        let moves = cx.observe(&state, |this, _, cx| this.moved(cx));
        let mut editor = Self {
            state,
            db,
            tab,
            dialect,
            bar,
            target: None,
            len,
            position: (caret, line),
            restore: (line > 0).then_some(line),
            _subscriptions: vec![changes, moves],
        };
        editor.mark_target(cx);
        editor
    }

    /// Take the highlighted suggestion, if the list is open.
    fn accept_suggestion(&self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.state
            .update(cx, |s, cx| s.route_overlay_action(Box::new(ENTER), window, cx))
    }

    pub fn state(&self) -> &Entity<EditorState> {
        &self.state
    }

    /// The bytes of the query that would run.
    #[cfg(test)]
    pub fn target(&self) -> Option<Range<usize>> {
        self.target.clone()
    }

    /// Put the caret at `offset` and show it.
    pub fn go_to(&self, offset: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.state.update(cx, |s, cx| {
            let offset = offset.min(s.text().len());
            let at = s.text().offset_to_position(offset);
            s.set_cursor_position(Position::new(at.line, at.character), window, cx);
        });
    }

    fn current_position(&self, cx: &App) -> (usize, usize) {
        let state = self.state.read(cx);
        let line = self.restore.unwrap_or_else(|| {
            state.visible_row_range().map_or(self.position.1, |r| r.start)
        });
        (state.cursor(), line)
    }

    fn moved(&mut self, cx: &mut Context<Self>) {
        if let Some(line) = self.restore
            && let Some(height) = self.state.read(cx).line_height()
        {
            self.restore = None;
            let y = -f64::from(f32::from(height)) * line as f64;
            self.state.update(cx, |s, cx| s.set_scroll_y_f64(y, cx));
            return;
        }
        if self.current_position(cx) != self.position {
            self.store(cx);
            self.mark_target(cx);
        }
    }

    fn store(&mut self, cx: &mut Context<Self>) {
        self.position = self.current_position(cx);
        let text = self.state.read(cx).value().to_string();
        let (tab, (caret, line)) = (self.tab.clone(), self.position);
        self.db
            .update(cx, |db, cx| db.set_query(&tab, text, caret, line, cx));
    }

    /// Note the name or keyword the last edit finished, to suggest it first.
    fn remember_word(&mut self, cx: &mut Context<Self>) {
        let state = self.state.read(cx);
        let (text, caret) = (state.value(), state.cursor());
        let inserted = text.len().saturating_sub(self.len);
        self.len = text.len();
        let schema = self
            .db
            .read(cx)
            .existing_session(&self.tab)
            .map(|session| session.read(cx).schema())
            .unwrap_or_default();
        if let Some(word) = used_word(&text, caret, inserted, &schema, self.dialect) {
            self.db.update(cx, |db, cx| db.remember_word(word, cx));
        }
    }

    fn mark_target(&mut self, cx: &mut Context<Self>) {
        let (text, caret) = {
            let state = self.state.read(cx);
            (state.value(), state.cursor())
        };
        let target = match at_caret(&text, caret, self.dialect) {
            AtCaret::Run(statement) => Some(statement.span),
            AtCaret::BetweenTwo | AtCaret::Definition | AtCaret::Nothing => None,
        };
        if target != self.target {
            self.target = target.clone();
            let marks = target
                .map(|range| GutterDecoration::new(range).with_color(color(tokens::ACCENT)))
                .into_iter()
                .collect();
            self.bar.set(marks, cx);
        }
    }
}

impl Render for SqlEditor {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .min_h(px(0.0))
            .key_context(CONTEXT)
            .on_action(cx.listener(|_, _: &RunQuery, _, cx| cx.emit(SqlEditorEvent::Run)))
            .on_action(cx.listener(|this, _: &DuplicateLines, window, cx| {
                command(&this.state, window, cx, |text, sels| {
                    Some(edit::duplicate_lines(text, sels))
                });
            }))
            .on_action(cx.listener(|this, _: &AcceptOrNewLine, window, cx| {
                if !this.accept_suggestion(window, cx) {
                    this.state.update(cx, |s, cx| s.dismiss_completion_overlay(cx));
                    window.dispatch_action(Box::new(ENTER), cx);
                }
            }))
            .on_action(cx.listener(|this, _: &AcceptOrIndent, window, cx| {
                if !this.accept_suggestion(window, cx) {
                    window.dispatch_action(Box::new(IndentInline), cx);
                }
            }))
            .child(Editor::new(&self.state).appearance(false).h_full())
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use gpui::{
        Entity, Focusable as _, Task, TestAppContext, VisualTestContext, Window,
    };
    use gpui_component::input::{CompletionProvider, Rope};
    use lsp_types::{CompletionContext, CompletionItem, CompletionResponse};
    use trlui_core::TrluiPaths;

    use super::*;
    use crate::database::test_support::{sqlite, tab};
    use trlui_core::ids::TabId;

    const SAMPLE: &str = "-- orders\nselect id, name from orders where total > 100;\n\nselect 'it''s' as x, $1, 2.5 /* a\ncomment */ from \"Mixed Case\";\n\nupdate t set a = 1\n";

    const PIECES: [&str; 17] = [
        "a", " ", "\n", "\n\n", "'", "\"", "--", "/*", "*/", "$$", "select ", ";", "é", "a := ", "{{", "}}",
        "from t\nwhere x = 'y'\n\nselect 2",
    ];

    fn next(seed: &mut u64) -> usize {
        *seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (*seed >> 33) as usize
    }

    fn boundary(text: &str, mut at: usize) -> usize {
        while !text.is_char_boundary(at) {
            at -= 1;
        }
        at
    }

    fn fresh(text: &str) -> Vec<(Range<usize>, Highlight)> {
        merged(highlight(text, 0..text.len(), Dialect::Postgres))
    }

    #[test]
    fn incremental_equals_full() {
        let mut text = SAMPLE.repeat(2_000 / SAMPLE.len() + 1);
        let mut incremental = SqlHighlighter::new(Dialect::Postgres);
        incremental.apply(None, text.clone());
        let mut seed = 7;
        for edit in 0..200 {
            let start = boundary(&text, next(&mut seed) % (text.len() + 1));
            let old_end = boundary(&text, (start + next(&mut seed) % 12).min(text.len())).max(start);
            let piece = if next(&mut seed) % 3 == 0 {
                ""
            } else {
                PIECES[next(&mut seed) % PIECES.len()]
            };
            text.replace_range(start..old_end, piece);
            incremental.apply(Some((start, old_end, start + piece.len())), text.clone());
            assert_eq!(incremental.spans, fresh(&text), "edit {edit} at {start}: {piece:?}");
        }
    }

    /// The component first reports an empty edit at the caret of a new text.
    #[test]
    fn the_first_report_colours_the_whole_text() {
        for caret in [0, 20, SAMPLE.len()] {
            let mut highlighter = SqlHighlighter::new(Dialect::Postgres);
            highlighter.apply(Some((caret, caret, caret)), SAMPLE.to_string());
            assert_eq!(highlighter.spans, fresh(SAMPLE), "caret {caret}");
        }
    }

    struct Fixture<'a> {
        editor: Entity<SqlEditor>,
        runs: Rc<RefCell<usize>>,
        db: Entity<DbState>,
        tab: TabId,
        cx: &'a mut VisualTestContext,
        _dir: tempfile::TempDir,
    }

    fn open<'a>(cx: &'a mut TestAppContext, text: &str, caret: usize) -> Fixture<'a> {
        cx.update(|cx| {
            gpui_component::init(cx);
            bind_keys(cx);
        });
        let dir = tempfile::tempdir().unwrap();
        let paths = TrluiPaths::from_base(dir.path().join(".trlui"));
        let db = cx.new(|cx| DbState::new(paths, cx));
        let config = sqlite("a", "a.db");
        let tab = tab(&config);
        db.update(cx, |db, cx| {
            db.save_connection(config, cx);
            db.set_query(&tab, text.into(), caret, 0, cx);
        });
        let (db_handle, tab_handle) = (db.clone(), tab.clone());
        let mut built = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let editor = cx.new(|cx| SqlEditor::new(db, tab, Dialect::Sqlite, window, cx));
            built = Some(editor.clone());
            gpui_component::Root::new(editor, window, cx)
        });
        let editor = built.unwrap();
        let runs = Rc::new(RefCell::new(0));
        let count = runs.clone();
        cx.update(|window, cx| {
            cx.subscribe(&editor, move |_, _: &SqlEditorEvent, _| {
                *count.borrow_mut() += 1;
            })
            .detach();
            let handle = editor.read(cx).state().focus_handle(cx);
            window.focus(&handle, cx);
        });
        let mut f = Fixture {
            editor,
            runs,
            db: db_handle,
            tab: tab_handle,
            cx,
            _dir: dir,
        };
        f.draw();
        f
    }

    impl Fixture<'_> {
        fn draw(&mut self) {
            self.cx.run_until_parked();
            self.cx.update(|window, cx| window.draw(cx).clear(cx));
            self.cx.run_until_parked();
        }

        fn press(&mut self, key: &str) {
            self.cx.simulate_keystrokes(key);
            self.draw();
        }

        fn type_text(&mut self, text: &str) {
            self.cx.simulate_input(text);
            self.draw();
        }

        fn text(&mut self) -> String {
            let editor = self.editor.clone();
            self.cx
                .update(|_, cx| editor.read(cx).state().read(cx).value().to_string())
        }

        fn caret(&mut self) -> usize {
            let editor = self.editor.clone();
            self.cx
                .update(|_, cx| editor.read(cx).state().read(cx).cursor())
        }
    }

    const RUN: &str = if cfg!(target_os = "macos") {
        "cmd-enter"
    } else {
        "ctrl-enter"
    };

    #[gpui::test]
    fn enter_adds_a_line_ctrl_enter_runs(cx: &mut TestAppContext) {
        let mut f = open(cx, "", 0);
        f.type_text("select 1");
        f.press("enter");
        f.type_text("x");
        assert_eq!(f.text(), "select 1\nx");
        assert_eq!(*f.runs.borrow(), 0);
        f.press(RUN);
        assert_eq!(*f.runs.borrow(), 1);
        assert_eq!(f.text(), "select 1\nx");
    }

    #[gpui::test]
    fn tab_indents_without_suggestions(cx: &mut TestAppContext) {
        let mut f = open(cx, "x", 0);
        f.press("tab");
        let text = f.text();
        assert!(text.ends_with('x') && text.len() > 1, "{text:?}");
        assert!(text.trim() == "x", "{text:?}");
    }

    struct Stub;

    impl CompletionProvider for Stub {
        fn completions(
            &self,
            _: &Rope,
            _: usize,
            _: CompletionContext,
            _: &mut Window,
            _: &mut gpui::App,
        ) -> Task<anyhow::Result<CompletionResponse>> {
            Task::ready(Ok(CompletionResponse::Array(vec![CompletionItem {
                label: "SELECT".into(),
                insert_text: Some("SELECT".into()),
                ..Default::default()
            }])))
        }

        fn is_completion_trigger(&self, _: usize, _: &str, _: &mut gpui::App) -> bool {
            true
        }
    }

    #[gpui::test]
    fn tab_and_enter_accept(cx: &mut TestAppContext) {
        let mut f = open(cx, "", 0);
        let editor = f.editor.clone();
        f.cx.update(|_, cx| {
            let state = editor.read(cx).state().clone();
            state.update(cx, |s, _| s.lsp_mut().completion_provider = Some(Rc::new(Stub)));
        });
        // What the accepted item replaces is up to the provider.
        for key in ["enter", "tab"] {
            let before = f.text();
            f.type_text("SEL");
            f.press(key);
            let text = f.text();
            assert!(text.starts_with(&before) && text.ends_with("SELECT"), "{key}: {text:?}");
            assert!(!text.ends_with('\n'), "{key}: {text:?}");
        }
    }

    #[gpui::test]
    fn mod_d_duplicates_the_line(cx: &mut TestAppContext) {
        let mut f = open(cx, "select 1;\nselect 2;", 3);
        let duplicate = if cfg!(target_os = "macos") { "cmd-d" } else { "ctrl-d" };
        f.press(duplicate);
        assert_eq!(f.text(), "select 1;\nselect 1;\nselect 2;");
        // The caret went with the copy.
        assert_eq!(f.caret(), 13);
        let (db, tab) = (f.db.clone(), f.tab.clone());
        f.cx.update(|_, cx| {
            assert_eq!(db.read(cx).query_text(&tab), "select 1;\nselect 1;\nselect 2;");
        });
        // One step to undo.
        f.press(if cfg!(target_os = "macos") { "cmd-z" } else { "ctrl-z" });
        assert_eq!(f.text(), "select 1;\nselect 2;");
    }

    #[gpui::test]
    fn caret_past_the_end_is_clamped(cx: &mut TestAppContext) {
        let mut f = open(cx, "select 1", 999);
        assert_eq!(f.caret(), 8);
    }

    #[gpui::test]
    fn caret_and_text_are_stored_and_the_target_follows(cx: &mut TestAppContext) {
        let mut f = open(cx, "select 1;\n\nselect 2", 0);
        let editor = f.editor.clone();
        assert_eq!(f.cx.update(|_, cx| editor.read(cx).target()), Some(0..9));
        f.press("end");
        f.type_text(" ");
        let (db, tab) = (f.db.clone(), f.tab.clone());
        f.cx.update(|_, cx| {
            let db = db.read(cx);
            assert_eq!(db.query_text(&tab), "select 1; \n\nselect 2");
            assert_eq!(db.connection_of(&tab).unwrap().tabs.get(&tab).unwrap().caret, 10);
        });
    }
}
