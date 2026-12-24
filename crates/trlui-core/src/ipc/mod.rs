//! Single-instance lock and local-socket IPC (NDJSON v1).

pub mod client;
pub mod lock;
pub mod protocol;
pub mod server;

use std::path::{Path, PathBuf};

pub use client::{IpcClient, IpcClientError};
pub use lock::{InstanceLock, LockOutcome};
pub use protocol::{IpcRequest, IpcResponse};
pub use server::{IpcServer, RequestEnvelope};

use interprocess::local_socket::{
    GenericFilePath, GenericNamespaced, Name, ToFsName, ToNsName,
};

/// Unix domain socket paths must be shorter than this many bytes (macOS: 104).
pub const UNIX_SOCKET_PATH_LIMIT: usize = 104;

/// Where the IPC listener lives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IpcEndpoint {
    /// Unix domain socket file.
    Path(PathBuf),
    /// Windows named pipe.
    Pipe(String),
}

impl IpcEndpoint {
    pub fn name(&self) -> std::io::Result<Name<'static>> {
        match self {
            IpcEndpoint::Path(p) => p.clone().to_fs_name::<GenericFilePath>(),
            IpcEndpoint::Pipe(n) => n.clone().to_ns_name::<GenericNamespaced>(),
        }
    }
}

/// Outcome of the socket-path length rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SocketChoice {
    pub path: PathBuf,
    /// True when the fallback path is used and `trlui.sockpath` must point to it.
    pub needs_pointer: bool,
}

/// Prefer `~/.trlui/trlui.sock`; if it is too long use `$TMPDIR/trlui-<uid>.sock`.
pub fn select_socket_path(default: &Path, tmpdir: &Path, uid: u32) -> SocketChoice {
    if default.as_os_str().as_encoded_bytes().len() < UNIX_SOCKET_PATH_LIMIT {
        SocketChoice {
            path: default.to_path_buf(),
            needs_pointer: false,
        }
    } else {
        SocketChoice {
            path: tmpdir.join(format!("trlui-{uid}.sock")),
            needs_pointer: true,
        }
    }
}

#[cfg(windows)]
pub fn default_pipe_name() -> String {
    let user = std::env::var("USERNAME").unwrap_or_default();
    let clean: String = user
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .collect();
    if clean.is_empty() {
        "trlui".to_string()
    } else {
        format!("trlui-{clean}")
    }
}

#[cfg(unix)]
fn current_uid() -> u32 {
    nix::unistd::Uid::current().as_raw()
}

/// Endpoint a server should bind (Unix: also maintains `trlui.sockpath`).
pub fn server_endpoint(paths: &crate::paths::TrluiPaths) -> std::io::Result<IpcEndpoint> {
    #[cfg(unix)]
    {
        let choice = select_socket_path(
            &paths.default_socket_path(),
            &std::env::temp_dir(),
            current_uid(),
        );
        std::fs::create_dir_all(paths.base())?;
        let pointer = paths.socket_pointer_path();
        if choice.needs_pointer {
            std::fs::write(&pointer, choice.path.as_os_str().as_encoded_bytes())?;
        } else {
            let _ = std::fs::remove_file(&pointer);
        }
        Ok(IpcEndpoint::Path(choice.path))
    }
    #[cfg(windows)]
    {
        let _ = paths;
        Ok(IpcEndpoint::Pipe(default_pipe_name()))
    }
}

/// Endpoint a client should connect to.
pub fn client_endpoint(paths: &crate::paths::TrluiPaths) -> IpcEndpoint {
    #[cfg(unix)]
    {
        if let Ok(s) = std::fs::read_to_string(paths.socket_pointer_path()) {
            let s = s.trim();
            if !s.is_empty() {
                return IpcEndpoint::Path(PathBuf::from(s));
            }
        }
        IpcEndpoint::Path(paths.default_socket_path())
    }
    #[cfg(windows)]
    {
        let _ = paths;
        IpcEndpoint::Pipe(default_pipe_name())
    }
}
