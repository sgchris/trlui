//! The saved connections, query texts and chats, and the only writer of their
//! files.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gpui::{App, AppContext as _, Context, Entity, EntityId, Subscription, Task};
use trlui_core::TrluiPaths;
use trlui_core::claude::StopBudgets;
use trlui_core::ids::{ConnectionId, SessionId, TabId};
use trlui_db::chats::{self, Chat, ChatsFile, ChatsLoad};
use trlui_db::model::{ConnectionConfig, Password, Target, TxState};
use trlui_db::sql::recent;
use trlui_db::store::{self, DatabasesFile, DbLoad, DbUi};

mod chat;
pub use chat::Ask;

use super::session::{Activity, ConnState, DbSession, SchemaChanged};
use crate::agent::SessionEntity;
use crate::shell::save::SaveSequencer;
use crate::shell::toast::{Toast, ToastKind};

/// Between checks whether the connections have stopped, and how many: 2 s.
const SHUTDOWN_CHECK: Duration = Duration::from_millis(10);
const SHUTDOWN_CHECKS: u32 = 200;
const SAVE_DEBOUNCE: Duration = Duration::from_millis(500);

/// One file this writes.
#[derive(Clone, PartialEq, Eq, Hash)]
enum Key {
    Connections,
    Query(TabId),
    Chats,
    Transcript(SessionId),
}

/// Which changes of a file have reached the disk.
#[derive(Default, Clone, Copy)]
struct Revision {
    changed: u64,
    saved: u64,
}

impl Revision {
    fn touch(&mut self) {
        self.changed += 1;
    }

    fn dirty(self) -> bool {
        self.saved < self.changed
    }
}

struct QueryText {
    text: String,
    revision: Revision,
    /// The file exists but couldn't be read, so it must not be overwritten.
    unreadable: bool,
}

enum Write {
    Connections(DatabasesFile),
    Query(TabId, String),
    Delete(TabId),
    Chats(ChatsFile),
    DeleteTranscript(SessionId),
}

impl Write {
    fn run(&self, paths: &TrluiPaths) -> Result<(), String> {
        match self {
            Write::Connections(file) => store::save(paths, file).map_err(|e| e.to_string()),
            Write::Query(id, text) => {
                store::save_query(paths, id, text).map_err(|e| e.to_string())
            }
            Write::Delete(id) => store::delete_query(paths, id).map_err(|e| e.to_string()),
            Write::Chats(file) => chats::save(paths, file).map_err(|e| e.to_string()),
            Write::DeleteTranscript(id) => {
                chats::delete_transcript(paths, id).map_err(|e| e.to_string())
            }
        }
    }
}

/// Orders the writes of each file, so an older one never wins.
type Writers = Arc<Mutex<HashMap<Key, SaveSequencer>>>;

/// One write with its place in the order of its file.
struct Job {
    key: Key,
    generation: u64,
    revision: u64,
    write: Write,
}

impl Job {
    /// `None` when a newer write of the same file has already run.
    fn run(&self, paths: &TrluiPaths, writers: &Writers) -> Option<Result<(), String>> {
        let mut writers = writers.lock().unwrap_or_else(|e| e.into_inner());
        let order = writers.entry(self.key.clone()).or_default();
        order
            .should_write(self.generation)
            .then(|| self.write.run(paths))
    }
}

pub struct DbState {
    paths: TrluiPaths,
    file: DatabasesFile,
    /// Why nothing may be changed.
    locked: Option<String>,
    sessions: HashMap<TabId, Entity<DbSession>>,
    /// Sessions made from now on refuse work too.
    quitting: bool,
    /// Query texts read or typed so far.
    queries: RefCell<HashMap<TabId, QueryText>>,
    file_revision: Revision,
    /// A caret or scroll line moved; written with the next save of the connections.
    moved: bool,
    writers: Writers,
    pending: Option<Task<()>>,
    /// Files whose last save failed; one toast covers them.
    failing: HashSet<Key>,
    notices: RefCell<Vec<Toast>>,
    chats: ChatsFile,
    /// Why no chat may be changed.
    chats_locked: Option<String>,
    chats_revision: Revision,
    /// The chat picked for each connection.
    chosen: HashMap<ConnectionId, SessionId>,
    /// Chats nothing was asked in yet; they are not in the file.
    drafts: HashMap<SessionId, Chat>,
    /// The conversations running or read so far.
    agents: HashMap<SessionId, (Entity<SessionEntity>, Subscription)>,
}

impl DbState {
    pub fn new(paths: TrluiPaths, _cx: &mut Context<Self>) -> Self {
        let mut locked = None;
        let mut notices = Vec::new();
        let mut file = match store::load(&paths) {
            Ok(DbLoad::Loaded(file)) => file,
            Ok(DbLoad::Recovered { file, backup }) => {
                notices.push(Toast {
                    kind: ToastKind::Error,
                    message: format!(
                        "databases.json was corrupt and was moved to {}. The Database tab started with no connections.",
                        backup.display()
                    )
                    .into(),
                });
                file
            }
            Err(e) => {
                tracing::error!(%e, "database connections not loaded");
                locked = Some(e.to_string());
                DatabasesFile::default()
            }
        };
        if locked.is_none() {
            store::clean_tmp(&paths);
        }
        sort(&mut file.connections);
        let mut chats_locked = None;
        let chats = match chats::load(&paths) {
            Ok(ChatsLoad::Loaded(chats)) => chats,
            Ok(ChatsLoad::Recovered { file, backup }) => {
                notices.push(Toast {
                    kind: ToastKind::Error,
                    message: format!(
                        "db_chats.json was corrupt and was moved to {}. The AI chat started empty.",
                        backup.display()
                    )
                    .into(),
                });
                file
            }
            Err(e) => {
                tracing::error!(%e, "database chats not loaded");
                chats_locked = Some(e.to_string());
                ChatsFile::default()
            }
        };
        Self {
            paths,
            file,
            locked,
            sessions: HashMap::new(),
            quitting: false,
            queries: RefCell::default(),
            file_revision: Revision::default(),
            moved: false,
            writers: Writers::default(),
            pending: None,
            failing: HashSet::new(),
            notices: RefCell::new(notices),
            chats,
            chats_locked,
            chats_revision: Revision::default(),
            chosen: HashMap::new(),
            drafts: HashMap::new(),
            agents: HashMap::new(),
        }
    }

    /// Set when the file is newer or unreadable.
    pub fn locked(&self) -> Option<&str> {
        self.locked.as_deref()
    }

    /// Sorted by name, ignoring case.
    pub fn connections(&self) -> &[ConnectionConfig] {
        &self.file.connections
    }

    pub fn connection(&self, id: &ConnectionId) -> Option<&ConnectionConfig> {
        self.file.connections.iter().find(|c| &c.id == id)
    }

    pub fn selected(&self) -> Option<&ConnectionId> {
        self.file.selected.as_ref()
    }

    pub fn select(&mut self, id: &ConnectionId, cx: &mut Context<Self>) {
        if self.locked.is_some()
            || self.file.selected.as_ref() == Some(id)
            || self.connection(id).is_none()
        {
            return;
        }
        // The text being left is saved at once.
        if let Some(left) = self.active_tab().cloned() {
            self.save_text(&left, cx);
        }
        self.file.selected = Some(id.clone());
        self.changed(cx);
    }

    /// Add a connection, or replace the one with the same id.
    pub fn save_connection(&mut self, mut config: ConnectionConfig, cx: &mut Context<Self>) {
        if self.locked.is_some() {
            return;
        }
        // Another target needs another connection.
        if self.connection(&config.id).is_some_and(|c| c.target != config.target) {
            self.end_sessions(&config.id, cx);
        }
        match self.file.connections.iter_mut().find(|c| c.id == config.id) {
            Some(old) => {
                config.tabs = old.tabs.clone();
                *old = config;
            }
            None => self.file.connections.push(config),
        }
        sort(&mut self.file.connections);
        self.changed(cx);
    }

    /// Forget a connection, its saved password, its query texts and its chats.
    pub fn delete_connection(&mut self, id: &ConnectionId, cx: &mut Context<Self>) {
        if self.locked.is_some() {
            return;
        }
        let tabs = self.tab_ids(id);
        if self.connection(id).is_none() {
            return;
        }
        self.file.connections.retain(|c| &c.id != id);
        if self.file.selected.as_ref() == Some(id) {
            self.file.selected = self.file.connections.first().map(|c| c.id.clone());
        }
        for tab in &tabs {
            self.discard(tab, cx);
        }
        self.discard_chats(id, cx);
        self.changed(cx);
    }

    /// The selected connection's active tab.
    pub fn active_tab(&self) -> Option<&TabId> {
        let id = self.selected()?;
        self.connection(id).map(|c| c.tabs.active())
    }

    /// The connection `tab` belongs to.
    pub fn connection_of(&self, tab: &TabId) -> Option<&ConnectionConfig> {
        self.file.connections.iter().find(|c| c.tabs.get(tab).is_some())
    }

    fn connection_of_mut(&mut self, tab: &TabId) -> Option<&mut ConnectionConfig> {
        self.file
            .connections
            .iter_mut()
            .find(|c| c.tabs.get(tab).is_some())
    }

    fn tab_ids(&self, id: &ConnectionId) -> Vec<TabId> {
        self.connection(id).map_or_else(Vec::new, |c| {
            c.tabs.items().iter().map(|t| t.id.clone()).collect()
        })
    }

    /// A new tab at the end of the connection's row, which becomes active.
    pub fn add_tab(&mut self, id: &ConnectionId, cx: &mut Context<Self>) -> Option<TabId> {
        if self.locked.is_some() {
            return None;
        }
        let left = self.connection(id)?.tabs.active().clone();
        self.save_text(&left, cx);
        let connection = self.file.connections.iter_mut().find(|c| &c.id == id)?;
        let tab = connection.tabs.add();
        self.changed(cx);
        Some(tab)
    }

    pub fn activate_tab(&mut self, tab: &TabId, cx: &mut Context<Self>) {
        if self.locked.is_some() {
            return;
        }
        let Some(left) = self.connection_of(tab).map(|c| c.tabs.active().clone()) else {
            return;
        };
        if &left == tab {
            return;
        }
        // The text being left is saved at once.
        self.save_text(&left, cx);
        if self.connection_of_mut(tab).is_some_and(|c| c.tabs.activate(tab)) {
            self.changed(cx);
        }
    }

    pub fn rename_tab(&mut self, tab: &TabId, name: &str, cx: &mut Context<Self>) {
        if self.locked.is_none()
            && self
                .connection_of_mut(tab)
                .is_some_and(|c| c.tabs.rename(tab, name))
        {
            self.changed(cx);
        }
    }

    /// Close a tab, ending its work and deleting its text for good.
    pub fn close_tab(&mut self, tab: &TabId, cx: &mut Context<Self>) {
        if self.locked.is_some()
            || !self
                .connection_of_mut(tab)
                .is_some_and(|c| c.tabs.close(tab))
        {
            return;
        }
        self.discard(tab, cx);
        self.changed(cx);
    }

    /// Drop the session and text of a tab that is gone.
    fn discard(&mut self, tab: &TabId, cx: &mut Context<Self>) {
        self.end_session(tab, cx);
        self.queries.get_mut().remove(tab);
        self.failing.remove(&Key::Query(tab.clone()));
        // Queued like a save, so an older save can't win.
        let delete = self.job(Key::Query(tab.clone()), 0, Write::Delete(tab.clone()));
        self.write(vec![delete], cx);
    }

    /// The session of a tab, created on first use.
    pub fn session(&mut self, tab: &TabId, cx: &mut Context<Self>) -> Option<Entity<DbSession>> {
        if let Some(session) = self.sessions.get(tab) {
            return Some(session.clone());
        }
        let config = self.connection_of(tab)?.clone();
        let tmp = self.paths.db_tmp_dir();
        let session = cx.new(|cx| DbSession::new(config, tmp, cx));
        if self.quitting {
            session.update(cx, |s, cx| s.shutdown(cx));
        }
        // The sender reloads by itself; its siblings are told here.
        cx.subscribe(&session, |db, sender, _: &SchemaChanged, cx| {
            let id = sender.read(cx).config().id.clone();
            db.reload_schemas_but(&id, Some(sender.entity_id()), cx);
        })
        .detach();
        self.sessions.insert(tab.clone(), session.clone());
        Some(session)
    }

    pub fn existing_session(&self, tab: &TabId) -> Option<Entity<DbSession>> {
        self.sessions.get(tab).cloned()
    }

    /// The connection's existing sessions, in the order of its tabs.
    pub fn sessions_of(&self, id: &ConnectionId) -> Vec<Entity<DbSession>> {
        self.tab_ids(id)
            .iter()
            .filter_map(|tab| self.existing_session(tab))
            .collect()
    }

    /// The best state of the connection's tabs: connected, then connecting,
    /// then failed, then disconnected.
    pub fn conn_state(&self, id: &ConnectionId, cx: &App) -> ConnState {
        let rank = |conn: &ConnState| match conn {
            ConnState::Connected(_) => 3,
            ConnState::Connecting => 2,
            ConnState::Failed(_) => 1,
            ConnState::Disconnected => 0,
        };
        self.sessions_of(id)
            .iter()
            .map(|s| s.read(cx).conn().clone())
            .max_by_key(rank)
            .unwrap_or(ConnState::Disconnected)
    }

    /// Reload the suggestions of every connected tab.
    pub fn reload_schemas(&mut self, id: &ConnectionId, cx: &mut Context<Self>) {
        self.reload_schemas_but(id, None, cx);
    }

    fn reload_schemas_but(
        &mut self,
        id: &ConnectionId,
        but: Option<EntityId>,
        cx: &mut Context<Self>,
    ) {
        for session in self.sessions_of(id) {
            if Some(session.entity_id()) != but
                && matches!(session.read(cx).conn(), ConnState::Connected(_))
            {
                session.update(cx, |s, cx| s.reload_schema(cx));
            }
        }
    }

    /// Disconnect every tab of the connection.
    pub fn disconnect_all(&mut self, id: &ConnectionId, cx: &mut Context<Self>) {
        for session in self.sessions_of(id) {
            session.update(cx, |s, cx| s.disconnect(cx));
        }
    }

    /// Close one tab's connection, stopping what it runs.
    fn end_session(&mut self, tab: &TabId, cx: &mut Context<Self>) {
        if let Some(session) = self.sessions.remove(tab) {
            session.update(cx, |s, cx| {
                s.abort_export(cx);
                s.disconnect(cx);
            });
        }
    }

    fn end_sessions(&mut self, id: &ConnectionId, cx: &mut Context<Self>) {
        for tab in self.tab_ids(id) {
            self.end_session(&tab, cx);
        }
    }

    /// Close every connection.
    pub fn drop_sessions(&mut self, cx: &mut Context<Self>) {
        for (_, session) in self.sessions.drain() {
            session.update(cx, |s, cx| s.disconnect(cx));
        }
    }

    /// Running queries, unfinished downloads and open transactions.
    pub fn unfinished_counts(&self, cx: &App) -> (usize, usize, usize) {
        let mut counts = (0, 0, 0);
        for session in self.sessions.values() {
            let session = session.read(cx);
            counts.0 += usize::from(matches!(session.activity(), Activity::Running { .. }));
            counts.1 += usize::from(session.export_in_flight());
            counts.2 += usize::from(session.tx() != TxState::None);
        }
        counts
    }

    /// Cancel queries and downloads, give them a while to end, and close the
    /// connections.
    pub fn shutdown(&mut self, cx: &mut Context<Self>) -> Task<()> {
        self.quitting = true;
        let sessions: Vec<_> = self.sessions.values().cloned().collect();
        for session in &sessions {
            session.update(cx, |s, cx| s.shutdown(cx));
        }
        let answers: Vec<Task<()>> = self
            .agents
            .values()
            .map(|(agent, _)| agent.update(cx, |a, cx| a.shutdown(StopBudgets::quit(), cx)))
            .collect();
        cx.spawn(async move |this, cx| {
            for _ in 0..SHUTDOWN_CHECKS {
                if sessions.iter().all(|s| s.read_with(cx, |s, _| s.is_quiet())) {
                    break;
                }
                cx.background_executor().timer(SHUTDOWN_CHECK).await;
            }
            for answer in answers {
                answer.await;
            }
            this.update(cx, |db, cx| db.drop_sessions(cx)).ok();
        })
    }

    /// Drop everything without waiting.
    pub fn kill_all(&mut self, cx: &mut Context<Self>) {
        self.quitting = true;
        for session in self.sessions.values() {
            session.update(cx, |s, cx| s.kill(cx));
        }
        for (agent, _) in self.agents.values() {
            agent.update(cx, |a, _| a.kill_now());
        }
        self.drop_sessions(cx);
    }

    /// The tab's query text, read from its file once.
    pub fn query_text(&self, tab: &TabId) -> String {
        if let Some(query) = self.queries.borrow().get(tab) {
            return query.text.clone();
        }
        let (text, unreadable) = match store::load_query(&self.paths, tab) {
            Ok(text) => (text, false),
            Err(e) => {
                tracing::error!(%e, "query text not loaded");
                self.notices.borrow_mut().push(Toast {
                    kind: ToastKind::Error,
                    message: format!(
                        "Couldn't read {}. Changes to it won't be saved: {e}",
                        self.text_name(tab)
                    )
                    .into(),
                });
                (String::new(), true)
            }
        };
        self.queries.borrow_mut().insert(
            tab.clone(),
            QueryText {
                text: text.clone(),
                revision: Revision::default(),
                unreadable,
            },
        );
        text
    }

    pub fn set_query(
        &mut self,
        tab: &TabId,
        text: String,
        caret: usize,
        scroll_line: usize,
        cx: &mut Context<Self>,
    ) {
        if self.locked.is_some() {
            return;
        }
        let Some(connection) = self.connection_of_mut(tab) else {
            return;
        };
        if connection.tabs.set_position(tab, caret, scroll_line) {
            self.moved = true;
        }
        if self.query_text(tab) == text {
            return;
        }
        if let Some(query) = self.queries.get_mut().get_mut(tab) {
            query.text = text;
            query.revision.touch();
        }
        self.schedule_save(cx);
    }

    /// Remember a login typed after a rejection. Open sessions are kept; those
    /// not connected use it next.
    pub fn set_login(
        &mut self,
        id: &ConnectionId,
        username: Option<String>,
        password: Option<Password>,
        save_password: bool,
        cx: &mut Context<Self>,
    ) {
        if self.locked.is_some() {
            return;
        }
        let found = self.file.connections.iter_mut().find(|c| &c.id == id);
        if let Some(Target::Postgres(pg)) = found.map(|c| &mut c.target) {
            pg.username = username.clone();
            pg.password = password.clone();
            pg.save_password = save_password;
            self.changed(cx);
            for session in self.sessions_of(id) {
                let conn = session.read(cx).conn();
                if !matches!(conn, ConnState::Connected(_) | ConnState::Connecting) {
                    session.update(cx, |s, _| s.use_login(username.clone(), password.clone()));
                }
            }
        }
    }

    pub fn ui(&self) -> &DbUi {
        &self.file.ui
    }

    pub fn set_fractions(
        &mut self,
        editor: Option<f32>,
        value_panel: Option<f32>,
        cx: &mut Context<Self>,
    ) {
        if self.locked.is_some() {
            return;
        }
        let ui = &mut self.file.ui;
        ui.editor_fraction = editor.unwrap_or(ui.editor_fraction);
        ui.value_panel_fraction = value_panel.unwrap_or(ui.value_panel_fraction);
        self.changed(cx);
    }

    /// The names and keywords used in queries, the latest first.
    pub fn recent(&self) -> &[String] {
        &self.file.recent
    }

    /// Note a word as the last used. Nothing is drawn from it.
    pub fn remember_word(&mut self, word: String, cx: &mut Context<Self>) {
        if self.locked.is_some() || !recent::remember(&mut self.file.recent, word) {
            return;
        }
        self.file_revision.touch();
        self.schedule_save(cx);
    }

    /// Remember the chat panel's width, or whether it is shown.
    pub fn set_chat_ui(&mut self, width: Option<f32>, open: Option<bool>, cx: &mut Context<Self>) {
        if self.locked.is_some() {
            return;
        }
        let ui = &mut self.file.ui;
        ui.chat_width = width.unwrap_or(ui.chat_width);
        ui.chat_open = open.unwrap_or(ui.chat_open);
        self.changed(cx);
    }

    /// Save everything now, on this thread.
    pub fn flush_sync(&mut self) {
        if self.locked.is_some() {
            return;
        }
        self.pending = None;
        if self.moved {
            self.moved = false;
            self.file_revision.touch();
        }
        for job in self.dirty_jobs() {
            match job.run(&self.paths, &self.writers) {
                Some(Err(e)) => tracing::error!(%e, "database save on quit failed"),
                _ => self.saved(&job.key, job.revision),
            }
        }
    }

    /// Delete the spool files, for quit.
    pub fn delete_spools(&mut self) {
        store::clean_tmp(&self.paths);
    }

    pub fn take_notices(&mut self) -> Vec<Toast> {
        std::mem::take(self.notices.get_mut())
    }

    /// What a tab's text is called in messages.
    fn text_name(&self, tab: &TabId) -> String {
        let connection = self.connection_of(tab);
        let tab_name = connection.and_then(|c| c.tabs.get(tab));
        format!(
            "the query text of “{}” in “{}”",
            tab_name.map_or("", |t| &t.name),
            connection.map_or("", |c| &c.name)
        )
    }

    /// The connections file has changed.
    fn changed(&mut self, cx: &mut Context<Self>) {
        self.file_revision.touch();
        self.schedule_save(cx);
        cx.notify();
    }

    /// Save in 500 ms, replacing any pending save.
    fn schedule_save(&mut self, cx: &mut Context<Self>) {
        let pause = cx.background_executor().timer(SAVE_DEBOUNCE);
        self.pending = Some(cx.spawn(async move |this, cx| {
            pause.await;
            this.update(cx, |s, cx| {
                let jobs = s.dirty_jobs();
                s.write(jobs, cx);
            })
            .ok();
        }));
    }

    fn job(&mut self, key: Key, revision: u64, write: Write) -> Job {
        let generation = self
            .writers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(key.clone())
            .or_default()
            .next();
        Job {
            key,
            generation,
            revision,
            write,
        }
    }

    /// Write the tab's text now, if it has changed.
    fn save_text(&mut self, tab: &TabId, cx: &mut Context<Self>) {
        if let Some(job) = self.query_job(tab) {
            self.write(vec![job], cx);
        }
    }

    fn query_job(&mut self, id: &TabId) -> Option<Job> {
        let (text, revision) = {
            let queries = self.queries.get_mut();
            let query = queries.get(id)?;
            if query.unreadable || !query.revision.dirty() {
                return None;
            }
            (query.text.clone(), query.revision.changed)
        };
        Some(self.job(Key::Query(id.clone()), revision, Write::Query(id.clone(), text)))
    }

    fn dirty_jobs(&mut self) -> Vec<Job> {
        let ids: Vec<TabId> = self.queries.get_mut().keys().cloned().collect();
        let mut jobs: Vec<Job> = ids.iter().filter_map(|id| self.query_job(id)).collect();
        if self.file_revision.dirty() {
            self.moved = false;
            let revision = self.file_revision.changed;
            let write = Write::Connections(self.file.clone());
            jobs.push(self.job(Key::Connections, revision, write));
        }
        if self.chats_revision.dirty() {
            let revision = self.chats_revision.changed;
            let write = Write::Chats(self.chats.clone());
            jobs.push(self.job(Key::Chats, revision, write));
        }
        jobs
    }

    /// Run the writes on the background executor.
    fn write(&mut self, jobs: Vec<Job>, cx: &mut Context<Self>) {
        for job in jobs {
            let (paths, writers) = (self.paths.clone(), self.writers.clone());
            let run = cx.background_spawn(async move {
                let result = job.run(&paths, &writers);
                (job, result)
            });
            cx.spawn(async move |this, cx| {
                let (job, result) = run.await;
                this.update(cx, |s, cx| s.on_written(job, result, cx)).ok();
            })
            .detach();
        }
    }

    fn saved(&mut self, key: &Key, revision: u64) {
        let saved = match key {
            Key::Connections => &mut self.file_revision,
            Key::Query(id) => match self.queries.get_mut().get_mut(id) {
                Some(query) => &mut query.revision,
                None => return,
            },
            Key::Chats => &mut self.chats_revision,
            Key::Transcript(_) => return,
        };
        saved.saved = saved.saved.max(revision);
    }

    fn on_written(&mut self, job: Job, result: Option<Result<(), String>>, cx: &mut Context<Self>) {
        match result {
            None => {}
            Some(Ok(())) => {
                self.failing.remove(&job.key);
                self.saved(&job.key, job.revision);
            }
            Some(Err(e)) => {
                tracing::error!(%e, "database save failed");
                let deleted = match job.write {
                    Write::Delete(_) => Some("a query text"),
                    Write::DeleteTranscript(_) => Some("a chat"),
                    _ => None,
                };
                if let Some(deleted) = deleted {
                    self.notices.get_mut().push(Toast {
                        kind: ToastKind::Error,
                        message: format!("Couldn't delete {deleted}: {e}").into(),
                    });
                    cx.notify();
                    return;
                }
                // Nothing is owed to a tab closed meanwhile.
                if matches!(&job.key, Key::Query(tab) if self.connection_of(tab).is_none()) {
                    return;
                }
                let first = self.failing.is_empty();
                self.failing.insert(job.key.clone());
                if first {
                    let what = match &job.key {
                        Key::Connections => "the database connections".to_string(),
                        Key::Query(tab) => self.text_name(tab),
                        Key::Chats | Key::Transcript(_) => "the AI chats".to_string(),
                    };
                    self.notices.get_mut().push(Toast {
                        kind: ToastKind::Error,
                        message: format!("Couldn't save {what}: {e}").into(),
                    });
                    cx.notify();
                }
            }
        }
    }
}

fn sort(connections: &mut [ConnectionConfig]) {
    connections.sort_by_cached_key(|c| c.name.to_lowercase());
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use gpui::{Entity, TestAppContext};
    use trlui_core::TrluiPaths;
    use trlui_db::model::{DbError, ErrorKind, ServerInfo};
    use trlui_db::store;

    use super::*;
    use crate::database::session::ConnState;
    use crate::database::test_support::{postgres, sqlite, tab};

    fn paths(dir: &tempfile::TempDir) -> TrluiPaths {
        TrluiPaths::from_base(dir.path().join(".trlui"))
    }

    fn open(cx: &mut TestAppContext, paths: &TrluiPaths) -> Entity<DbState> {
        let paths = paths.clone();
        cx.new(|cx| DbState::new(paths, cx))
    }

    #[gpui::test]
    fn each_connection_keeps_its_text(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths(&dir);
        let db = open(cx, &paths);
        let configs = [
            postgres("b"),
            sqlite("C", "c.db"),
            postgres("d"),
            sqlite("a", "a.db"),
        ];
        db.update(cx, |db, cx| {
            for (i, c) in configs.iter().enumerate() {
                db.save_connection(c.clone(), cx);
                db.select(&c.id, cx);
                db.set_query(&tab(c), format!("select {i}"), i + 1, i, cx);
            }
            let names: Vec<_> = db.connections().iter().map(|c| c.name.as_str()).collect();
            assert_eq!(names, ["a", "b", "C", "d"]);
            for (i, c) in configs.iter().enumerate() {
                db.select(&c.id, cx);
                assert_eq!(db.selected(), Some(&c.id));
                assert_eq!(db.query_text(&tab(c)), format!("select {i}"));
            }
            db.flush_sync();
        });
        let again = open(cx, &paths);
        again.update(cx, |db, _| {
            assert_eq!(db.selected(), Some(&configs[3].id));
            for (i, c) in configs.iter().enumerate() {
                assert_eq!(db.query_text(&tab(c)), format!("select {i}"));
                let saved = db.connections().iter().find(|s| s.id == c.id).unwrap();
                assert_eq!((saved.tabs.items()[0].caret, saved.tabs.items()[0].scroll_line), (i + 1, i));
            }
        });
    }

    #[gpui::test]
    fn typing_saves_after_a_pause_without_rewriting_the_connections(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths(&dir);
        let db = open(cx, &paths);
        let c = sqlite("a", "a.db");
        db.update(cx, |db, cx| db.save_connection(c.clone(), cx));
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        let connections = std::fs::read(paths.databases_path()).unwrap();

        db.update(cx, |db, cx| db.set_query(&tab(&c), "select 1".into(), 8, 0, cx));
        cx.run_until_parked();
        assert_eq!(store::load_query(&paths, &tab(&c)).unwrap(), "");
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        assert_eq!(store::load_query(&paths, &tab(&c)).unwrap(), "select 1");
        assert_eq!(std::fs::read(paths.databases_path()).unwrap(), connections);
    }

    #[gpui::test]
    fn quit_flushes_unsaved_text(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths(&dir);
        let db = open(cx, &paths);
        let c = sqlite("a", "a.db");
        db.update(cx, |db, cx| {
            db.save_connection(c.clone(), cx);
            db.set_query(&tab(&c), "select 'last words'".into(), 0, 0, cx);
            db.flush_sync();
        });
        assert_eq!(
            store::load_query(&paths, &tab(&c)).unwrap(),
            "select 'last words'"
        );
        assert!(paths.databases_path().exists());
    }

    #[gpui::test]
    fn delete_removes_config_and_text(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths(&dir);
        let db = open(cx, &paths);
        let (gone, kept) = (sqlite("a", "a.db"), sqlite("b", "b.db"));
        db.update(cx, |db, cx| {
            db.save_connection(kept.clone(), cx);
            db.save_connection(gone.clone(), cx);
            db.select(&gone.id, cx);
            db.set_query(&tab(&gone), "select 1".into(), 0, 0, cx);
            db.flush_sync();
            db.set_query(&tab(&gone), "select 2".into(), 0, 0, cx);
            db.delete_connection(&gone.id, cx);
            assert_eq!(db.selected(), Some(&kept.id));
            assert!(db.session(&tab(&gone), cx).is_none());
        });
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        db.update(cx, |db, _| db.flush_sync());
        assert!(!paths.query_path(&tab(&gone)).exists());
        open(cx, &paths).update(cx, |db, _| assert_eq!(db.connections().len(), 1));
    }

    /// Add `more` tabs and return all of the connection's.
    fn add_tabs(
        db: &mut DbState,
        id: &ConnectionId,
        more: usize,
        cx: &mut Context<DbState>,
    ) -> Vec<TabId> {
        for _ in 0..more {
            db.add_tab(id, cx).unwrap();
        }
        let tabs = &db.connection(id).unwrap().tabs;
        tabs.items().iter().map(|t| t.id.clone()).collect()
    }

    #[gpui::test]
    fn each_tab_keeps_its_text(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths(&dir);
        let db = open(cx, &paths);
        let (a, b) = (sqlite("a", "a.db"), sqlite("b", "b.db"));
        let (tabs, saved) = db.update(cx, |db, cx| {
            db.save_connection(a.clone(), cx);
            db.save_connection(b.clone(), cx);
            db.select(&a.id, cx);
            let mut tabs = add_tabs(db, &a.id, 3, cx);
            tabs.push(tab(&b));
            for (i, t) in tabs.iter().enumerate() {
                db.set_query(t, format!("select {i}"), i + 1, i, cx);
            }
            db.rename_tab(&tabs[1], " orders ", cx);
            db.activate_tab(&tabs[2], cx);
            assert_eq!(db.active_tab(), Some(&tabs[2]));
            db.flush_sync();
            (tabs, db.connections().to_vec())
        });
        let again = open(cx, &paths);
        again.update(cx, |db, _| {
            assert_eq!(db.connections(), saved);
            assert_eq!(db.active_tab(), Some(&tabs[2]));
            let names: Vec<_> = saved[0].tabs.items().iter().map(|t| t.name.as_str()).collect();
            assert_eq!(names, ["Tab 1", "orders", "Tab 3", "Tab 4"]);
            for (i, t) in tabs.iter().enumerate() {
                assert_eq!(db.query_text(t), format!("select {i}"));
                let kept = db.connection_of(t).unwrap().tabs.get(t).unwrap();
                assert_eq!((kept.caret, kept.scroll_line), (i + 1, i));
            }
        });
    }

    #[gpui::test]
    fn closing_a_tab_deletes_only_its_text(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths(&dir);
        let db = open(cx, &paths);
        let c = sqlite("a", "a.db");
        let tabs = db.update(cx, |db, cx| {
            db.save_connection(c.clone(), cx);
            let tabs = add_tabs(db, &c.id, 1, cx);
            db.set_query(&tabs[0], "one".into(), 0, 0, cx);
            db.set_query(&tabs[1], "two".into(), 0, 0, cx);
            db.flush_sync();
            assert!(db.session(&tabs[1], cx).is_some());
            db.close_tab(&tabs[1], cx);
            assert!(db.existing_session(&tabs[1]).is_none());
            assert!(db.session(&tabs[1], cx).is_none());
            tabs
        });
        cx.run_until_parked();
        assert!(!paths.query_path(&tabs[1]).exists());
        assert_eq!(store::load_query(&paths, &tabs[0]).unwrap(), "one");
    }

    #[gpui::test]
    fn a_pending_save_does_not_bring_a_closed_tab_back(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths(&dir);
        let db = open(cx, &paths);
        let c = sqlite("a", "a.db");
        let closed = tab(&c);
        db.update(cx, |db, cx| {
            db.save_connection(c.clone(), cx);
            db.set_query(&closed, "select 1".into(), 0, 0, cx);
            db.close_tab(&closed, cx);
        });
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        db.update(cx, |db, cx| {
            db.flush_sync();
            db.set_query(&closed, "select 2".into(), 0, 0, cx);
        });
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        db.update(cx, |db, _| db.flush_sync());
        assert!(!paths.query_path(&closed).exists());
    }

    #[gpui::test]
    fn deleting_a_connection_deletes_all_its_texts(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths(&dir);
        let c = sqlite("a", "a.db");
        let tabs = open(cx, &paths).update(cx, |db, cx| {
            db.save_connection(c.clone(), cx);
            let tabs = add_tabs(db, &c.id, 2, cx);
            for t in &tabs {
                db.set_query(t, "select 1".into(), 0, 0, cx);
            }
            db.flush_sync();
            tabs
        });
        // The last tab's text is never read by this one.
        open(cx, &paths).update(cx, |db, cx| {
            db.query_text(&tabs[0]);
            db.query_text(&tabs[1]);
            db.delete_connection(&c.id, cx);
        });
        cx.run_until_parked();
        for t in &tabs {
            assert!(!paths.query_path(t).exists());
        }
    }

    #[gpui::test]
    fn editing_a_connection_keeps_its_tabs(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let db = open(cx, &paths(&dir));
        let c = sqlite("a", "a.db");
        db.update(cx, |db, cx| {
            db.save_connection(c.clone(), cx);
            add_tabs(db, &c.id, 2, cx);
            let before = db.connection(&c.id).unwrap().tabs.clone();
            let mut edited = c.clone();
            edited.name = "b".into();
            edited.tabs = Default::default();
            db.save_connection(edited, cx);
            assert_eq!(db.connection(&c.id).unwrap().tabs, before);
        });
    }

    #[gpui::test]
    fn newer_file_locks_the_tab(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths(&dir);
        std::fs::create_dir_all(paths.base()).unwrap();
        let newer = br#"{"version":3,"connections":[]}"#;
        std::fs::write(paths.databases_path(), newer).unwrap();
        let db = open(cx, &paths);
        let c = sqlite("a", "a.db");
        db.update(cx, |db, cx| {
            assert!(db.locked().unwrap().contains("update Trlui"));
            db.save_connection(c.clone(), cx);
            db.select(&c.id, cx);
            db.set_query(&tab(&c), "select 1".into(), 0, 0, cx);
            db.set_fractions(Some(0.5), None, cx);
            db.delete_connection(&c.id, cx);
            db.flush_sync();
            assert!(db.connections().is_empty() && db.selected().is_none());
        });
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        assert_eq!(std::fs::read(paths.databases_path()).unwrap(), newer);
        assert!(!paths.queries_dir().exists());
    }

    #[gpui::test]
    fn corrupt_file_gives_a_notice_and_keeps_queries(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths(&dir);
        let c = sqlite("a", "a.db");
        std::fs::create_dir_all(paths.queries_dir()).unwrap();
        std::fs::write(paths.query_path(&tab(&c)), "select 1").unwrap();
        std::fs::write(paths.databases_path(), "{ not json").unwrap();
        let db = open(cx, &paths);
        db.update(cx, |db, _| {
            assert!(db.locked().is_none() && db.connections().is_empty());
            let notices = db.take_notices();
            assert_eq!(notices.len(), 1);
            assert!(notices[0].message.contains("corrupt"));
            assert!(db.take_notices().is_empty());
        });
        assert!(paths.query_path(&tab(&c)).exists());
    }

    #[gpui::test]
    fn a_failed_query_save_tells_once_and_is_retried(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths(&dir);
        let db = open(cx, &paths);
        let c = sqlite("a", "a.db");
        db.update(cx, |db, cx| db.save_connection(c.clone(), cx));
        // A file where the folder should be.
        std::fs::create_dir_all(paths.base()).unwrap();
        std::fs::write(paths.queries_dir(), "").unwrap();
        for text in ["one", "two"] {
            db.update(cx, |db, cx| db.set_query(&tab(&c), text.into(), 0, 0, cx));
            cx.executor().advance_clock(Duration::from_secs(1));
            cx.run_until_parked();
        }
        assert_eq!(db.update(cx, |db, _| db.take_notices()).len(), 1);
        std::fs::remove_file(paths.queries_dir()).unwrap();
        db.update(cx, |db, cx| db.set_fractions(Some(0.5), None, cx));
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        assert_eq!(store::load_query(&paths, &tab(&c)).unwrap(), "two");
    }

    /// A connection with two tabs, each with its session.
    fn two_sessions(
        cx: &mut TestAppContext,
        dir: &tempfile::TempDir,
        busy_timeout_secs: u16,
    ) -> (Entity<DbState>, ConnectionId, [Entity<DbSession>; 2]) {
        // SQLite works on its own thread.
        cx.executor().allow_parking();
        let db = open(cx, &paths(dir));
        let mut c = sqlite("a", dir.path().join("a.db"));
        if let Target::Sqlite(lite) = &mut c.target {
            lite.busy_timeout_secs = busy_timeout_secs;
        }
        let sessions = db.update(cx, |db, cx| {
            db.save_connection(c.clone(), cx);
            let tabs = add_tabs(db, &c.id, 1, cx);
            [0, 1].map(|i| db.session(&tabs[i], cx).unwrap())
        });
        (db, c.id, sessions)
    }

    fn wait(cx: &mut TestAppContext, s: &Entity<DbSession>, done: impl Fn(&DbSession) -> bool) {
        let started = Instant::now();
        loop {
            cx.run_until_parked();
            if s.read_with(cx, |s, _| done(s)) {
                return;
            }
            assert!(started.elapsed() < Duration::from_secs(5), "timed out");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn run(cx: &mut TestAppContext, s: &Entity<DbSession>, sql: &str) {
        s.update(cx, |s, cx| s.run_now(sql.into(), 0, cx));
        wait(cx, s, |s| {
            matches!(s.activity(), Activity::Idle) && s.last().is_some_and(|r| r.sql == sql)
        });
    }

    #[gpui::test]
    fn a_schema_change_reaches_the_other_tabs(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (_db, _, [one, two]) = two_sessions(cx, &dir, 5);
        run(cx, &one, "select 1");
        run(cx, &two, "select 1");
        two.read_with(cx, |s, _| assert!(s.schema().tables.is_empty()));
        run(cx, &one, "create table t (x)");
        wait(cx, &two, |s| s.schema().tables.iter().any(|t| t.name == "t"));
    }

    #[gpui::test]
    fn a_lock_in_one_tab_is_an_error_in_the_other(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (_db, _, [one, two]) = two_sessions(cx, &dir, 1);
        run(cx, &one, "create table t (x)");
        run(cx, &two, "select 1");
        run(cx, &one, "begin immediate");
        run(cx, &two, "insert into t values (1)");
        two.read_with(cx, |s, _| {
            let error = s.last().unwrap().result.as_ref().unwrap_err();
            assert!(error.message.contains("locked"), "{error}");
        });
        run(cx, &two, "select 2");
        two.read_with(cx, |s, _| assert!(s.last().unwrap().result.is_ok()));
    }

    #[gpui::test]
    fn the_list_shows_the_best_state(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (db, id, [one, two]) = two_sessions(cx, &dir, 5);
        let failed = || ConnState::Failed(DbError::new(ErrorKind::Connect, "no"));
        let connected = || {
            ConnState::Connected(ServerInfo {
                version: "3".into(),
                elapsed: Duration::ZERO,
            })
        };
        let state = |cx: &mut TestAppContext| db.read_with(cx, |db, cx| db.conn_state(&id, cx));
        one.update(cx, |s, _| s.conn = failed());
        assert_eq!(state(cx), failed());
        two.update(cx, |s, _| s.conn = connected());
        assert_eq!(state(cx), connected());
        two.update(cx, |s, _| s.conn = ConnState::Connecting);
        assert_eq!(state(cx), ConnState::Connecting);
        two.update(cx, |s, _| s.conn = ConnState::Disconnected);
        assert_eq!(state(cx), failed());
        one.update(cx, |s, _| s.conn = ConnState::Disconnected);
        assert_eq!(state(cx), ConnState::Disconnected);
    }
}
