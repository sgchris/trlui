//! The results bar and what is below it: the table, or what went wrong.

use std::sync::Arc;

use gpui::{
    AnyElement, AppContext as _, Context, Entity, EventEmitter, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, Styled as _, Subscription, Window, div, px,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::EditorState;
use gpui_component::table::{DataTable, TableState};
use gpui_component::{Sizable as _, Size, h_flex, v_flex};
use trlui_db::model::{DbError, Outcome, RunReport};

use super::grid::GridDelegate;
use super::run::{elapsed_text, outcome_text};
use super::session::{Activity, ConnState, DbSession};
use crate::theme::{META_FONT_SIZE, Status, color, tokens};

const BAR_HEIGHT: f32 = 32.0;
const ROW_HEIGHT: f32 = 28.0;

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
        let delegate = GridDelegate::new(report.clone(), window);
        let table = cx.new(|cx| {
            TableState::new(delegate, window, cx)
                .col_movable(false)
                .sortable(false)
                .col_selectable(false)
                .row_selectable(false)
                .cell_selectable(true)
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
                let grid = DataTable::new(&table)
                    .stripe(true)
                    .bordered(false)
                    .with_size(Size::Size(px(ROW_HEIGHT)));
                v_flex()
                    .size_full()
                    .child(div().flex_1().min_h_0().child(grid))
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

    use gpui::{AppContext as _, TestAppContext};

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
}
