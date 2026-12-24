//! Headless async Git engine (Spec §4.1, §5). Uses `smol` only.

use std::path::{Path, PathBuf};

use crate::env::EnvMap;

/// Build a `Vec<OsString>` of git arguments from mixed `&str` / `&Path` values.
macro_rules! args {
    ($($a:expr),* $(,)?) => {{
        let v: Vec<std::ffi::OsString> = vec![
            $(std::ffi::OsString::from(AsRef::<std::ffi::OsStr>::as_ref(&$a))),*
        ];
        v
    }};
}

pub mod branch;
pub mod open_path;
pub mod porcelain;
pub mod runner;
pub mod worktree_create;
pub mod worktree_delete;

pub use branch::{LiveBranch, sanitize_user_prefix};
pub use open_path::{OpenPathError, OpenPathResolution};
pub use porcelain::{WorktreeRecord, parse_worktree_porcelain_z};
pub use runner::{CancelHandle, CancelToken, CmdKind, GitRunner, RawOutput, cancel_pair};
pub use worktree_create::{
    CreateWorktreeError, CreateWorktreePrecheck, CreateWorktreeRequest, CreatedWorktree,
    FeatureNameError, PrecheckError, WorktreePlan, normalize_feature_name, validate_feature_name,
};
pub use worktree_delete::{
    BranchDeleteState, DeleteError, DeleteInspection, DeleteOutcome, DeleteRequest, LockInfo,
    remove_residual_dir,
};

#[derive(Debug, thiserror::Error)]
pub enum GitError {
    #[error("failed to run git: {0}")]
    Spawn(#[source] std::io::Error),
    #[error("git {cmd} timed out after {secs}s")]
    Timeout { cmd: String, secs: u64 },
    #[error("git command cancelled")]
    Cancelled,
    /// Non-zero exit; `stderr` is verbatim.
    #[error("git {cmd} failed: {stderr}")]
    Failed {
        cmd: String,
        code: Option<i32>,
        stderr: String,
    },
    #[error("unexpected git output: {0}")]
    Parse(String),
    #[error("Couldn't determine the default branch. Set default_branch for this project in config.json.")]
    DefaultBranchUndetermined,
    #[error("io error at {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
}

/// High-level Git operations for projects and worktrees.
#[derive(Debug, Clone)]
pub struct GitEngine {
    runner: GitRunner,
}

impl GitEngine {
    pub fn new(git_path: PathBuf, env: EnvMap) -> Self {
        Self {
            runner: GitRunner::new(git_path, env),
        }
    }

    pub fn from_runner(runner: GitRunner) -> Self {
        Self { runner }
    }

    pub fn runner(&self) -> &GitRunner {
        &self.runner
    }

    /// `git -C <repo> worktree list --porcelain -z`, parsed.
    pub async fn list_worktrees(&self, repo: &Path) -> Result<Vec<WorktreeRecord>, GitError> {
        let out = self
            .runner
            .exec(
                args!["-C", repo, "worktree", "list", "--porcelain", "-z"],
                CmdKind::Local,
                None,
            )
            .await?;
        parse_worktree_porcelain_z(&out.stdout)
    }

    /// Whether `full_ref` exists (`show-ref --verify --quiet`).
    pub(crate) async fn ref_exists(&self, repo: &Path, full_ref: &str) -> Result<bool, GitError> {
        let out = self
            .runner
            .probe(
                args!["-C", repo, "show-ref", "--verify", "--quiet", full_ref],
                CmdKind::Local,
                None,
            )
            .await?;
        Ok(out.success)
    }
}

pub(crate) fn same_dir(a: &Path, b: &Path) -> bool {
    same_file::is_same_file(a, b).unwrap_or(false) || a == b
}
