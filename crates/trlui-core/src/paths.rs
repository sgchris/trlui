//! Resolution of `~/.trlui/` paths and path-containment helpers.

use std::path::{Path, PathBuf};

use crate::error::CoreError;
use crate::ids::{ConnectionId, SessionId, TabId};

#[derive(Debug, Clone)]
pub struct TrluiPaths {
    base: PathBuf,
    home: Option<PathBuf>,
}

impl TrluiPaths {
    /// `~/.trlui/` under the real home directory.
    pub fn from_home() -> Result<Self, CoreError> {
        let home = dirs::home_dir().ok_or(CoreError::NoHomeDir)?;
        Ok(Self {
            base: home.join(".trlui"),
            home: Some(home),
        })
    }

    /// Injectable base directory (tests). `~` shortening uses the base's parent.
    pub fn from_base(base: PathBuf) -> Self {
        let home = base.parent().map(Path::to_path_buf);
        Self { base, home }
    }

    pub fn base(&self) -> &Path {
        &self.base
    }

    pub fn config_path(&self) -> PathBuf {
        self.base.join("config.json")
    }

    pub fn lock_path(&self) -> PathBuf {
        self.base.join("trlui.lock")
    }

    pub fn default_socket_path(&self) -> PathBuf {
        self.base.join("trlui.sock")
    }

    pub fn socket_pointer_path(&self) -> PathBuf {
        self.base.join("trlui.sockpath")
    }

    pub fn logs_dir(&self) -> PathBuf {
        self.base.join("logs")
    }

    pub fn sessions_dir(&self) -> PathBuf {
        self.base.join("sessions")
    }

    pub fn session_transcript_path(&self, id: &SessionId) -> PathBuf {
        self.sessions_dir().join(format!("{id}.jsonl"))
    }

    pub fn databases_path(&self) -> PathBuf {
        self.base.join("databases.json")
    }

    pub fn queries_dir(&self) -> PathBuf {
        self.base.join("queries")
    }

    pub fn query_path(&self, id: &TabId) -> PathBuf {
        self.queries_dir().join(format!("{id}.sql"))
    }

    /// Where a version 1 `databases.json` kept a connection's text.
    pub fn legacy_query_path(&self, id: &ConnectionId) -> PathBuf {
        self.queries_dir().join(format!("{id}.sql"))
    }

    pub fn db_chats_path(&self) -> PathBuf {
        self.base.join("db_chats.json")
    }

    /// The transcript of one database chat.
    pub fn db_chat_transcript_path(&self, id: &SessionId) -> PathBuf {
        self.base.join("db-chats").join(format!("{id}.jsonl"))
    }

    /// Where the database chats' `claude` runs: no project, so no settings apply.
    pub fn db_ai_dir(&self) -> PathBuf {
        self.base.join("db-ai")
    }

    /// Spool files; never kept across runs.
    pub fn db_tmp_dir(&self) -> PathBuf {
        self.base.join("tmp")
    }

    /// Replace the home prefix with `~` for display.
    pub fn shorten_tilde(&self, path: &Path) -> String {
        shorten_tilde(path, self.home.as_deref())
    }
}

pub fn shorten_tilde(path: &Path, home: Option<&Path>) -> String {
    if let Some(home) = home {
        if path == home {
            return "~".to_string();
        }
        if let Ok(rest) = path.strip_prefix(home) {
            return format!("~/{}", rest.to_string_lossy().replace('\\', "/"));
        }
    }
    path.to_string_lossy().into_owned()
}

/// Resolve `path` against the filesystem: canonicalize the deepest existing
/// ancestor and append the remaining components lexically. Returns `None` if a
/// remaining component is `..` (cannot be resolved safely). A symlink leaf is
/// never followed because only ancestors are canonicalized when the leaf is
/// the final component.
fn resolve_parent_canonical(path: &Path) -> Option<PathBuf> {
    let leaf = path.file_name()?;
    let parent = path.parent()?;
    let parent = if parent.as_os_str().is_empty() {
        Path::new(".")
    } else {
        parent
    };
    let mut existing = parent.to_path_buf();
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    let canon = loop {
        match existing.canonicalize() {
            Ok(c) => break c,
            Err(_) => {
                let name = existing.file_name()?.to_os_string();
                tail.push(name);
                if !existing.pop() {
                    return None;
                }
            }
        }
    };
    let mut out = canon;
    for name in tail.into_iter().rev() {
        if name == ".." {
            return None;
        }
        out.push(name);
    }
    if leaf == ".." {
        return None;
    }
    out.push(leaf);
    Some(out)
}

/// True if `candidate` lies strictly inside `container`. Ancestors of the
/// candidate are canonicalized (so `..` and symlinked directories cannot
/// escape); a symlink at the leaf itself is not followed. Fails closed.
pub fn is_strict_descendant(candidate: &Path, container: &Path) -> bool {
    let Ok(container) = container.canonicalize() else {
        return false;
    };
    let Some(resolved) = resolve_parent_canonical(candidate) else {
        return false;
    };
    resolved != container && resolved.starts_with(&container)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout() {
        let p = TrluiPaths::from_base(PathBuf::from("/h/.trlui"));
        assert!(p.config_path().ends_with("config.json"));
        assert!(p.lock_path().ends_with("trlui.lock"));
        assert!(p.default_socket_path().ends_with("trlui.sock"));
        assert!(p.socket_pointer_path().ends_with("trlui.sockpath"));
        assert!(p.logs_dir().ends_with("logs"));
        let id = SessionId::new();
        assert!(
            p.session_transcript_path(&id)
                .ends_with(format!("{id}.jsonl"))
        );
    }

    #[test]
    fn database_paths() {
        let p = TrluiPaths::from_base("/x/.trlui".into());
        let id = ConnectionId::new();
        assert_eq!(p.databases_path(), Path::new("/x/.trlui/databases.json"));
        assert_eq!(p.queries_dir(), Path::new("/x/.trlui/queries"));
        assert_eq!(
            p.legacy_query_path(&id),
            Path::new("/x/.trlui/queries").join(format!("{id}.sql"))
        );
        let tab = TabId::new();
        assert_eq!(
            p.query_path(&tab),
            Path::new("/x/.trlui/queries").join(format!("{tab}.sql"))
        );
        assert_eq!(p.db_tmp_dir(), Path::new("/x/.trlui/tmp"));
    }

    #[test]
    fn tilde() {
        let home = Path::new("/home/u");
        assert_eq!(shorten_tilde(Path::new("/home/u"), Some(home)), "~");
        assert_eq!(shorten_tilde(Path::new("/home/u/a/b"), Some(home)), "~/a/b");
        assert_eq!(shorten_tilde(Path::new("/home/ux/a"), Some(home)), "/home/ux/a");
        assert_eq!(shorten_tilde(Path::new("/etc"), None), "/etc");
    }

    #[test]
    fn descendant_basic_and_traversal() {
        let t = tempfile::tempdir().unwrap();
        let c = t.path().join("c");
        std::fs::create_dir_all(c.join("sub")).unwrap();
        assert!(is_strict_descendant(&c.join("sub"), &c));
        assert!(is_strict_descendant(&c.join("new/dir"), &c));
        assert!(!is_strict_descendant(&c, &c));
        assert!(!is_strict_descendant(&c.join("sub/../.."), &c));
        assert!(!is_strict_descendant(&c.join("../other"), &c));
        assert!(!is_strict_descendant(&c.join("nope/../../x"), &c));
        assert!(!is_strict_descendant(t.path(), &c));
    }

    #[test]
    fn symlink_escape_rejected() {
        let t = tempfile::tempdir().unwrap();
        let c = t.path().join("c");
        let outside = t.path().join("outside");
        std::fs::create_dir_all(&c).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        #[cfg(unix)]
        let linked = std::os::unix::fs::symlink(&outside, c.join("link")).is_ok();
        #[cfg(windows)]
        let linked = std::os::windows::fs::symlink_dir(&outside, c.join("link")).is_ok();
        if !linked {
            eprintln!("skipping: cannot create symlinks");
            return;
        }
        assert!(!is_strict_descendant(&c.join("link/file"), &c));
        // The leaf symlink itself is not followed.
        assert!(is_strict_descendant(&c.join("link"), &c));
    }
}
