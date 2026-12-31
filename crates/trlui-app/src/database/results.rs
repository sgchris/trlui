//! The results bar and what is below it: the table, or what went wrong.

use std::sync::Arc;

use gpui::{
    AnyElement, AppContext as _, ClipboardItem, Context, Entity, EventEmitter, Focusable as _,
    InteractiveElement as _,
    IntoElement, ParentElement as _, Render, Styled as _, Subscription, Task, Window, div, px,
};
use chrono::Local;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::notification::Notification;
use gpui_component::input::{Editor, EditorState};
use gpui_component::resizable::{ResizableState, h_resizable, resizable_panel};
use gpui_component::table::TableState;
use gpui_component::{Disableable as _, Selectable as _, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit_assets::IconName;
use trlui_db::export::{TextFormat, copy_result};
use trlui_db::model::{DbError, Outcome, RunReport};
use trlui_db::sql::variables::SourceMap;
use trlui_db::store::DbUi;

use super::grid::{GridDelegate, grid};
use super::json_view::{self, MAX_JSON_BYTES, json_text};
use super::run::{elapsed_text, grouped, outcome_text};
use super::session::{
    Activity, ConnState, DbSession, ExportFormat, ExportPlan, ResultMode, export_plan,
    suggested_file_name,
};
use super::state::DbState;
use super::value_panel::{
    CloseValue, GRID_MIN_WIDTH, MIN_WIDTH as PANEL_MIN_WIDTH, ValuePanel, panel_width,
};
use crate::ui::{cut_text, icon_button};
use crate::theme::{META_FONT_SIZE, Status, color, tokens};

const BAR_HEIGHT: f32 = 32.0;
/// The most text put on the clipboard.
const COPY_LIMIT: usize = 50 * 1024 * 1024;

pub enum ResultsEvent {
    /// Put the editor's caret at this byte.
    GoTo(usize),
    Retry,
    EditConnection,
}

struct BuiltTable {
    report: Arc<RunReport>,
    table: Entity<TableState<GridDelegate>>,
    _observe: Subscription,
}

/// The JSON view of one result.
struct Json {
    report: Arc<RunReport>,
    /// None while the text is built.
    built: Option<(Entity<EditorState>, Option<String>)>,
    _build: Task<()>,
}

pub struct ResultsView {
    session: Entity<DbSession>,
    /// For the line and column of an error.
    editor: Option<Entity<EditorState>>,
    table: Option<BuiltTable>,
    panel: Option<(Entity<ValuePanel>, Subscription)>,
    json: Option<Json>,
    /// Where the panel's width is kept.
    db: Option<Entity<DbState>>,
    split: Entity<ResizableState>,
    /// The width the split was laid out for.
    split_width: f32,
    /// The copy being built, if any.
    copying: Option<Task<()>>,
    _observe: Subscription,
}

impl EventEmitter<ResultsEvent> for ResultsView {}

/// Where an error at `position` in the sent SQL is: the editor offset, and the
/// line and column to show.
fn error_place(
    editor: Option<&str>,
    sql: &str,
    source: &SourceMap,
    position: usize,
) -> (usize, usize, usize) {
    let offset = source.offset(position);
    let (line, column) = match editor {
        Some(text) => line_column(text, offset),
        None => line_column(sql, position),
    };
    (offset, line, column)
}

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
        let split = cx.new(|_| ResizableState::default());
        let observe = cx.observe(&session, |_, _, cx| cx.notify());
        Self {
            session,
            editor: None,
            table: None,
            panel: None,
            json: None,
            db: None,
            split,
            split_width: 0.0,
            copying: None,
            _observe: observe,
        }
    }

    pub fn with_editor(mut self, editor: Entity<EditorState>) -> Self {
        self.editor = Some(editor);
        self
    }

    pub fn with_db(mut self, db: Entity<DbState>) -> Self {
        self.db = Some(db);
        self
    }

    #[cfg(test)]
    pub fn panel_text(&self, cx: &gpui::App) -> Option<String> {
        self.panel.as_ref().map(|(panel, _)| panel.read(cx).text(cx))
    }

    #[cfg(test)]
    pub fn json_shown(&self, cx: &gpui::App) -> Option<String> {
        if self.session.read(cx).mode() != ResultMode::Json {
            return None;
        }
        let (editor, _) = self.json.as_ref()?.built.as_ref()?;
        Some(editor.read(cx).value().to_string())
    }

    fn show_as(&mut self, mode: ResultMode, cx: &mut Context<Self>) {
        // The JSON view has no value panel.
        if mode == ResultMode::Json
            && let Some(built) = &self.table
        {
            built.table.update(cx, |table, cx| {
                table.delegate_mut().value_open = false;
                cx.notify();
            });
            self.panel = None;
        }
        self.session.update(cx, |s, cx| s.set_mode(mode, cx));
    }

    /// The rows as JSON, built in the background once per result.
    fn json_view(
        &mut self,
        report: &Arc<RunReport>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if self
            .json
            .as_ref()
            .is_none_or(|json| !Arc::ptr_eq(&json.report, report))
        {
            let source = report.clone();
            let text = cx.background_spawn(async move {
                match &source.outcome {
                    Outcome::Rows(set) => Some(json_text(set, MAX_JSON_BYTES)),
                    _ => None,
                }
            });
            let build = cx.spawn_in(window, async move |this, cx| {
                let Some(json) = text.await else {
                    return;
                };
                this.update_in(cx, |this, window, cx| {
                    let notice = (json.shown < json.total).then(|| {
                        if json.shown == 0 {
                            "The first record is too large to show here. Download saves all rows."
                                .to_string()
                        } else {
                            format!(
                                "Showing the first {} of {} records here. Download saves all rows.",
                                grouped(json.shown as u64),
                                grouped(json.total as u64)
                            )
                        }
                    });
                    let editor = json_view::editor(json.text, json.first_lines, window, cx);
                    if let Some(shown) = &mut this.json {
                        shown.built = Some((editor, notice));
                        cx.notify();
                    }
                })
                .ok();
            });
            self.json = Some(Json {
                report: report.clone(),
                built: None,
                _build: build,
            });
        }
        let Some((editor, notice)) = self.json.as_ref().and_then(|json| json.built.as_ref()) else {
            return div().into_any_element();
        };
        v_flex()
            .size_full()
            .debug_selector(|| "json-view".into())
            .children(notice.clone().map(|notice| {
                div()
                    .flex_none()
                    .px(px(12.0))
                    .py(px(4.0))
                    .text_size(px(META_FONT_SIZE))
                    .text_color(color(tokens::TEXT_MUTED))
                    .child(notice)
            }))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .child(Editor::new(editor).appearance(false).readonly(true).h_full()),
            )
            .into_any_element()
    }

    /// The buttons that copy and save the rows, or the one that stops saving.
    fn actions(&self, cx: &mut Context<Self>) -> AnyElement {
        let session = self.session.read(cx);
        if session.export_in_flight() {
            return Button::new("cancel-download")
                .small()
                .label("Cancel")
                .on_click(cx.listener(|this, _, _, cx| {
                    this.session.update(cx, |s, cx| s.stop_export(cx));
                }))
                .into_any_element();
        }
        let Some(Ok(report)) = session.last().map(|ran| &ran.result) else {
            return div().into_any_element();
        };
        let Outcome::Rows(set) = &report.outcome else {
            return div().into_any_element();
        };
        let busy = !matches!(session.activity(), Activity::Idle);
        let (disabled, tooltip) = match export_plan(set) {
            ExportPlan::FromMemory => (false, "Download".to_string()),
            ExportPlan::RunAgain => (
                busy,
                "Download. Runs the query again to save every row".to_string(),
            ),
            ExportPlan::Unavailable(reason) => (true, reason),
        };
        let copy = div().debug_selector(|| "copy".into()).child(
            icon_button("copy", IconName::Copy)
                .tooltip("Copy rows")
                .on_click(cx.listener(|this, _, window, cx| this.copy_rows(window, cx))),
        );
        let download = div().debug_selector(|| "download".into()).child(
            icon_button("download", IconName::Download)
                .disabled(disabled)
                .tooltip(tooltip)
                .on_click(cx.listener(|this, _, window, cx| this.choose_file(window, cx))),
        );
        h_flex()
            .flex_none()
            .gap_1()
            .child(copy)
            .child(download)
            .into_any_element()
    }

    /// Put the rows on the clipboard, in the format of the view.
    fn copy_rows(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(report) = self.session.read(cx).report() else {
            return;
        };
        let format = match self.session.read(cx).mode() {
            ResultMode::Table => TextFormat::Csv,
            ResultMode::Json => TextFormat::Json,
        };
        let copied = cx.background_spawn(async move {
            match &report.outcome {
                Outcome::Rows(set) => Some(copy_result(set, format, COPY_LIMIT)),
                _ => None,
            }
        });
        // A newer copy replaces one still being built.
        self.copying = Some(cx.spawn_in(window, async move |_, cx| {
            let Some(copied) = copied.await else {
                return;
            };
            cx.update(|window, cx| match copied {
                Ok(copied) => {
                    let rows = grouped(copied.rows);
                    let said = if copied.partial {
                        format!("Copied the first {rows} rows. Download saves all rows.")
                    } else {
                        format!("Copied {rows} rows")
                    };
                    cx.write_to_clipboard(ClipboardItem::new_string(copied.text));
                    window.push_notification(Notification::success(said), cx);
                }
                Err(e) => {
                    let said = format!("Couldn't copy the rows: {e}. Download saves all rows.");
                    window.push_notification(Notification::error(said).autohide(false), cx);
                }
            })
            .ok();
        }));
    }

    /// Ask where to save, in the format of the view, then save.
    fn choose_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // The result on screen now, whatever finishes while the dialog is open.
        let Some(report) = self.session.read(cx).report() else {
            return;
        };
        let (name, format) = {
            let session = self.session.read(cx);
            let format = match session.mode() {
                ResultMode::Table => ExportFormat::Csv,
                ResultMode::Json => ExportFormat::Json,
            };
            let name = &session.config().name;
            (suggested_file_name(name, Local::now(), format), format)
        };
        let folder = dirs::download_dir()
            .or_else(dirs::home_dir)
            .unwrap_or_default();
        let chosen = cx.prompt_for_new_path(&folder, Some(&name));
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(target))) = chosen.await else {
                return;
            };
            this.update_in(cx, |this, window, cx| {
                let started = this
                    .session
                    .update(cx, |s, cx| s.export_report(report, target, format, cx));
                if let Err(why) = started {
                    window.push_notification(Notification::error(why).autohide(false), cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// The Table | JSON switch.
    fn switch(&self, mode: ResultMode, cx: &mut Context<Self>) -> impl IntoElement {
        let choice = |id: &'static str, label: &'static str, to: ResultMode| {
            div().debug_selector(move || id.into()).child(
                Button::new(id)
                    .ghost()
                    .small()
                    .label(label)
                    .selected(mode == to)
                    .on_click(cx.listener(move |this, _, _, cx| this.show_as(to, cx))),
            )
        };
        h_flex()
            .flex_none()
            .mr(px(12.0))
            .gap_1()
            .child(choice("view-table", "Table", ResultMode::Table))
            .child(choice("view-json", "JSON", ResultMode::Json))
    }

    /// Show what the grid asks for: the selected cell, while the panel is open.
    fn sync_panel(
        &mut self,
        table: &Entity<TableState<GridDelegate>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let delegate = table.read(cx).delegate();
        if !delegate.value_open {
            if self.panel.take().is_some() {
                // Focus may have been in the panel.
                window.focus(&table.focus_handle(cx), cx);
                cx.notify();
            }
            return;
        }
        let selection = delegate.selection();
        let shown = self.panel.as_ref().map(|(panel, _)| panel.read(cx).at);
        // A block keeps the value that is shown.
        let wanted = selection
            .single()
            .or_else(|| selection.head().filter(|_| shown.is_none()));
        let Some(at) = wanted.filter(|at| shown != Some(*at)) else {
            return;
        };
        let report = delegate.report();
        let panel = cx.new(|cx| ValuePanel::new(report, at, window, cx));
        let table = table.clone();
        let close = cx.subscribe(&panel, move |_, _, _: &CloseValue, cx| {
            table.update(cx, |table, cx| {
                table.delegate_mut().value_open = false;
                cx.notify();
            });
        });
        if self.panel.is_none() {
            self.split_width = 0.0;
        }
        self.panel = Some((panel, close));
        cx.notify();
    }

    /// The grid, with the value panel to its right when open.
    fn grid_and_value(
        &mut self,
        table: &Entity<TableState<GridDelegate>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some((panel, _)) = &self.panel else {
            return grid(table).into_any_element();
        };
        let panel = panel.clone();
        let available = f32::from(window.viewport_size().width);
        // A new window width applies the saved share again.
        if self.split_width != available {
            self.split_width = available;
            self.split = cx.new(|_| ResizableState::default());
        }
        let fraction = self
            .db
            .as_ref()
            .map_or_else(DbUi::default, |db| db.read(cx).ui().clone())
            .value_panel_fraction;
        let width = panel_width(fraction, available);
        let db = self.db.clone();
        h_resizable("results-split")
            .with_state(&self.split)
            .on_resize(move |state, _, cx| {
                let (Some(db), Some(&panel)) = (&db, state.read(cx).sizes().get(1)) else {
                    return;
                };
                let fraction = f32::from(panel) / available;
                db.update(cx, |db, cx| db.set_fractions(None, Some(fraction), cx));
            })
            .child(
                resizable_panel()
                    .size_range(px(GRID_MIN_WIDTH)..px(available))
                    .child(grid(table)),
            )
            .child(
                resizable_panel()
                    .size(px(width))
                    .size_range(px(PANEL_MIN_WIDTH)..px(panel_width(1.0, available)))
                    .child(panel),
            )
            .into_any_element()
    }

    /// A table for the current rows, built once per result.
    fn table(
        &mut self,
        report: &Arc<RunReport>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<TableState<GridDelegate>> {
        if let Some(built) = &self.table
            && Arc::ptr_eq(&built.report, report)
        {
            return built.table.clone();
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
        // A new result closes the panel.
        self.panel = None;
        let observe = cx.observe_in(&table, window, |this, table, window, cx| {
            this.sync_panel(&table, window, cx);
        });
        self.table = Some(BuiltTable {
            report: report.clone(),
            table: table.clone(),
            _observe: observe,
        });
        table
    }

    fn bar(&self, cx: &mut Context<Self>) -> AnyElement {
        let session = self.session.read(cx);
        let saving = session
            .export_rows()
            .map(|rows| format!("Saving · {} rows", grouped(rows)));
        let (text, hex) = if let Some(saving) = saving {
            (saving, tokens::TEXT)
        } else if let Activity::Running { since, .. } = session.activity() {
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
        let mode = session.mode();
        h_flex()
            .h(px(BAR_HEIGHT))
            .flex_none()
            .w_full()
            .px(px(12.0))
            .border_b_1()
            .border_color(color(tokens::BORDER))
            .text_size(px(META_FONT_SIZE))
            .text_color(color(hex))
            .child(self.switch(mode, cx))
            .child(cut_text("results-status", text))
            .child(div().flex_1())
            .child(self.actions(cx))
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
                    let editor = self.editor.as_ref().map(|e| e.read(cx).value());
                    let (offset, line, column) =
                        error_place(editor.as_deref(), &ran.sql, &ran.source, position);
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
                if self.session.read(cx).mode() == ResultMode::Json && !empty {
                    // The table of an older result mustn't come back later.
                    self.table(&report, window, cx);
                    return self.json_view(&report, window, cx);
                }
                let table = self.table(&report, window, cx);
                v_flex()
                    .size_full()
                    .child(div().flex_1().min_h_0().child(self.grid_and_value(&table, window, cx)))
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

    use trlui_db::sql::statements::split;
    use trlui_db::sql::variables::fill;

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

    #[test]
    fn an_error_after_a_filled_value_points_into_the_editor() {
        let t = "c := 'a much longer value'\nselect {{c}},\n  oops";
        let d = trlui_db::Dialect::Postgres;
        let query = split(t, d).pop().unwrap();
        let filled = fill(t, &query, d).unwrap();
        let position = filled.sql.find("oops").unwrap();
        assert_eq!(
            error_place(Some(t), &filled.sql, &filled.source, position),
            (t.find("oops").unwrap(), 3, 3)
        );
        // Without the editor the place is read from the query as sent.
        assert_eq!(
            error_place(None, &filled.sql, &filled.source, position),
            (t.find("oops").unwrap(), 2, 3)
        );
    }

    struct Grid<'a> {
        session: Entity<DbSession>,
        view: Entity<ResultsView>,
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
        let mut built = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| ResultsView::new(session.clone(), window, cx));
            built = Some(view.clone());
            gpui_component::Root::new(view, window, cx)
        });
        let mut grid = Grid {
            view: built.unwrap(),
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

    impl Grid<'_> {
        fn double_click(&mut self, selector: &'static str) {
            let position = self.at(selector);
            self.cx.simulate_event(gpui::MouseDownEvent {
                position,
                button: gpui::MouseButton::Left,
                modifiers: gpui::Modifiers::default(),
                click_count: 2,
                first_mouse: false,
            });
            self.cx.simulate_mouse_up(
                position,
                gpui::MouseButton::Left,
                gpui::Modifiers::default(),
            );
            self.draw();
        }

        /// The value in the open panel.
        fn shown(&mut self) -> Option<String> {
            let view = self.view.clone();
            self.cx.update(|_, cx| view.read(cx).panel_text(cx))
        }
    }

    #[gpui::test]
    fn double_click_opens_selection_updates_escape_closes(cx: &mut TestAppContext) {
        let mut g = grid(cx, SELECT);
        let none = gpui::Modifiers::default();
        g.click("cell-0-1", none);
        assert_eq!(g.shown(), None);
        g.double_click("cell-0-1");
        assert_eq!(g.shown().as_deref(), Some("x"));
        assert!(g.cx.debug_bounds("value-panel").is_some());
        g.click("cell-2-1", none);
        assert_eq!(g.shown().as_deref(), Some("z"));
        g.press("down");
        g.press("up");
        assert_eq!(g.shown().as_deref(), Some("y"));
        g.press("escape");
        assert_eq!(g.shown(), None);
        assert!(g.cx.debug_bounds("value-panel").is_none());
        // Enter opens it, its button closes it, and so does a new result.
        g.press("enter");
        assert_eq!(g.shown().as_deref(), Some("y"));
        g.click("value-close", none);
        assert_eq!(g.shown(), None);
        g.double_click("cell-0-0");
        g.run("select 9");
        assert_eq!(g.shown(), None);
    }

    impl Grid<'_> {
        /// The text of the JSON view, once it is shown.
        fn json(&mut self) -> Option<String> {
            let view = self.view.clone();
            self.cx.update(|_, cx| view.read(cx).json_shown(cx))
        }
    }

    #[gpui::test]
    fn switching_views_keeps_the_result(cx: &mut TestAppContext) {
        let mut g = grid(cx, SELECT);
        let none = gpui::Modifiers::default();
        g.double_click("cell-0-1");
        assert!(g.shown().is_some());
        g.click("view-json", none);
        assert!(g.json().unwrap().starts_with("{\n  \"a\": 1,\n  \"b\": \"x\"\n}\n{"));
        assert!(g.cx.debug_bounds("json-view").is_some());
        assert!(g.cx.debug_bounds("header-a").is_none());
        assert_eq!(g.shown(), None, "the JSON view has no value panel");
        g.click("view-table", none);
        assert!(g.cx.debug_bounds("header-a").is_some());
        assert!(g.json().is_none());
        // The choice is kept for the next result of this connection.
        g.click("view-json", none);
        g.run("select 7 as n");
        assert_eq!(g.json().as_deref(), Some("{\n  \"n\": 7\n}"));
    }

    #[gpui::test]
    fn download_saves_in_the_format_of_the_view(cx: &mut TestAppContext) {
        let mut g = grid(cx, SELECT);
        let none = gpui::Modifiers::default();
        let dir = tempfile::tempdir().unwrap();
        for (view, file) in [("view-table", "out.csv"), ("view-json", "out.json")] {
            g.click(view, none);
            g.click("download", none);
            let target = dir.path().join(file);
            let chosen = target.clone();
            g.cx.simulate_new_path_selection(move |_| Some(chosen));
            let started = Instant::now();
            while !target.exists() {
                g.draw();
                assert!(started.elapsed() < Duration::from_secs(5), "no {file}");
                std::thread::sleep(Duration::from_millis(2));
            }
        }
        let csv = std::fs::read_to_string(dir.path().join("out.csv")).unwrap();
        assert_eq!(csv, "a,b\r\n1,x\r\n2,y\r\n3,z\r\n");
        let json = std::fs::read_to_string(dir.path().join("out.json")).unwrap();
        assert!(json.starts_with("[\n  {\n    \"a\": 1"), "{json}");
    }

    #[gpui::test]
    fn the_copy_button_copies_in_the_format_of_the_view(cx: &mut TestAppContext) {
        let mut g = grid(cx, SELECT);
        let none = gpui::Modifiers::default();
        for (view, start) in [
            ("view-table", "a,b\r\n1,x\r\n2,y\r\n3,z\r\n"),
            ("view-json", "[\n  {\n    \"a\": 1"),
        ] {
            g.click(view, none);
            g.click("copy", none);
            let started = Instant::now();
            while !g.copied().starts_with(start) {
                g.draw();
                assert!(started.elapsed() < Duration::from_secs(5), "{view}: {:?}", g.copied());
                std::thread::sleep(Duration::from_millis(2));
            }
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

    #[gpui::test]
    fn holding_the_button_inside_the_grid_keeps_the_selection(cx: &mut TestAppContext) {
        let mut g = grid(cx, SELECT);
        let none = gpui::Modifiers::default();
        let at = g.at("cell-2-1");
        g.cx.simulate_mouse_down(at, gpui::MouseButton::Left, none);
        g.draw();
        let moved = at + gpui::point(gpui::px(1.0), gpui::px(0.0));
        g.cx.simulate_mouse_move(moved, gpui::MouseButton::Left, none);
        for _ in 0..5 {
            g.cx.executor().advance_clock(Duration::from_millis(60));
            g.draw();
        }
        g.cx.simulate_mouse_up(moved, gpui::MouseButton::Left, none);
        g.draw();
        g.press(COPY);
        assert_eq!(g.copied(), "z");
    }

    #[gpui::test]
    fn dragging_row_numbers_keeps_the_column(cx: &mut TestAppContext) {
        let mut g = grid(cx, SELECT);
        let none = gpui::Modifiers::default();
        g.click("cell-0-1", none);
        let at = g.at("row-1");
        g.cx.simulate_mouse_down(at, gpui::MouseButton::Left, none);
        g.draw();
        let moved = at + gpui::point(gpui::px(1.0), gpui::px(0.0));
        g.cx.simulate_mouse_move(moved, gpui::MouseButton::Left, none);
        for _ in 0..5 {
            g.cx.executor().advance_clock(Duration::from_millis(60));
            g.draw();
        }
        let view = g.view.clone();
        let head = g.cx.update(|_, cx| {
            let built = view.read(cx).table.as_ref().expect("a table");
            built.table.read(cx).delegate().selection().head()
        });
        assert_eq!(head, Some((1, 1)));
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
