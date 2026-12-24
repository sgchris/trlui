//! `smol::process` Git runner: login env, `GIT_TERMINAL_PROMPT=0`, timeouts, cancellation.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

use smol::channel::{Receiver, Sender};
use smol::process::{Command, Stdio};

use super::GitError;
use crate::env::EnvMap;

pub const LOCAL_TIMEOUT: Duration = Duration::from_secs(15);
pub const NETWORK_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CmdKind {
    /// 15 s timeout.
    Local,
    /// 60 s timeout (`fetch`, `ls-remote`).
    Network,
}

/// Held by the UI; `cancel()` aborts every in-flight command using the paired token.
#[derive(Debug, Clone)]
pub struct CancelHandle {
    tx: Sender<()>,
}

#[derive(Debug, Clone)]
pub struct CancelToken {
    rx: Receiver<()>,
    // Keeps the channel open so only `cancel()` (not dropping the handle) cancels.
    _keepalive: Sender<()>,
}

pub fn cancel_pair() -> (CancelHandle, CancelToken) {
    let (tx, rx) = smol::channel::unbounded();
    (
        CancelHandle { tx: tx.clone() },
        CancelToken {
            rx,
            _keepalive: tx,
        },
    )
}

impl CancelHandle {
    pub fn cancel(&self) {
        self.tx.close();
    }
}

impl CancelToken {
    pub fn is_cancelled(&self) -> bool {
        self.rx.is_closed()
    }

    async fn cancelled(&self) {
        let _ = self.rx.recv().await;
    }
}

#[derive(Debug, Clone)]
pub struct RawOutput {
    pub success: bool,
    pub code: Option<i32>,
    pub stdout: Vec<u8>,
    /// Verbatim stderr.
    pub stderr: String,
}

impl RawOutput {
    /// Stdout as text with trailing line breaks removed.
    pub fn stdout_line(&self) -> String {
        String::from_utf8_lossy(&self.stdout)
            .trim_end_matches(['\r', '\n'])
            .to_string()
    }

    pub fn stdout_text(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }
}

#[derive(Debug, Clone)]
pub struct GitRunner {
    git_path: PathBuf,
    env: EnvMap,
    local_timeout: Duration,
    network_timeout: Duration,
}

enum Ev {
    Done(std::io::Result<std::process::Output>),
    Timeout,
    Cancelled,
}

impl GitRunner {
    pub fn new(git_path: PathBuf, env: EnvMap) -> Self {
        Self {
            git_path,
            env,
            local_timeout: LOCAL_TIMEOUT,
            network_timeout: NETWORK_TIMEOUT,
        }
    }

    /// Override the timeouts (tests).
    pub fn with_timeouts(mut self, local: Duration, network: Duration) -> Self {
        self.local_timeout = local;
        self.network_timeout = network;
        self
    }

    pub fn git_path(&self) -> &Path {
        &self.git_path
    }

    pub fn env(&self) -> &EnvMap {
        &self.env
    }

    /// Run git; non-zero exit is returned as data, not an error.
    pub async fn probe(
        &self,
        args: Vec<OsString>,
        kind: CmdKind,
        cancel: Option<&CancelToken>,
    ) -> Result<RawOutput, GitError> {
        if cancel.is_some_and(CancelToken::is_cancelled) {
            return Err(GitError::Cancelled);
        }
        let timeout = match kind {
            CmdKind::Local => self.local_timeout,
            CmdKind::Network => self.network_timeout,
        };
        let label = describe(&args);

        let mut cmd = Command::new(&self.git_path);
        cmd.args(&args)
            .env_clear()
            .envs(&self.env)
            .env("GIT_TERMINAL_PROMPT", "0")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let child = cmd.spawn().map_err(GitError::Spawn)?;

        // Dropping the losing `child.output()` future kills the process.
        let ev = smol::future::or(
            async { Ev::Done(child.output().await) },
            smol::future::or(
                async {
                    smol::Timer::after(timeout).await;
                    Ev::Timeout
                },
                async {
                    match cancel {
                        Some(c) => {
                            c.cancelled().await;
                            Ev::Cancelled
                        }
                        None => std::future::pending().await,
                    }
                },
            ),
        )
        .await;

        match ev {
            Ev::Done(Ok(out)) => Ok(RawOutput {
                success: out.status.success(),
                code: out.status.code(),
                stdout: out.stdout,
                stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
            }),
            Ev::Done(Err(e)) => Err(GitError::Spawn(e)),
            Ev::Timeout => Err(GitError::Timeout {
                cmd: label,
                secs: timeout.as_secs(),
            }),
            Ev::Cancelled => Err(GitError::Cancelled),
        }
    }

    /// Run git; non-zero exit becomes `GitError::Failed` with stderr verbatim.
    pub async fn exec(
        &self,
        args: Vec<OsString>,
        kind: CmdKind,
        cancel: Option<&CancelToken>,
    ) -> Result<RawOutput, GitError> {
        let label = describe(&args);
        let out = self.probe(args, kind, cancel).await?;
        if out.success {
            Ok(out)
        } else {
            Err(GitError::Failed {
                cmd: label,
                code: out.code,
                stderr: out.stderr,
            })
        }
    }
}

fn describe(args: &[OsString]) -> String {
    args.iter()
        .map(|a| a.to_string_lossy())
        .collect::<Vec<_>>()
        .join(" ")
}
