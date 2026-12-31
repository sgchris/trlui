//! Suggestions for the SQL editor (database spec §7).

use std::cell::Cell;
use std::sync::Arc;

use gpui::{App, AppContext as _, Task, WeakEntity, Window};
use gpui_component::input::{CompletionProvider, Rope, RopeExt as _};
use lsp_types::{
    CompletionContext, CompletionItem, CompletionItemKind, CompletionResponse, CompletionTextEdit,
    CompletionTriggerKind, Range, TextEdit,
};
use trlui_core::ids::TabId;
use trlui_db::Dialect;
use trlui_db::model::Schema;
use trlui_db::sql::complete::{Suggestion, SuggestionKind, should_open, suggest};

use super::state::DbState;

/// The editor's source of suggestions. The tab's session is looked up
/// each time, since editing a connection replaces it.
pub struct SqlCompletion {
    db: WeakEntity<DbState>,
    tab: TabId,
    dialect: Dialect,
    /// The last edit put in more than one character.
    pasted: Cell<bool>,
}

impl SqlCompletion {
    pub fn new(db: WeakEntity<DbState>, tab: TabId, dialect: Dialect) -> Self {
        Self {
            db,
            tab,
            dialect,
            pasted: Cell::new(false),
        }
    }

    fn schema(&self, cx: &App) -> Arc<Schema> {
        self.db
            .upgrade()
            .and_then(|db| db.read(cx).existing_session(&self.tab))
            .map(|session| session.read(cx).schema())
            .unwrap_or_default()
    }
}

fn kind_name(kind: SuggestionKind) -> (&'static str, CompletionItemKind) {
    use CompletionItemKind as K;
    match kind {
        SuggestionKind::Keyword => ("keyword", K::KEYWORD),
        SuggestionKind::Table => ("table", K::CLASS),
        SuggestionKind::View => ("view", K::INTERFACE),
        SuggestionKind::Column => ("column", K::FIELD),
        SuggestionKind::Alias => ("alias", K::VARIABLE),
        SuggestionKind::Schema => ("schema", K::MODULE),
        SuggestionKind::Function => ("function", K::FUNCTION),
        SuggestionKind::JoinCondition => ("join", K::REFERENCE),
    }
}

fn item(suggestion: Suggestion, range: Range) -> CompletionItem {
    let (name, kind) = kind_name(suggestion.kind);
    // The list shows only the label and this, so it says the kind too.
    let detail = match suggestion.detail.as_str() {
        "" => name.to_string(),
        detail if detail == name => name.to_string(),
        detail => format!("{name} · {detail}"),
    };
    CompletionItem {
        label: suggestion.label,
        kind: Some(kind),
        detail: Some(detail),
        text_edit: Some(CompletionTextEdit::Edit(TextEdit {
            range,
            new_text: suggestion.insert,
        })),
        ..Default::default()
    }
}

impl CompletionProvider for SqlCompletion {
    fn completions(
        &self,
        text: &Rope,
        offset: usize,
        context: CompletionContext,
        _window: &mut Window,
        cx: &mut App,
    ) -> Task<anyhow::Result<CompletionResponse>> {
        let none = || Task::ready(Ok(CompletionResponse::Array(Vec::new())));
        let invoked = context.trigger_kind == CompletionTriggerKind::INVOKED;
        if !invoked && self.pasted.get() {
            return none();
        }
        let (rope, sql, dialect) = (text.clone(), text.to_string(), self.dialect);
        let schema = self.schema(cx);
        let recent = self
            .db
            .upgrade()
            .map(|db| db.read(cx).recent().to_vec())
            .unwrap_or_default();
        cx.background_spawn(async move {
            // Judged by the character before the caret: the one just typed, or
            // after a deletion the one left there.
            let typed = sql.get(..offset).and_then(|s| s.chars().next_back());
            let open = invoked
                || typed.is_some_and(|c| {
                    should_open(&sql, offset, c.encode_utf8(&mut [0; 4]), dialect)
                });
            if !open {
                return Ok(CompletionResponse::Array(Vec::new()));
            }
            let found = suggest(&sql, offset, &schema, dialect, &recent);
            let range = Range::new(
                rope.offset_to_position(found.replace.start),
                rope.offset_to_position(found.replace.end),
            );
            let items = found.items.into_iter().map(|s| item(s, range));
            Ok(CompletionResponse::Array(items.collect()))
        })
    }

    /// Every edit asks, so the open list never holds ranges of an older text.
    fn is_completion_trigger(&self, _offset: usize, new_text: &str, _cx: &mut App) -> bool {
        self.pasted.set(new_text.chars().count() > 1);
        true
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use gpui::{AppContext as _, Entity, Focusable as _, TestAppContext, VisualTestContext};
    use trlui_core::TrluiPaths;

    use crate::database::editor::{SqlEditor, bind_keys};
    use crate::database::session::DbSession;
    use crate::database::state::DbState;
    use crate::database::test_support::{sqlite, tab};
    use trlui_db::Dialect;

    struct Fixture<'a> {
        editor: Entity<SqlEditor>,
        session: Entity<DbSession>,
        cx: &'a mut VisualTestContext,
        _dir: tempfile::TempDir,
    }

    /// A connected editor on a database with one table.
    fn open(cx: &mut TestAppContext) -> Fixture<'_> {
        cx.executor().allow_parking();
        cx.update(|cx| {
            gpui_component::init(cx);
            bind_keys(cx);
            cx.set_reduce_motion(true);
        });
        let dir = tempfile::tempdir().unwrap();
        let paths = TrluiPaths::from_base(dir.path().join(".trlui"));
        let db = cx.new(|cx| DbState::new(paths, cx));
        let config = sqlite("a", dir.path().join("a.db"));
        let tab = tab(&config);
        let session: Entity<DbSession> = db.update(cx, |db, cx| {
            db.save_connection(config, cx);
            db.session(&tab, cx).unwrap()
        });
        session.update(cx, |s, cx| {
            s.run_now("create table customers (id, name)".into(), 0, cx)
        });
        let started = Instant::now();
        while session.read_with(cx, |s, _| s.schema().tables.is_empty()) {
            cx.run_until_parked();
            assert!(started.elapsed() < Duration::from_secs(5), "no schema");
            std::thread::sleep(Duration::from_millis(2));
        }
        let mut built = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let editor = cx.new(|cx| SqlEditor::new(db, tab, Dialect::Sqlite, window, cx));
            built = Some(editor.clone());
            gpui_component::Root::new(editor, window, cx)
        });
        let editor = built.unwrap();
        cx.update(|window, cx| {
            let handle = editor.read(cx).state().focus_handle(cx);
            window.focus(&handle, cx);
        });
        let mut f = Fixture {
            editor,
            session,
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
            for c in text.chars() {
                self.cx.simulate_input(&c.to_string());
                self.draw();
            }
        }

        fn text(&mut self) -> String {
            let editor = self.editor.clone();
            self.cx
                .update(|_, cx| editor.read(cx).state().read(cx).value().to_string())
        }

        /// The labels of the open list; empty when it is closed.
        fn list(&mut self) -> Vec<String> {
            let editor = self.editor.clone();
            self.cx.update(|_, cx| {
                let menu = editor.read(cx).state().read(cx).completion_menu_state();
                if !menu.open {
                    return Vec::new();
                }
                menu.items.iter().map(|i| i.label.clone()).collect()
            })
        }
    }

    #[gpui::test]
    fn typing_from_space_lists_tables(cx: &mut TestAppContext) {
        let mut f = open(cx);
        f.type_text("select * from ");
        // The table, then SQLite's own schema.
        assert_eq!(f.list(), ["customers", "main"]);
        f.type_text("cus");
        assert_eq!(f.list(), ["customers"]);
    }

    #[gpui::test]
    fn tab_and_enter_insert_the_table(cx: &mut TestAppContext) {
        let mut f = open(cx);
        f.type_text("select * from cus");
        f.press("enter");
        assert_eq!(f.text(), "select * from customers");
        assert!(f.list().is_empty());
        // With the list closed, Enter is a new line.
        f.press("enter");
        assert_eq!(f.text(), "select * from customers\n");
        f.press("backspace");
        f.press("backspace");
        f.type_text("s");
        f.press("tab");
        assert_eq!(f.text(), "select * from customers");
        assert!(f.list().is_empty());
    }

    #[gpui::test]
    fn the_table_taken_last_is_listed_first(cx: &mut TestAppContext) {
        let mut f = open(cx);
        let session = f.session.clone();
        session.update(f.cx, |s, cx| s.run_now("create table accounts (id)".into(), 0, cx));
        let started = Instant::now();
        while session.read_with(f.cx, |s, _| s.schema().tables.len() < 2) {
            f.draw();
            assert!(started.elapsed() < Duration::from_secs(5), "no schema");
            std::thread::sleep(Duration::from_millis(2));
        }
        f.type_text("select * from ");
        assert_eq!(f.list()[..2], ["accounts", "customers"]);
        f.type_text("cus");
        f.press("enter");
        f.type_text(";\n\nselect * from ");
        assert_eq!(f.list()[..2], ["customers", "accounts"]);
    }

    #[gpui::test]
    fn ctrl_space_opens_the_list(cx: &mut TestAppContext) {
        let mut f = open(cx);
        f.type_text("select ");
        assert!(f.list().is_empty());
        f.press("ctrl-space");
        assert!(!f.list().is_empty());
    }

    #[gpui::test]
    fn the_list_follows_deleting_and_closes_after_the_word(cx: &mut TestAppContext) {
        let mut f = open(cx);
        f.type_text("select * from cux");
        assert!(f.list().is_empty());
        f.press("backspace");
        assert_eq!(f.list(), ["customers"]);
        f.type_text("z ");
        assert!(f.list().is_empty());
    }
}
