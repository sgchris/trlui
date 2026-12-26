//! The saved connections and query texts, and the only writer of their files.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gpui::{App, AppContext as _, Context, Entity, Task};
use trlui_core::TrluiPaths;
use trlui_core::ids::ConnectionId;
use trlui_db::model::{ConnectionConfig, Password, Target, TxState};
use trlui_db::store::{self, DatabasesFile, DbLoad, DbUi};

use super::session::{Activity, DbSession};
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
    Query(ConnectionId),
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
    Query(ConnectionId, String),
    Delete(ConnectionId),
}

impl Write {
    fn run(&self, paths: &TrluiPaths) -> Result<(), String> {
        match self {
            Write::Connections(file) => store::save(paths, file).map_err(|e| e.to_string()),
            Write::Query(id, text) => {
                store::save_query(paths, id, text).map_err(|e| e.to_string())
            }
            Write::Delete(id) => store::delete_query(paths, id).map_err(|e| e.to_string()),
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
    sessions: HashMap<ConnectionId, Entity<DbSession>>,
    /// Sessions made from now on refuse work too.
    quitting: bool,
    /// Query texts read or typed so far.
    queries: RefCell<HashMap<ConnectionId, QueryText>>,
    file_revision: Revision,
    /// A caret or scroll line moved; written with the next save of the connections.
    moved: bool,
    writers: Writers,
    pending: Option<Task<()>>,
    /// Files whose last save failed; one toast covers them.
    failing: HashSet<Key>,
    notices: RefCell<Vec<Toast>>,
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
        if let Some(left) = self.file.selected.clone()
            && let Some(job) = self.query_job(&left)
        {
            self.write(vec![job], cx);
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
            self.close(&config.id, cx);
        }
        match self.file.connections.iter_mut().find(|c| c.id == config.id) {
            Some(old) => {
                config.caret = old.caret;
                config.scroll_line = old.scroll_line;
                *old = config;
            }
            None => self.file.connections.push(config),
        }
        sort(&mut self.file.connections);
        self.changed(cx);
    }

    /// Forget a connection, its saved password and its query text.
    pub fn delete_connection(&mut self, id: &ConnectionId, cx: &mut Context<Self>) {
        if self.locked.is_some() || self.connection(id).is_none() {
            return;
        }
        self.close(id, cx);
        self.queries.get_mut().remove(id);
        self.failing.remove(&Key::Query(id.clone()));
        self.file.connections.retain(|c| &c.id != id);
        if self.file.selected.as_ref() == Some(id) {
            self.file.selected = self.file.connections.first().map(|c| c.id.clone());
        }
        let delete = self.job(Key::Query(id.clone()), 0, Write::Delete(id.clone()));
        self.write(vec![delete], cx);
        self.changed(cx);
    }

    /// The session of a saved connection, created on first use.
    pub fn session(
        &mut self,
        id: &ConnectionId,
        cx: &mut Context<Self>,
    ) -> Option<Entity<DbSession>> {
        if let Some(session) = self.sessions.get(id) {
            return Some(session.clone());
        }
        let config = self.connection(id)?.clone();
        let tmp = self.paths.db_tmp_dir();
        let session = cx.new(|cx| DbSession::new(config, tmp, cx));
        if self.quitting {
            session.update(cx, |s, cx| s.shutdown(cx));
        }
        self.sessions.insert(id.clone(), session.clone());
        Some(session)
    }

    pub fn existing_session(&self, id: &ConnectionId) -> Option<Entity<DbSession>> {
        self.sessions.get(id).cloned()
    }

    /// Close one connection, stopping what it runs.
    fn close(&mut self, id: &ConnectionId, cx: &mut Context<Self>) {
        if let Some(session) = self.sessions.remove(id) {
            session.update(cx, |s, cx| {
                s.abort_export(cx);
                s.disconnect(cx);
            });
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
        cx.spawn(async move |this, cx| {
            for _ in 0..SHUTDOWN_CHECKS {
                if sessions.iter().all(|s| s.read_with(cx, |s, _| s.is_quiet())) {
                    break;
                }
                cx.background_executor().timer(SHUTDOWN_CHECK).await;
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
        self.drop_sessions(cx);
    }

    /// The connection's query text, read from its file once.
    pub fn query_text(&self, id: &ConnectionId) -> String {
        if let Some(query) = self.queries.borrow().get(id) {
            return query.text.clone();
        }
        let (text, unreadable) = match store::load_query(&self.paths, id) {
            Ok(text) => (text, false),
            Err(e) => {
                tracing::error!(%e, "query text not loaded");
                self.notices.borrow_mut().push(Toast {
                    kind: ToastKind::Error,
                    message: format!(
                        "Couldn't read the query text of “{}”. Changes to it won't be saved: {e}",
                        self.name_of(id)
                    )
                    .into(),
                });
                (String::new(), true)
            }
        };
        self.queries.borrow_mut().insert(
            id.clone(),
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
        id: &ConnectionId,
        text: String,
        caret: usize,
        scroll_line: usize,
        cx: &mut Context<Self>,
    ) {
        if self.locked.is_some() || self.connection(id).is_none() {
            return;
        }
        if let Some(c) = self.file.connections.iter_mut().find(|c| &c.id == id)
            && (c.caret, c.scroll_line) != (caret, scroll_line)
        {
            (c.caret, c.scroll_line) = (caret, scroll_line);
            self.moved = true;
        }
        if self.query_text(id) == text {
            return;
        }
        if let Some(query) = self.queries.get_mut().get_mut(id) {
            query.text = text;
            query.revision.touch();
        }
        self.schedule_save(cx);
    }

    /// Remember a login typed after a rejection. The open session is kept.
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
            pg.username = username;
            pg.password = password;
            pg.save_password = save_password;
            self.changed(cx);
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

    fn name_of(&self, id: &ConnectionId) -> String {
        self.connection(id).map(|c| c.name.clone()).unwrap_or_default()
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

    fn query_job(&mut self, id: &ConnectionId) -> Option<Job> {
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
        let ids: Vec<ConnectionId> = self.queries.get_mut().keys().cloned().collect();
        let mut jobs: Vec<Job> = ids.iter().filter_map(|id| self.query_job(id)).collect();
        if self.file_revision.dirty() {
            self.moved = false;
            let revision = self.file_revision.changed;
            let write = Write::Connections(self.file.clone());
            jobs.push(self.job(Key::Connections, revision, write));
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
                let first = self.failing.is_empty();
                self.failing.insert(job.key.clone());
                if first {
                    let what = match &job.key {
                        Key::Connections => "the database connections".to_string(),
                        Key::Query(id) => format!("the query text of “{}”", self.name_of(id)),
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
    use std::time::Duration;

    use gpui::{Entity, TestAppContext};
    use trlui_core::TrluiPaths;
    use trlui_db::store;

    use super::*;
    use crate::database::test_support::{postgres, sqlite};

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
                db.set_query(&c.id, format!("select {i}"), i + 1, i, cx);
            }
            let names: Vec<_> = db.connections().iter().map(|c| c.name.as_str()).collect();
            assert_eq!(names, ["a", "b", "C", "d"]);
            for (i, c) in configs.iter().enumerate() {
                db.select(&c.id, cx);
                assert_eq!(db.selected(), Some(&c.id));
                assert_eq!(db.query_text(&c.id), format!("select {i}"));
            }
            db.flush_sync();
        });
        let again = open(cx, &paths);
        again.update(cx, |db, _| {
            assert_eq!(db.selected(), Some(&configs[3].id));
            for (i, c) in configs.iter().enumerate() {
                assert_eq!(db.query_text(&c.id), format!("select {i}"));
                let saved = db.connections().iter().find(|s| s.id == c.id).unwrap();
                assert_eq!((saved.caret, saved.scroll_line), (i + 1, i));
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

        db.update(cx, |db, cx| db.set_query(&c.id, "select 1".into(), 8, 0, cx));
        cx.run_until_parked();
        assert_eq!(store::load_query(&paths, &c.id).unwrap(), "");
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        assert_eq!(store::load_query(&paths, &c.id).unwrap(), "select 1");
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
            db.set_query(&c.id, "select 'last words'".into(), 0, 0, cx);
            db.flush_sync();
        });
        assert_eq!(
            store::load_query(&paths, &c.id).unwrap(),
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
            db.set_query(&gone.id, "select 1".into(), 0, 0, cx);
            db.flush_sync();
            db.set_query(&gone.id, "select 2".into(), 0, 0, cx);
            db.delete_connection(&gone.id, cx);
            assert_eq!(db.selected(), Some(&kept.id));
            assert!(db.session(&gone.id, cx).is_none());
        });
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        db.update(cx, |db, _| db.flush_sync());
        assert!(!paths.query_path(&gone.id).exists());
        open(cx, &paths).update(cx, |db, _| assert_eq!(db.connections().len(), 1));
    }

    #[gpui::test]
    fn newer_file_locks_the_tab(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths(&dir);
        std::fs::create_dir_all(paths.base()).unwrap();
        let newer = br#"{"version":2,"connections":[]}"#;
        std::fs::write(paths.databases_path(), newer).unwrap();
        let db = open(cx, &paths);
        let c = sqlite("a", "a.db");
        db.update(cx, |db, cx| {
            assert!(db.locked().unwrap().contains("update Trlui"));
            db.save_connection(c.clone(), cx);
            db.select(&c.id, cx);
            db.set_query(&c.id, "select 1".into(), 0, 0, cx);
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
        std::fs::write(paths.query_path(&c.id), "select 1").unwrap();
        std::fs::write(paths.databases_path(), "{ not json").unwrap();
        let db = open(cx, &paths);
        db.update(cx, |db, _| {
            assert!(db.locked().is_none() && db.connections().is_empty());
            let notices = db.take_notices();
            assert_eq!(notices.len(), 1);
            assert!(notices[0].message.contains("corrupt"));
            assert!(db.take_notices().is_empty());
        });
        assert!(paths.query_path(&c.id).exists());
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
            db.update(cx, |db, cx| db.set_query(&c.id, text.into(), 0, 0, cx));
            cx.executor().advance_clock(Duration::from_secs(1));
            cx.run_until_parked();
        }
        assert_eq!(db.update(cx, |db, _| db.take_notices()).len(), 1);
        std::fs::remove_file(paths.queries_dir()).unwrap();
        db.update(cx, |db, cx| db.set_fractions(Some(0.5), None, cx));
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        assert_eq!(store::load_query(&paths, &c.id).unwrap(), "two");
    }
}
