//! `db_chats.json`: the chats of each connection (database spec §17). Their
//! transcripts are files of their own.

use std::{fs, io};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use trlui_core::TrluiPaths;
use trlui_core::ids::{ClaudeSessionId, ConnectionId, SessionId};

use crate::store::{DbStoreError, backup_path, store_io, write_private};

#[cfg(test)]
mod tests;

pub const CHATS_VERSION: u32 = 1;
/// How many chats of a connection are offered.
pub const RECENT_CHATS: usize = 5;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Chat {
    pub id: SessionId,
    pub connection: ConnectionId,
    pub claude_session_id: ClaudeSessionId,
    /// Claude has the session, so it is resumed.
    #[serde(default)]
    pub started: bool,
    pub title: String,
    pub updated_at: DateTime<Utc>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
    /// Hash of the schema text Claude was last sent.
    #[serde(default)]
    pub schema_sent: Option<u64>,
}

impl Chat {
    pub fn new(connection: ConnectionId) -> Self {
        Self {
            id: SessionId::new(),
            connection,
            claude_session_id: ClaudeSessionId::new(),
            started: false,
            title: String::new(),
            updated_at: Utc::now(),
            model: None,
            effort: None,
            schema_sent: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatsFile {
    pub version: u32,
    #[serde(default)]
    pub chats: Vec<Chat>,
}

impl Default for ChatsFile {
    fn default() -> Self {
        Self {
            version: CHATS_VERSION,
            chats: Vec::new(),
        }
    }
}

impl ChatsFile {
    /// The connection's latest chats, newest first.
    pub fn recent(&self, connection: &ConnectionId) -> Vec<&Chat> {
        let mut chats: Vec<&Chat> = self
            .chats
            .iter()
            .filter(|c| &c.connection == connection)
            .collect();
        chats.sort_by_key(|c| std::cmp::Reverse(c.updated_at));
        chats.truncate(RECENT_CHATS);
        chats
    }

    pub fn get(&self, id: &SessionId) -> Option<&Chat> {
        self.chats.iter().find(|c| &c.id == id)
    }

    pub fn get_mut(&mut self, id: &SessionId) -> Option<&mut Chat> {
        self.chats.iter_mut().find(|c| &c.id == id)
    }

    /// Forget the connection's chats, returning their ids.
    pub fn remove_connection(&mut self, connection: &ConnectionId) -> Vec<SessionId> {
        let (gone, kept) = std::mem::take(&mut self.chats)
            .into_iter()
            .partition(|c| &c.connection == connection);
        self.chats = kept;
        let gone: Vec<Chat> = gone;
        gone.into_iter().map(|c| c.id).collect()
    }
}

#[derive(Debug)]
pub enum ChatsLoad {
    Loaded(ChatsFile),
    Recovered {
        file: ChatsFile,
        backup: std::path::PathBuf,
    },
}

/// A missing file has no chats.
pub fn load(paths: &TrluiPaths) -> Result<ChatsLoad, DbStoreError> {
    let path = paths.db_chats_path();
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return Ok(ChatsLoad::Loaded(ChatsFile::default()));
        }
        Err(e) => return Err(store_io(&path)(e)),
    };
    // A newer file is never parsed or touched.
    #[derive(Deserialize)]
    struct Peek {
        version: u32,
    }
    if let Ok(peek) = serde_json::from_slice::<Peek>(&bytes)
        && peek.version > CHATS_VERSION
    {
        return Err(DbStoreError::UnsupportedChats {
            found: peek.version,
        });
    }
    match serde_json::from_slice(&bytes) {
        Ok(file) => Ok(ChatsLoad::Loaded(file)),
        Err(e) => {
            // Only the position: serde's message can quote a title.
            tracing::warn!(
                "db_chats.json is corrupt at line {}, column {}",
                e.line(),
                e.column()
            );
            let backup = backup_path(&path);
            fs::rename(&path, &backup).map_err(store_io(&path))?;
            Ok(ChatsLoad::Recovered {
                file: ChatsFile::default(),
                backup,
            })
        }
    }
}

pub fn save(paths: &TrluiPaths, file: &ChatsFile) -> Result<(), DbStoreError> {
    let json = serde_json::to_vec_pretty(file)?;
    let path = paths.db_chats_path();
    // Titles are made of the questions asked.
    write_private(&path, &json).map_err(store_io(&path))
}

/// Make the transcripts' folder, on Unix closed to other users: they hold marked
/// query text.
pub fn create_transcript_dir(paths: &TrluiPaths) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    let any = paths.db_chat_transcript_path(&SessionId::new());
    builder.create(any.parent().unwrap_or(paths.base()))
}

pub fn delete_transcript(paths: &TrluiPaths, id: &SessionId) -> io::Result<()> {
    match fs::remove_file(paths.db_chat_transcript_path(id)) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}
