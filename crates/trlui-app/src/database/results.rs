//! The results bar and what is below it: the table, or what went wrong.

use std::sync::Arc;

use gpui::{
    AnyElement, AppContext as _, Context, Entity, EventEmitter, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, Styled as _, Subscription, Window, div, px,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::EditorState;
use gpui_component::table::TableState;
use gpui_component::{h_flex, v_flex};
use trlui_db::model::{DbError, Outcome, RunReport};

use super::grid::{GridDelegate, grid};
use super::run::{elapsed_text, outcome_text};
use super::session::{Activity, ConnState, DbSession};
use crate::theme::{META_FONT_SIZE, Status, color, tokens};

const BAR_HEIGHT: f32 = 32.0;

pub enum ResultsEvent {
    /// Put the editor's caret at this byte.
    GoTo(usize),
    Retry,
    EditConnection,
}

pub struct ResultsView {
    session: Entity<DbSession>,
    /// For the line and column of an error.
    editor: Option<Entity<EditorState>>,
    table: Option<(Arc<RunReport>, Entity<TableState<GridDelegate>>)>,
    _observe: Subscription,
}

impl EventEmitter<ResultsEvent> for ResultsView {}

/// The line and column of byte `offset`, both counted from 1.
fn line_column(text: &str, offset: usize) -> (usize, usize) {
    let mut offset = offset.min(text.len());
    while !text.is_char_boundary(offset) {
        offset -= 1;
    }
    let before = &text[..offset];
    let line = before.matches('\n').count() + 1;
    let column = before
        .rsplit('\n')
        .next()
        .map_or(0, |last| last.chars().count());
    (line, column + 1)
}

impl ResultsView {
    pub fn new(session: Entity<DbSession>, _window: &mut Window, cx: &mut Context<Self>) -> Self {
        let observe = cx.observe(&session, |_, _, cx| cx.notify());
        Self {
            session,
            editor: None,
            table: None,
            _observe: observe,
        }
    }

    pub fn with_editor(mut self, editor: Entity<EditorState>) -> Self {
        self.editor = Some(editor);
        self
    }

    /// A table for the current rows, built once per result.
    fn table(
        &mut self,
        report: &Arc<RunReport>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<TableState<GridDelegate>> {
        if let Some((built, table)) = &self.table
            && Arc::ptr_eq(built, report)
        {
            return table.clone();
        }
        let delegate = GridDelegate::new(report.clone(), window, cx);
        let table = cx.new(|cx| {
            TableState::new(delegate, window, cx)
                .col_movable(false)
                .sortable(false)
                .col_selectable(false)
                .row_selectable(false)
                .cell_selectable(false)
                .row_header(false)
        });
        self.table = Some((report.clone(), table.clone()));
        table
    }

    fn bar(&self, cx: &mut Context<Self>) -> AnyElement {
        let session = self.session.read(cx);
        let (text, hex) = if let Activity::Running { since, .. } = session.activity() {
            (
                format!("Running… {}", elapsed_text(since.elapsed())),
                tokens::TEXT_MUTED,
            )
        } else if let Some(message) = session.message() {
            (message.to_string(), tokens::TEXT)
        } else {
            match session.last().map(|ran| &ran.result) {
                Some(Ok(report)) => (outcome_text(report), tokens::TEXT_MUTED),
                Some(Err(_)) => ("Failed".to_string(), Status::Error.hex()),
                None => (String::new(), tokens::TEXT_MUTED),
            }
        };
        h_flex()
            .h(px(BAR_HEIGHT))
            .flex_none()
            .w_full()
            .px(px(12.0))
            .border_b_1()
            .border_color(color(tokens::BORDER))
            .text_size(px(META_FONT_SIZE))
            .text_color(color(hex))
            .child(div().min_w_0().truncate().child(text))
            .into_any_element()
    }

    fn error_block(error: &DbError) -> gpui::Div {
        let muted = |text: String| {
            div()
                .text_color(color(tokens::TEXT_MUTED))
                .child(text)
        };
        v_flex()
            .gap_2()
            .p(px(16.0))
            .child(
                div()
                    .text_color(color(Status::Error.hex()))
                    .child(error.message.clone()),
            )
            .children(error.detail.clone().map(muted))
            .children(error.hint.clone().map(|hint| muted(format!("Hint: {hint}"))))
            .children(error.code.clone().map(|code| muted(format!("Code: {code}"))))
    }

    fn body(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let session = self.session.read(cx);
        if let ConnState::Failed(error) = session.conn() {
            return Self::error_block(error)
                .child(
                    h_flex()
                        .gap_2()
                        .child(
                            Button::new("retry-connect")
                                .label("Retry")
                                .on_click(cx.listener(|_, _, _, cx| cx.emit(ResultsEvent::Retry))),
                        )
                        .child(
                            Button::new("edit-connection")
                                .label("Edit connection")
                                .on_click(
                                    cx.listener(|_, _, _, cx| {
                                        cx.emit(ResultsEvent::EditConnection)
                                    }),
                                ),
                        ),
                )
                .into_any_element();
        }
        let Some(ran) = session.last() else {
            return div().into_any_element();
        };
        match ran.result.clone() {
            Err(error) => {
                let link = error.position.map(|position| {
                    let offset = ran.sql_start + position;
                    let (line, column) = match &self.editor {
                        Some(editor) => line_column(&editor.read(cx).value(), offset),
                        None => line_column(&ran.sql, position),
                    };
                    h_flex().child(
                        Button::new("error-position")
                            .link()
                            .label(format!("Line {line}, column {column}"))
                            .on_click(cx.listener(move |_, _, _, cx| {
                                cx.emit(ResultsEvent::GoTo(offset))
                            })),
                    )
                });
                Self::error_block(&error)
                    .debug_selector(|| "query-error".into())
                    .children(link)
                    .into_any_element()
            }
            Ok(report) => {
                let Outcome::Rows(set) = &report.outcome else {
                    return div().into_any_element();
                };
                let empty = set.rows.is_empty();
                let table = self.table(&report, window, cx);
                v_flex()
                    .size_full()
                    .child(div().flex_1().min_h_0().child(grid(&table)))
                    .children(empty.then(|| {
                        div()
                            .debug_selector(|| "no-rows".into())
                            .px(px(12.0))
                            .py(px(8.0))
                            .text_color(color(tokens::TEXT_MUTED))
                            .child("No rows")
                    }))
                    .into_any_element()
            }
        }
    }
}

impl Render for ResultsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let bar = self.bar(cx);
        let body = self.body(window, cx);
        v_flex()
            .size_full()
            .min_h_0()
            .child(bar)
            .child(div().flex_1().min_h_0().child(body))
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use gpui::{Entity, TestAppContext};

    use super::*;
    use crate::database::test_support::sqlite;

    #[gpui::test]
    fn a_result_with_no_rows_shows_headers(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        cx.update(gpui_component::init);
        let dir = tempfile::tempdir().unwrap();
        let config = sqlite("a", dir.path().join("a.db"));
        let tmp = dir.path().join("tmp");
        let session = cx.new(|cx| DbSession::new(config, tmp, cx));
        let mut built = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| ResultsView::new(session.clone(), window, cx));
            built = Some(view.clone());
            gpui_component::Root::new(view, window, cx)
        });
        let run = |cx: &mut gpui::VisualTestContext, sql: &str| {
            session.update(cx, |s, cx| s.run_now(sql.into(), 0, cx));
            let started = Instant::now();
            loop {
                cx.run_until_parked();
                cx.update(|window, cx| window.draw(cx).clear(cx));
                if session.read_with(cx, |s, _| matches!(s.activity(), Activity::Idle)) {
                    break;
                }
                assert!(started.elapsed() < Duration::from_secs(5), "timed out");
                std::thread::sleep(Duration::from_millis(2));
            }
            cx.update(|window, cx| window.draw(cx).clear(cx));
            cx.update(|window, cx| window.draw(cx).clear(cx));
        };
        run(cx, "create table t (some_column)");
        run(cx, "select * from t");
        assert!(cx.debug_bounds("header-some_column").is_some());
        assert!(cx.debug_bounds("no-rows").is_some());

        run(cx, "select nope from t");
        assert!(cx.debug_bounds("query-error").is_some());
        assert!(cx.debug_bounds("header-some_column").is_none());
    }

    struct Grid<'a> {
        session: Entity<DbSession>,
        cx: &'a mut gpui::VisualTestContext,
        _dir: tempfile::TempDir,
    }

    /// The results of `select`, drawn and with the grid's keys bound.
    fn grid<'a>(cx: &'a mut TestAppContext, select: &str) -> Grid<'a> {
        cx.executor().allow_parking();
        cx.update(|cx| {
            gpui_component::init(cx);
            crate::database::grid::bind_keys(cx);
            cx.set_reduce_motion(true);
        });
        let dir = tempfile::tempdir().unwrap();
        let config = sqlite("a", dir.path().join("a.db"));
        let tmp = dir.path().join("tmp");
        let session = cx.new(|cx| DbSession::new(config, tmp, cx));
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| ResultsView::new(session.clone(), window, cx));
            gpui_component::Root::new(view, window, cx)
        });
        let mut grid = Grid {
            session,
            cx,
            _dir: dir,
        };
        grid.run(select);
        grid
    }

    const SELECT: &str = "select 1 as a, 'x' as b union all select 2, 'y' union all select 3, 'z'";

    impl Grid<'_> {
        fn draw(&mut self) {
            self.cx.run_until_parked();
            self.cx.update(|window, cx| window.draw(cx).clear(cx));
            self.cx.update(|window, cx| window.draw(cx).clear(cx));
            self.cx.run_until_parked();
        }

        fn run(&mut self, sql: &str) {
            self.session.update(self.cx, |s, cx| s.run_now(sql.into(), 0, cx));
            let started = Instant::now();
            loop {
                self.draw();
                if self
                    .session
                    .read_with(self.cx, |s, _| matches!(s.activity(), Activity::Idle))
                {
                    break;
                }
                assert!(started.elapsed() < Duration::from_secs(5), "timed out");
                std::thread::sleep(Duration::from_millis(2));
            }
            self.draw();
        }

        fn at(&mut self, selector: &'static str) -> gpui::Point<gpui::Pixels> {
            self.cx.debug_bounds(selector).expect(selector).center()
        }

        fn click(&mut self, selector: &'static str, modifiers: gpui::Modifiers) {
            let at = self.at(selector);
            self.cx.simulate_click(at, modifiers);
            self.draw();
        }

        fn drag(&mut self, from: &'static str, to: &'static str) {
            let (from, to) = (self.at(from), self.at(to));
            let none = gpui::Modifiers::default();
            self.cx.simulate_mouse_down(from, gpui::MouseButton::Left, none);
            self.draw();
            self.cx.simulate_mouse_move(to, gpui::MouseButton::Left, none);
            self.draw();
            self.cx.simulate_mouse_up(to, gpui::MouseButton::Left, none);
            self.draw();
        }

        fn press(&mut self, key: &str) {
            self.cx.simulate_keystrokes(key);
            self.draw();
        }

        fn copied(&mut self) -> String {
            self.cx
                .update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()))
                .unwrap_or_default()
        }
    }

    const COPY: &str = if cfg!(target_os = "macos") {
        "cmd-c"
    } else {
        "ctrl-c"
    };
    const ALL: &str = if cfg!(target_os = "macos") {
        "cmd-a"
    } else {
        "ctrl-a"
    };

    #[gpui::test]
    fn cells_are_selected_by_click_drag_and_keys(cx: &mut TestAppContext) {
        let mut g = grid(cx, SELECT);
        let none = gpui::Modifiers::default();
        g.click("cell-1-1", none);
        g.press(COPY);
        assert_eq!(g.copied(), "y");
        g.press("shift-left");
        g.press("shift-down");
        g.press(COPY);
        assert_eq!(g.copied(), "2\ty\n3\tz".replace('\n', line_end()));
        g.drag("cell-0-0", "cell-1-1");
        g.press(COPY);
        assert_eq!(g.copied(), "1\tx\n2\ty".replace('\n', line_end()));
        g.click("cell-2-0", gpui::Modifiers::shift());
        g.press(COPY);
        assert_eq!(g.copied(), "1\n2\n3".replace('\n', line_end()));
    }

    /// The line ending `tsv` writes.
    fn line_end() -> &'static str {
        let row = [trlui_db::model::Cell::Null];
        match trlui_db::export::tsv(None, &[&row, &row]).as_str() {
            "\r\n" => "\r\n",
            _ => "\n",
        }
    }

    #[gpui::test]
    fn rows_are_selected_by_their_numbers_and_all_by_key(cx: &mut TestAppContext) {
        let mut g = grid(cx, SELECT);
        g.drag("row-1", "row-2");
        g.press(COPY);
        assert_eq!(g.copied(), "2\ty\n3\tz".replace('\n', line_end()));
        g.press(ALL);
        g.press(COPY);
        assert_eq!(g.copied(), "1\tx\n2\ty\n3\tz".replace('\n', line_end()));
        g.press("escape");
        g.cx.update(|_, cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string("kept".into())));
        g.press(COPY);
        assert_eq!(g.copied(), "kept");
    }

    #[gpui::test]
    fn large_copies_are_built_in_the_background(cx: &mut TestAppContext) {
        let mut g = grid(cx, "select printf('%.*c', 2000000, 'x') as big");
        g.click("cell-0-0", gpui::Modifiers::default());
        g.press(COPY);
        assert_eq!(g.copied().len(), 2_000_000);
    }
}
