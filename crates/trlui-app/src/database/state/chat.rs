//! The chats of each connection and their running conversations (database
//! spec §17). Part of [`DbState`], which writes their file.

use std::hash::{DefaultHasher, Hash as _, Hasher as _};

use chrono::Utc;
use gpui::{App, AppContext as _, Context, Entity};
use trlui_core::claude::{ModelInfo, extract_auto_title};
use trlui_core::config::PermissionMode;
use trlui_core::ids::{ConnectionId, SessionId};
use trlui_db::assist::{self, Asked, Failed, SchemaPart};
use trlui_db::chats::{self, Chat};

use super::{DbState, Key, Write};
use crate::agent::{self, SessionEntity, SessionEvent, SpawnContext};
use crate::database::claude::ClaudeAccess;
use crate::shell::toast::{Toast, ToastKind};
use crate::theme::Status;

/// A question and what it is about.
#[derive(Debug, Clone, Default)]
pub struct Ask {
    pub question: String,
    /// The text selected in the editor.
    pub marked: Option<String>,
    /// The query the caret is in.
    pub statement: Option<String>,
    /// The tab's whole text.
    pub query: String,
    /// The last failed run: what was run, the message, and where in it.
    pub failed: Option<(String, String, Option<usize>)>,
    /// The connection's schema; `None` when it isn't known.
    pub schema: Option<String>,
}

impl DbState {
    /// Why no chat may be changed.
    pub fn chats_locked(&self) -> Option<&str> {
        self.chats_locked.as_deref()
    }

    /// The connection's latest chats, newest first.
    pub fn recent_chats(&self, connection: &ConnectionId) -> Vec<Chat> {
        self.chats.recent(connection).into_iter().cloned().collect()
    }

    /// A chat, saved or not yet used.
    pub fn chat(&self, id: &SessionId) -> Option<&Chat> {
        self.chats.get(id).or_else(|| self.drafts.get(id))
    }

    /// The chat shown for the connection: the one chosen, else its latest, else
    /// a new one that is saved once something is asked.
    pub fn current_chat(&mut self, connection: &ConnectionId) -> Option<Chat> {
        self.connection(connection)?;
        if let Some(chat) = self.chosen.get(connection).and_then(|id| self.chat(id)) {
            return Some(chat.clone());
        }
        let latest = self.chats.recent(connection).first().map(|c| (*c).clone());
        let chat = latest.unwrap_or_else(|| self.draft(connection));
        self.chosen.insert(connection.clone(), chat.id.clone());
        Some(chat)
    }

    /// The connection's unused chat, made if there is none.
    fn draft(&mut self, connection: &ConnectionId) -> Chat {
        let unused = self.drafts.values().find(|c| &c.connection == connection);
        if let Some(chat) = unused {
            return chat.clone();
        }
        let chat = Chat::new(connection.clone());
        self.drafts.insert(chat.id.clone(), chat.clone());
        chat
    }

    pub fn new_chat(&mut self, connection: &ConnectionId, cx: &mut Context<Self>) {
        if self.connection(connection).is_none() {
            return;
        }
        let chat = self.draft(connection);
        self.chosen.insert(connection.clone(), chat.id);
        cx.notify();
    }

    pub fn choose_chat(&mut self, connection: &ConnectionId, id: &SessionId, cx: &mut Context<Self>) {
        if self.chat(id).is_some_and(|c| &c.connection == connection) {
            self.chosen.insert(connection.clone(), id.clone());
            cx.notify();
        }
    }

    /// The conversation of a chat, made on first use.
    pub fn agent(&mut self, id: &SessionId, cx: &mut Context<Self>) -> Option<Entity<SessionEntity>> {
        if let Some((agent, _)) = self.agents.get(id) {
            return Some(agent.clone());
        }
        self.chat(id)?;
        let path = self.paths.db_chat_transcript_path(id);
        let key = id.clone();
        let agent = if self.drafts.contains_key(id) {
            cx.new(|_| SessionEntity::empty(key, path))
        } else {
            cx.new(|cx| SessionEntity::new(key, path, cx))
        };
        let of = id.clone();
        let events = cx.subscribe(&agent, move |db, _, event: &SessionEvent, cx| {
            db.on_answer(&of, event, cx)
        });
        self.agents.insert(id.clone(), (agent.clone(), events));
        Some(agent)
    }

    fn on_answer(&mut self, id: &SessionId, event: &SessionEvent, cx: &mut Context<Self>) {
        match event {
            SessionEvent::Started => self.edit_chat(id, |c| c.started = true, cx),
            SessionEvent::ClaudeIdChanged(new) => {
                let new = *new;
                self.edit_chat(id, |c| c.claude_session_id = new, cx);
            }
            SessionEvent::StatusChanged(_) => cx.notify(),
            SessionEvent::Toast(text) => {
                self.notices.get_mut().push(Toast {
                    kind: ToastKind::Info,
                    message: text.clone().into(),
                });
                cx.notify();
            }
            _ => {}
        }
    }

    /// Change a chat, saving the file when the chat is in it.
    fn edit_chat(&mut self, id: &SessionId, edit: impl FnOnce(&mut Chat), cx: &mut Context<Self>) {
        if let Some(chat) = self.chats.get_mut(id) {
            edit(chat);
            self.chats_changed(cx);
        } else if let Some(chat) = self.drafts.get_mut(id) {
            edit(chat);
            cx.notify();
        }
    }

    fn chats_changed(&mut self, cx: &mut Context<Self>) {
        if self.chats_locked.is_some() {
            return;
        }
        self.chats_revision.touch();
        self.schedule_save(cx);
        cx.notify();
    }

    pub fn set_chat_picks(
        &mut self,
        id: &SessionId,
        model: Option<String>,
        effort: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.edit_chat(
            id,
            |chat| {
                chat.model = model;
                chat.effort = effort;
            },
            cx,
        );
    }

    /// Send a question in the chat. False when it can't be asked now.
    pub fn ask(
        &mut self,
        id: &SessionId,
        ask: Ask,
        access: ClaudeAccess,
        models: &[ModelInfo],
        cx: &mut Context<Self>,
    ) -> bool {
        if self.quitting || self.chats_locked.is_some() {
            return false;
        }
        let Some(mut chat) = self.chat(id).cloned() else {
            return false;
        };
        let Some(dialect) = self.connection(&chat.connection).map(|c| c.dialect()) else {
            return false;
        };
        let Some(agent) = self.agent(id, cx) else {
            return false;
        };
        let ready = agent.read(cx);
        if !ready.is_loaded() || !matches!(ready.status(), Status::Idle | Status::Error) {
            return false;
        }
        let folder = self.paths.db_ai_dir();
        let made = std::fs::create_dir_all(&folder)
            .and_then(|()| chats::create_transcript_dir(&self.paths));
        if let Err(e) = made {
            self.notices.get_mut().push(Toast {
                kind: ToastKind::Error,
                message: format!("Couldn't create the chat's folders: {e}").into(),
            });
            cx.notify();
            return false;
        }

        let hash = ask.schema.as_deref().map(hash);
        // Claude has what it was sent only once its session exists.
        let schema = match &ask.schema {
            Some(text) if !chat.started || chat.schema_sent != hash => SchemaPart::Send(text),
            Some(_) => SchemaPart::Known,
            None if chat.started && chat.schema_sent.is_some() => SchemaPart::Known,
            None => SchemaPart::Unknown,
        };
        let text = assist::message(&Asked {
            question: &ask.question,
            marked: ask.marked.as_deref(),
            statement: ask.statement.as_deref(),
            query: &ask.query,
            failed: ask.failed.as_ref().map(|(sql, message, position)| Failed {
                sql,
                message,
                position: *position,
            }),
            schema,
        });
        let shown = assist::shown(&ask.question, ask.marked.as_deref());
        if matches!(schema, SchemaPart::Send(_)) {
            chat.schema_sent = hash;
        }
        if chat.title.is_empty() {
            chat.title = extract_auto_title(&ask.question);
        }
        chat.updated_at = Utc::now();

        let launch = agent::launch_settings(
            chat.model.as_deref(),
            chat.effort.as_deref(),
            models,
            PermissionMode::DontAsk,
        );
        // A chat can only talk: no tools, no hooks, no MCP servers, no memory.
        let extra_args = [
            "--tools",
            "",
            "--safe-mode",
            "--strict-mcp-config",
            "--system-prompt",
            &assist::system_prompt(dialect),
        ]
        .map(String::from)
        .into();
        let context = SpawnContext {
            claude_path: access.claude_path,
            env: access.env,
            launch,
            auto_mode: PermissionMode::DontAsk,
            idle_minutes: access.idle_minutes,
            worktree: folder,
            claude_session_id: chat.claude_session_id,
            started: chat.started,
            title_is_custom: true,
            claude_check: access.check,
            extra_args,
        };

        self.drafts.remove(id);
        match self.chats.get_mut(id) {
            Some(saved) => *saved = chat,
            None => self.chats.chats.push(chat),
        }
        self.chats_changed(cx);
        agent.update(cx, |a, cx| a.send_with(shown, text, context, cx));
        true
    }

    /// Chats whose answer is still being written.
    pub fn answering(&self, cx: &App) -> usize {
        self.agents
            .values()
            .filter(|(agent, _)| {
                matches!(agent.read(cx).status(), Status::Running | Status::Waiting)
            })
            .count()
    }

    /// Delete the chats of a connection that is gone, with their transcripts.
    pub(super) fn discard_chats(&mut self, connection: &ConnectionId, cx: &mut Context<Self>) {
        let mut gone: Vec<SessionId> = self
            .drafts
            .values()
            .filter(|c| &c.connection == connection)
            .map(|c| c.id.clone())
            .collect();
        for id in &gone {
            self.drafts.remove(id);
        }
        // A file from a newer version keeps its chats and their transcripts.
        if self.chats_locked.is_none() {
            gone.extend(self.chats.remove_connection(connection));
        }
        self.chosen.remove(connection);
        for id in gone {
            if let Some((agent, _)) = self.agents.remove(&id) {
                agent.update(cx, |a, _| a.kill_now());
            }
            let write = Write::DeleteTranscript(id.clone());
            let delete = self.job(Key::Transcript(id), 0, write);
            self.write(vec![delete], cx);
        }
        self.chats_changed(cx);
    }
}

/// To tell whether the schema changed since it was last sent.
fn hash(schema: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    schema.hash(&mut hasher);
    hasher.finish()
}

#[cfg(test)]
mod tests;
