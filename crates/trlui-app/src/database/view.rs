//! Everything below the title bar while the Database tab is shown.

use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, EntityId, FocusHandle, Focusable as _,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, Styled as _, Subscription,
    ScrollHandle, Task, Window, div, prelude::FluentBuilder as _, px,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::notification::Notification;
use gpui_component::resizable::{ResizableState, h_resizable, resizable_panel, v_resizable};
use gpui_component::{TITLE_BAR_HEIGHT, WindowExt as _, v_flex};
use gpui_kit_assets::IconName;
use trlui_core::ids::{ConnectionId, TabId};
use trlui_db::model::{ErrorKind, TxState};

use super::chat_panel::{CHAT_MAX, CHAT_MIN, ChatUi};
use super::claude::ClaudeHost;
use super::connection_form::{self, FormMode};
use super::editor::{RunQuery, SqlEditor, SqlEditorEvent, StopQuery};
use super::login_dialog;
use super::results::{ResultsEvent, ResultsView};
use super::run::grouped;
use super::session::{Activity, ConnState, DbSession, Exported, RunRequest};
use super::state::DbState;
use super::tab_bar::{
    CloseQueryTab, NewQueryTab, NextQueryTab, PreviousQueryTab, Renaming, delete_body,
    disconnect_body,
};
use crate::shell::confirm::{ConfirmSpec, open_confirm, open_query_confirm};
use crate::theme::{QUERY_TAB_BAR_HEIGHT, color, tokens};
use crate::ui::icon;

pub(super) const TOP_BAR_HEIGHT: f32 = 44.0;
const EDITOR_MIN: f32 = 120.0;
const RESULTS_MIN: f32 = 160.0;
/// How often the elapsed time is redrawn.
const TICK: Duration = Duration::from_millis(100);

/// The editor's height for a saved fraction of the `available` height.
pub fn editor_height(fraction: f32, available: f32) -> f32 {
    (fraction * available)
        .min(available - RESULTS_MIN)
        .max(EDITOR_MIN)
}

/// What a download's end says, with a way to the file.
fn download_notice(done: &Exported) -> Notification {
    let file = done.target.file_name().unwrap_or_default().to_string_lossy();
    match &done.result {
        Ok(rows) => {
            let target = done.target.clone();
            Notification::success(format!("Saved {} rows to {file}", grouped(*rows))).action(
                move |_, _, _| {
                    let target = target.clone();
                    Button::new("show-in-folder")
                        .label("Show in folder")
                        .on_click(move |_, _, cx| cx.reveal_path(&target))
                },
            )
        }
        Err(why) => {
            Notification::error(format!("{why} No file was saved.")).autohide(false)
        }
    }
}

pub struct DatabaseView {
    pub(super) db: Entity<DbState>,
    /// Keeps actions dispatching through this view when nothing else is focused.
    focus: FocusHandle,
    pub(super) editors: HashMap<TabId, Entity<SqlEditor>>,
    editor_subs: HashMap<TabId, Subscription>,
    results: HashMap<TabId, (EntityId, Entity<ResultsView>, Subscription)>,
    /// The sessions being watched, by tab.
    watched: HashMap<TabId, (EntityId, [Subscription; 2])>,
    /// A login dialog was already opened for this tab's failure.
    asked_login: Option<TabId>,
    pub(super) renaming: Option<Renaming>,
    pub(super) tab_scroll: ScrollHandle,
    /// The active tab the row was last scrolled to.
    pub(super) scrolled_to: Option<TabId>,
    split: Entity<ResizableState>,
    /// The height the split was laid out for.
    split_height: f32,
    pub(super) menu_open: bool,
    ticker: Option<Task<()>>,
    pub(super) chat: ChatUi,
    shown_once: bool,
    _observe: Subscription,
}

impl DatabaseView {
    pub fn new(
        db: Entity<DbState>,
        claude: Rc<dyn ClaudeHost>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let observe = cx.observe_in(&db, window, |this, _, window, cx| {
            this.drain_notices(window, cx);
            cx.notify();
        });
        // Notifications live on the window root, which wraps this view after `new`.
        cx.defer_in(window, |this, window, cx| this.drain_notices(window, cx));
        Self {
            db,
            focus: cx.focus_handle(),
            editors: HashMap::new(),
            editor_subs: HashMap::new(),
            results: HashMap::new(),
            watched: HashMap::new(),
            asked_login: None,
            renaming: None,
            tab_scroll: ScrollHandle::new(),
            scrolled_to: None,
            split: cx.new(|_| ResizableState::default()),
            split_height: 0.0,
            menu_open: false,
            ticker: None,
            chat: ChatUi::new(claude, window, cx),
            shown_once: false,
            _observe: observe,
        }
    }

    pub fn focus_handle(&self, cx: &App) -> FocusHandle {
        let editor = self
            .db
            .read(cx)
            .active_tab()
            .and_then(|tab| self.editors.get(tab));
        editor.map_or_else(
            || self.focus.clone(),
            |e| e.read(cx).state().focus_handle(cx),
        )
    }

    /// The first time the tab is shown, connect the selected connection.
    pub fn shown(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if !std::mem::replace(&mut self.shown_once, true)
            && let Some(session) = self.session(cx)
        {
            session.update(cx, |s, cx| s.connect(cx));
        }
        self.chat.host.load_models(cx);
    }

    /// The session of the active tab.
    pub(super) fn session(&mut self, cx: &mut Context<Self>) -> Option<Entity<DbSession>> {
        let tab = self.active_tab(cx)?;
        self.db.update(cx, |db, cx| db.session(&tab, cx))
    }

    pub(super) fn active_tab(&self, cx: &App) -> Option<TabId> {
        self.db.read(cx).active_tab().cloned()
    }

    pub(super) fn select(
        &mut self,
        id: &ConnectionId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.menu_open = false;
        self.end_rename_tab(cx);
        self.db.update(cx, |db, cx| db.select(id, cx));
        // Focused now, so the closing menu has nothing to give the focus back to.
        self.show_tab(window, cx);
    }

    /// Run the query at the caret.
    pub fn run(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.session(cx) else {
            return;
        };
        let Some(editor) = self.active_tab(cx).and_then(|tab| self.editors.get(&tab)) else {
            return;
        };
        let (text, caret) = {
            let state = editor.read(cx).state().read(cx);
            (state.value(), state.cursor())
        };
        let request = session.update(cx, |s, cx| s.request_run(&text, caret, cx));
        if let RunRequest::Confirm {
            sql,
            source,
            question,
            destructive,
        } = request
        {
            let label = if destructive { "Run anyway" } else { "Run query" };
            open_query_confirm(
                ConfirmSpec {
                    title: "Run this query?".into(),
                    body: question.into(),
                    items: vec![],
                    confirm_label: label.into(),
                    destructive,
                    focus_cancel: true,
                },
                sql.clone().into(),
                move |_, cx| {
                    session.update(cx, |s, cx| s.run_now(sql.clone(), source.clone(), cx));
                },
                window,
                cx,
            );
        }
    }

    pub(super) fn stop(&mut self, cx: &mut Context<Self>) {
        if let Some(session) = self.session(cx) {
            session.update(cx, |s, cx| s.stop(cx));
        }
    }

    pub(super) fn edit(
        &mut self,
        mode: FormMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.menu_open = false;
        connection_form::open(self.db.clone(), mode, window, cx);
        cx.notify();
    }

    /// Whether any tab of the connection has an open transaction.
    fn has_open_transaction(&self, id: &ConnectionId, cx: &App) -> bool {
        let sessions = self.db.read(cx).sessions_of(id);
        sessions.iter().any(|s| s.read(cx).tx() != TxState::None)
    }

    fn has_download(&self, id: &ConnectionId, cx: &App) -> bool {
        let sessions = self.db.read(cx).sessions_of(id);
        sessions.iter().any(|s| s.read(cx).export_in_flight())
    }

    fn has_running_query(&self, id: &ConnectionId, cx: &App) -> bool {
        let sessions = self.db.read(cx).sessions_of(id);
        sessions
            .iter()
            .any(|s| matches!(s.read(cx).activity(), Activity::Running { .. }))
    }

    /// Whether disconnecting would end a download: one that runs its query again.
    fn has_running_download(&self, id: &ConnectionId, cx: &App) -> bool {
        let sessions = self.db.read(cx).sessions_of(id);
        sessions
            .iter()
            .any(|s| matches!(s.read(cx).activity(), Activity::Exporting { .. }))
    }

    pub fn confirm_delete(&mut self, id: ConnectionId, window: &mut Window, cx: &mut Context<Self>) {
        self.menu_open = false;
        let Some(name) = self.db.read(cx).connection(&id).map(|c| c.name.clone()) else {
            return;
        };
        let body = delete_body(
            self.has_running_query(&id, cx),
            self.has_download(&id, cx),
            self.has_open_transaction(&id, cx),
        );
        let db = self.db.clone();
        open_confirm(
            ConfirmSpec {
                title: format!("Delete “{name}”?").into(),
                body: body.into(),
                items: vec![],
                confirm_label: "Delete".into(),
                destructive: true,
                focus_cancel: false,
            },
            move |_, cx| db.update(cx, |db, cx| db.delete_connection(&id, cx)),
            window,
            cx,
        );
    }

    pub(super) fn disconnect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.menu_open = false;
        let Some(id) = self.db.read(cx).selected().cloned() else {
            return;
        };
        let db = self.db.clone();
        let body = disconnect_body(
            self.has_running_query(&id, cx),
            self.has_running_download(&id, cx),
            self.has_open_transaction(&id, cx),
        );
        if body.is_empty() {
            db.update(cx, |db, cx| db.disconnect_all(&id, cx));
            return;
        }
        open_confirm(
            ConfirmSpec {
                title: "Disconnect?".into(),
                body: body.into(),
                items: vec![],
                confirm_label: "Disconnect".into(),
                destructive: true,
                focus_cancel: false,
            },
            move |_, cx| db.update(cx, |db, cx| db.disconnect_all(&id, cx)),
            window,
            cx,
        );
    }

    fn drain_notices(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for notice in self.db.update(cx, |db, _| db.take_notices()) {
            window.push_notification(notice.notification(), cx);
        }
    }

    /// Redraw on changes of the session, and ask for a login it rejected.
    fn watch(
        &mut self,
        tab: &TabId,
        session: &Entity<DbSession>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .watched
            .get(tab)
            .is_none_or(|(entity, _)| *entity != session.entity_id())
        {
            let shown = tab.clone();
            let observe = cx.observe_in(session, window, move |this, session, window, cx| {
                this.check_login(&shown, &session, window, cx);
                cx.notify();
            });
            let saved = cx.subscribe_in(session, window, |_, _, done: &Exported, window, cx| {
                window.push_notification(download_notice(done), cx);
            });
            self.watched
                .insert(tab.clone(), (session.entity_id(), [observe, saved]));
        }
    }

    fn check_login(
        &mut self,
        tab: &TabId,
        session: &Entity<DbSession>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let rejected = matches!(
            session.read(cx).conn(),
            ConnState::Failed(e) if e.kind == ErrorKind::Auth
        );
        if !rejected {
            if self.asked_login.as_ref() == Some(tab) {
                self.asked_login = None;
            }
        } else if self.db.read(cx).active_tab() == Some(tab)
            && self.asked_login.as_ref() != Some(tab)
        {
            self.asked_login = Some(tab.clone());
            login_dialog::open_login(session.clone(), self.db.clone(), window, cx);
        }
    }

    /// The editor of `tab`, created on first use.
    pub(super) fn editor(
        &mut self,
        tab: &TabId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<SqlEditor>> {
        if let Some(editor) = self.editors.get(tab) {
            return Some(editor.clone());
        }
        let dialect = self.db.read(cx).connection_of(tab)?.dialect();
        let (db, key) = (self.db.clone(), tab.clone());
        let editor = cx.new(|cx| SqlEditor::new(db, key, dialect, window, cx));
        let events = cx.subscribe_in(
            &editor,
            window,
            |this, _, _: &SqlEditorEvent, window, cx| this.run(window, cx),
        );
        self.editor_subs.insert(tab.clone(), events);
        self.editors.insert(tab.clone(), editor.clone());
        Some(editor)
    }

    /// The results of the session, created on first use.
    fn results(
        &mut self,
        tab: &TabId,
        session: &Entity<DbSession>,
        editor: &Entity<SqlEditor>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<ResultsView> {
        if let Some((of, results, _)) = self.results.get(tab)
            && *of == session.entity_id()
        {
            return results.clone();
        }
        let state = editor.read(cx).state().clone();
        let watched = session.clone();
        let db = self.db.clone();
        let results = cx.new(|cx| {
            ResultsView::new(watched, window, cx)
                .with_editor(state)
                .with_db(db)
        });
        let (editor, key) = (editor.clone(), session.read(cx).config().id.clone());
        let events = cx.subscribe_in(
            &results,
            window,
            move |this, _, event: &ResultsEvent, window, cx| match event {
                ResultsEvent::GoTo(offset) => {
                    editor.update(cx, |e, cx| e.go_to(*offset, window, cx));
                }
                ResultsEvent::Retry => {
                    if let Some(session) = this.session(cx) {
                        session.update(cx, |s, cx| s.connect(cx));
                    }
                }
                ResultsEvent::EditConnection => {
                    this.edit(FormMode::Edit(key.clone()), window, cx)
                }
            },
        );
        self.results
            .insert(tab.clone(), (session.entity_id(), results.clone(), events));
        results
    }

    /// Drop what belongs to tabs that no longer exist.
    fn prune(&mut self, cx: &App) {
        let db = self.db.read(cx);
        let open = |tab: &TabId| db.connection_of(tab).is_some();
        self.editors.retain(|tab, _| open(tab));
        self.editor_subs.retain(|tab, _| open(tab));
        self.watched.retain(|tab, _| open(tab));
        self.results.retain(|tab, _| open(tab));
        if self.renaming.as_ref().is_some_and(|r| !open(&r.tab)) {
            self.renaming = None;
        }
    }

    /// Redraw the elapsed time, only while something runs.
    fn tick(&mut self, running: bool, cx: &mut Context<Self>) {
        if !running {
            self.ticker = None;
        } else if self.ticker.is_none() {
            self.ticker = Some(cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(TICK).await;
                    if this.update(cx, |_, cx| cx.notify()).is_err() {
                        return;
                    }
                }
            }));
        }
    }

    /// The editor above the results, with the saved share of the height.
    fn body(
        &mut self,
        tab: &TabId,
        session: &Entity<DbSession>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(editor) = self.editor(tab, window, cx) else {
            return div().into_any_element();
        };
        let results = self.results(tab, session, &editor, window, cx);
        let available = (f32::from(window.viewport_size().height)
            - f32::from(TITLE_BAR_HEIGHT)
            - TOP_BAR_HEIGHT
            - QUERY_TAB_BAR_HEIGHT)
            .max(EDITOR_MIN + RESULTS_MIN);
        // A new window height applies the saved share again.
        if self.split_height != available {
            self.split_height = available;
            self.split = cx.new(|_| ResizableState::default());
        }
        let fraction = self.db.read(cx).ui().editor_fraction;
        let height = editor_height(fraction, available);
        let view = cx.entity().downgrade();
        v_resizable("database-split")
            .with_state(&self.split)
            .on_resize(move |state, _, cx| {
                let Some(&editor) = state.read(cx).sizes().first() else {
                    return;
                };
                let fraction = f32::from(editor) / available;
                view.update(cx, |this, cx| {
                    this.db
                        .update(cx, |db, cx| db.set_fractions(Some(fraction), None, cx));
                })
                .ok();
            })
            .child(
                resizable_panel()
                    .size(px(height))
                    .size_range(px(EDITOR_MIN)..px(available - RESULTS_MIN))
                    .child(editor),
            )
            .child(
                resizable_panel()
                    .size_range(px(RESULTS_MIN)..px(available - EDITOR_MIN))
                    .child(results),
            )
            .into_any_element()
    }

    /// Shown while there is nothing to connect to.
    fn empty_state(&self, cx: &mut Context<Self>) -> AnyElement {
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_3()
            .child(
                div()
                    .size(px(56.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(14.0))
                    .bg(color(tokens::SELECTION_BG))
                    .child(icon(IconName::Database, tokens::ACCENT).size(px(28.0))),
            )
            .child(
                div()
                    .text_color(color(tokens::TEXT_MUTED))
                    .child("Connect to a database to run queries"),
            )
            .child(
                Button::new("empty-new-connection")
                    .primary()
                    .label("New connection")
                    .icon(IconName::Plus)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.edit(FormMode::New, window, cx)
                    })),
            )
            .into_any_element()
    }
}

impl Render for DatabaseView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.prune(cx);
        let locked = self.db.read(cx).locked().map(str::to_string);
        let tab = self.active_tab(cx);
        let session = self.session(cx);
        if let (Some(tab), Some(session)) = (&tab, &session) {
            self.watch(tab, session, window, cx);
        }
        let running = session
            .as_ref()
            .is_some_and(|s| matches!(s.read(cx).activity(), Activity::Running { .. }));
        let saving = session
            .as_ref()
            .is_some_and(|s| s.read(cx).export_in_flight());
        self.tick(running || saving, cx);

        let has_tab = locked.is_none() && tab.is_some();
        let content = match (locked, tab) {
            (Some(reason), _) => div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .px(px(24.0))
                .text_color(color(tokens::TEXT_MUTED))
                .child(reason)
                .into_any_element(),
            (None, None) => self.empty_state(cx),
            (None, Some(tab)) => {
                let body = session
                    .as_ref()
                    .map(|session| self.body(&tab, session, window, cx));
                let bar = self.top_bar(session, window, cx);
                let tabs = self.tab_bar(window, cx);
                v_flex()
                    .size_full()
                    .child(bar)
                    .child(tabs)
                    .child(div().flex_1().min_h_0().children(body))
                    .into_any_element()
            }
        };
        let main = v_flex()
            .size_full()
            .key_context("Database")
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &RunQuery, window, cx| this.run(window, cx)))
            // A handler exists only while its action applies.
            .when(running, |root| {
                root.on_action(cx.listener(|this, _: &StopQuery, _, cx| this.stop(cx)))
            })
            // With no tab, these keys keep their app-wide meaning.
            .when(has_tab, |root| {
                root.on_action(cx.listener(|this, _: &NewQueryTab, window, cx| {
                    this.new_tab(window, cx)
                }))
                .on_action(cx.listener(|this, _: &CloseQueryTab, window, cx| {
                    if let Some(tab) = this.active_tab(cx) {
                        this.confirm_close_tab(tab, window, cx);
                    }
                }))
                .on_action(cx.listener(|this, _: &NextQueryTab, window, cx| {
                    this.cycle_tab(1, window, cx)
                }))
                .on_action(cx.listener(|this, _: &PreviousQueryTab, window, cx| {
                    this.cycle_tab(-1, window, cx)
                }))
            })
            .child(content);

        // Beside the screen, outside its keys: `Ctrl+Enter` there runs nothing.
        let db = self.db.read(cx);
        let (open, width) = (db.ui().chat_open, db.ui().chat_width);
        let shown = db.selected().filter(|_| db.locked().is_none() && open).cloned();
        let panel = shown.and_then(|id| self.chat_panel(&id, window, cx));
        let Some(panel) = panel else {
            return main.into_any_element();
        };
        let view = cx.entity().downgrade();
        h_resizable("database-chat-split")
            .with_state(&self.chat.split)
            .on_resize(move |split, _, cx| {
                let Some(&width) = split.read(cx).sizes().first() else {
                    return;
                };
                view.update(cx, |this, cx| {
                    this.db
                        .update(cx, |db, cx| db.set_chat_ui(Some(width.into()), None, cx));
                })
                .ok();
            })
            .child(
                resizable_panel()
                    .size(px(width))
                    .size_range(px(CHAT_MIN)..px(CHAT_MAX))
                    .child(panel),
            )
            .child(resizable_panel().child(main))
            .into_any_element()
    }
}

#[cfg(test)]
pub(super) mod tests {
    use std::time::{Duration, Instant};

    use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext};
    use trlui_core::TrluiPaths;
    use trlui_core::ids::{ConnectionId, TabId};

    use super::*;
    use crate::database::editor;
    use crate::database::session::{Activity, ConnState};
    use crate::database::test_support::{FakeClaude, sqlite, tab};

    #[test]
    fn fraction_is_clamped() {
        assert_eq!(editor_height(0.4, 1000.0), 400.0);
        assert_eq!(editor_height(0.0, 1000.0), 120.0);
        assert_eq!(editor_height(1.0, 1000.0), 840.0);
        assert_eq!(editor_height(0.4, 200.0), 120.0);
    }

    pub struct Fixture<'a> {
        pub db: Entity<DbState>,
        pub view: Entity<DatabaseView>,
        pub id: ConnectionId,
        pub claude: Rc<FakeClaude>,
        pub cx: &'a mut VisualTestContext,
        pub _dir: tempfile::TempDir,
    }

    pub fn open<'a>(cx: &'a mut TestAppContext, text: &str) -> Fixture<'a> {
        cx.executor().allow_parking();
        cx.update(|cx| {
            gpui_component::init(cx);
            editor::bind_keys(cx);
            cx.set_reduce_motion(true);
        });
        let dir = tempfile::tempdir().unwrap();
        let paths = TrluiPaths::from_base(dir.path().join(".trlui"));
        let db = cx.new(|cx| DbState::new(paths, cx));
        let config = sqlite("shop-dev", dir.path().join("shop.db"));
        let (id, tab) = (config.id.clone(), tab(&config));
        db.update(cx, |db, cx| {
            db.save_connection(config, cx);
            db.select(&id, cx);
            db.set_query(&tab, text.into(), 0, 0, cx);
        });
        let claude = FakeClaude::new(dir.path());
        let mut built = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let host = Rc::new(claude.clone());
            let view = cx.new(|cx| DatabaseView::new(db.clone(), host, window, cx));
            built = Some(view.clone());
            gpui_component::Root::new(view, window, cx)
        });
        let mut f = Fixture {
            db,
            view: built.unwrap(),
            id,
            claude,
            cx,
            _dir: dir,
        };
        f.draw();
        f
    }

    impl Fixture<'_> {
        pub fn draw(&mut self) {
            self.cx.run_until_parked();
            self.cx.update(|window, cx| window.draw(cx).clear(cx));
            self.cx.update(|window, cx| window.draw(cx).clear(cx));
        }

        pub fn tab(&mut self) -> TabId {
            let id = self.id.clone();
            self.db
                .read_with(self.cx, |db, _| db.connection(&id).unwrap().tabs.active().clone())
        }

        pub fn session(&mut self) -> Entity<DbSession> {
            let (db, id) = (self.db.clone(), self.id.clone());
            db.update(self.cx, |db, cx| {
                let tab = db.connection(&id).unwrap().tabs.active().clone();
                db.session(&tab, cx).unwrap()
            })
        }

        pub fn shown(&mut self) {
            let view = self.view.clone();
            self.cx
                .update(|window, cx| view.update(cx, |v, cx| v.shown(window, cx)));
            self.draw();
        }

        pub fn wait(&mut self, done: impl Fn(&DbSession) -> bool) {
            let session = self.session();
            let started = Instant::now();
            loop {
                self.draw();
                if session.read_with(self.cx, |s, _| done(s)) {
                    return;
                }
                assert!(started.elapsed() < Duration::from_secs(5), "timed out");
                std::thread::sleep(Duration::from_millis(2));
            }
        }

        pub fn dialog_open(&mut self) -> bool {
            self.cx.update(|window, cx| window.has_active_dialog(cx))
        }

        pub fn click(&mut self, selector: &'static str) {
            let bounds = self.cx.debug_bounds(selector).expect(selector);
            self.cx.simulate_click(bounds.center(), Modifiers::default());
            self.draw();
        }
    }

    pub fn connected(s: &DbSession) -> bool {
        matches!(s.conn(), ConnState::Connected(_)) && matches!(s.activity(), Activity::Idle)
    }

    #[gpui::test]
    fn first_show_connects_once(cx: &mut TestAppContext) {
        let mut f = open(cx, "");
        let session = f.session();
        session.read_with(f.cx, |s, _| assert!(matches!(s.conn(), ConnState::Disconnected)));
        f.shown();
        f.wait(connected);
        session.update(f.cx, |s, cx| s.disconnect(cx));
        f.shown();
        session.read_with(f.cx, |s, _| assert!(matches!(s.conn(), ConnState::Disconnected)));
    }

    #[gpui::test]
    fn an_unreadable_or_cut_schema_is_said(cx: &mut TestAppContext) {
        use trlui_db::model::{DbError, Schema};

        let mut f = open(cx, "");
        f.shown();
        f.wait(connected);
        let session = f.session();
        assert!(f.cx.debug_bounds("schema-error").is_none());
        session.update(f.cx, |s, cx| {
            let error = DbError::new(ErrorKind::Query, "denied");
            s.set_schema(Schema::default(), Some(error), cx);
        });
        f.draw();
        assert!(f.cx.debug_bounds("schema-error").is_some());
        f.click("retry-schema");
        f.wait(|s| s.schema_error().is_none());
        f.draw();
        assert!(f.cx.debug_bounds("schema-error").is_none());

        assert!(f.cx.debug_bounds("schema-cut").is_none());
        session.update(f.cx, |s, cx| {
            let schema = Schema {
                truncated: true,
                ..Schema::default()
            };
            s.set_schema(schema, None, cx);
        });
        f.draw();
        assert!(f.cx.debug_bounds("schema-cut").is_some());
    }

    #[gpui::test]
    fn delete_asks_then_removes(cx: &mut TestAppContext) {
        let mut f = open(cx, "select 1");
        let (view, id) = (f.view.clone(), f.id.clone());
        f.cx.update(|window, cx| view.update(cx, |v, cx| v.confirm_delete(id, window, cx)));
        f.draw();
        assert!(f.dialog_open());
        f.db.read_with(f.cx, |db, _| assert_eq!(db.connections().len(), 1));
        f.click("confirm-ok");
        assert!(!f.dialog_open());
        f.db.read_with(f.cx, |db, _| assert!(db.connections().is_empty()));
    }

    #[gpui::test]
    fn cancel_has_focus_for_destructive_queries(cx: &mut TestAppContext) {
        let mut f = open(cx, "drop table t");
        f.shown();
        f.wait(connected);
        let view = f.view.clone();
        f.cx.update(|window, cx| view.update(cx, |v, cx| v.run(window, cx)));
        f.draw();
        assert!(f.dialog_open());
        // A button acts on the key's release.
        let keystroke = gpui::Keystroke::parse("enter").unwrap();
        f.cx.simulate_event(gpui::KeyDownEvent {
            keystroke: keystroke.clone(),
            is_held: false,
            prefer_character_input: false,
        });
        f.cx.simulate_event(gpui::KeyUpEvent { keystroke });
        f.draw();
        assert!(!f.dialog_open());
        let session = f.session();
        session.read_with(f.cx, |s, _| {
            assert!(matches!(s.activity(), Activity::Idle));
            assert!(s.last().is_none());
        });
    }

    #[gpui::test]
    fn the_confirmation_shows_the_query(cx: &mut TestAppContext) {
        let mut f = open(cx, "insert into t values (1)");
        f.shown();
        f.wait(connected);
        let view = f.view.clone();
        f.cx.update(|window, cx| view.update(cx, |v, cx| v.run(window, cx)));
        f.draw();
        assert!(f.dialog_open());
        assert!(f.cx.debug_bounds("confirm-query").is_some());
    }

    #[gpui::test]
    fn running_shows_stop_and_stop_ends_it(cx: &mut TestAppContext) {
        let mut f = open(
            cx,
            "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c) SELECT count(*) FROM c",
        );
        f.shown();
        f.wait(connected);
        assert!(f.cx.debug_bounds("run-query").is_some());
        let view = f.view.clone();
        f.cx.update(|window, cx| view.update(cx, |v, cx| v.run(window, cx)));
        f.draw();
        assert!(f.cx.debug_bounds("stop-query").is_some());
        std::thread::sleep(Duration::from_millis(100));
        f.click("stop-query");
        f.wait(connected);
        assert!(f.cx.debug_bounds("run-query").is_some());
    }

    #[gpui::test]
    fn tabs_run_independently(cx: &mut TestAppContext) {
        let mut f = open(
            cx,
            "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c) SELECT count(*) FROM c",
        );
        f.shown();
        f.wait(connected);
        let view = f.view.clone();
        let (first, slow) = (f.tab(), f.session());
        f.cx.update(|window, cx| view.update(cx, |v, cx| v.run(window, cx)));
        f.draw();

        let (db, id) = (f.db.clone(), f.id.clone());
        let second = db.update(f.cx, |db, cx| {
            let second = db.add_tab(&id, cx).unwrap();
            db.set_query(&second, "select 2".into(), 0, 0, cx);
            second
        });
        f.draw();
        assert!(f.cx.debug_bounds("run-query").is_some());
        f.cx.update(|window, cx| view.update(cx, |v, cx| v.run(window, cx)));
        let fast = f.session();
        assert_ne!(fast.entity_id(), slow.entity_id());
        f.wait(|s| connected(s) && s.last().is_some());
        slow.read_with(f.cx, |s, _| {
            assert!(matches!(s.activity(), Activity::Running { .. }));
        });

        db.update(f.cx, |db, cx| db.activate_tab(&first, cx));
        f.draw();
        assert!(f.cx.debug_bounds("stop-query").is_some());
        std::thread::sleep(Duration::from_millis(100));
        f.click("stop-query");
        f.wait(connected);
        fast.read_with(f.cx, |s, _| assert_eq!(s.last().unwrap().sql, "select 2"));
        db.read_with(f.cx, |db, _| assert_eq!(db.query_text(&second), "select 2"));
    }

    /// A second tab, not shown, with an open transaction.
    fn hidden_transaction(f: &mut Fixture) -> [Entity<DbSession>; 2] {
        f.shown();
        f.wait(connected);
        let (db, id, first) = (f.db.clone(), f.id.clone(), f.tab());
        let hidden = db.update(f.cx, |db, cx| {
            let tab = db.add_tab(&id, cx).unwrap();
            db.activate_tab(&first, cx);
            db.session(&tab, cx).unwrap()
        });
        hidden.update(f.cx, |s, cx| s.run_now("begin".into(), 0, cx));
        let started = Instant::now();
        while hidden.read_with(f.cx, |s, _| s.tx() == TxState::None) {
            f.draw();
            assert!(started.elapsed() < Duration::from_secs(5), "timed out");
            std::thread::sleep(Duration::from_millis(2));
        }
        [f.session(), hidden]
    }

    #[gpui::test]
    fn disconnect_and_delete_cover_every_tab(cx: &mut TestAppContext) {
        let mut f = open(cx, "");
        let sessions = hidden_transaction(&mut f);
        let (view, id) = (f.view.clone(), f.id.clone());
        let disconnected = |f: &mut Fixture| {
            sessions.iter().all(|s| {
                s.read_with(f.cx, |s, _| matches!(s.conn(), ConnState::Disconnected))
            })
        };

        f.cx.update(|window, cx| view.update(cx, |v, cx| v.disconnect(window, cx)));
        f.draw();
        assert!(f.dialog_open());
        f.click("confirm-ok");
        assert!(disconnected(&mut f));

        sessions[1].update(f.cx, |s, cx| s.run_now("begin".into(), 0, cx));
        let started = Instant::now();
        while sessions[1].read_with(f.cx, |s, _| s.tx() == TxState::None) {
            f.draw();
            assert!(started.elapsed() < Duration::from_secs(5), "timed out");
            std::thread::sleep(Duration::from_millis(2));
        }
        f.cx.update(|window, cx| {
            view.update(cx, |v, cx| {
                assert!(v.has_open_transaction(&id, cx));
                v.confirm_delete(id.clone(), window, cx);
            })
        });
        f.draw();
        f.click("confirm-ok");
        assert!(disconnected(&mut f));
        f.db.read_with(f.cx, |db, _| assert!(db.connections().is_empty()));
    }
}
