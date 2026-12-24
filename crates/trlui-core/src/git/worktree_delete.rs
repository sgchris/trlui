//! Worktree inspection and deletion (Spec §5.5 steps 2–5). The caller stops
//! processes first and removes transcripts/config afterwards.

use std::path::{Path, PathBuf};

use super::{CmdKind, GitEngine, GitError, LiveBranch, same_dir};
use crate::config::Worktree;
use crate::paths::is_strict_descendant;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LockInfo {
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BranchDeleteState {
    /// The "Also delete branch" checkbox is available.
    Enabled { default_checked: bool },
    DisabledDetached,
    DisabledDefaultBranch,
    DisabledCheckedOutElsewhere,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeleteInspection {
    pub path: PathBuf,
    pub branch: LiveBranch,
    pub uncommitted_changes: usize,
    pub unpushed_commits: usize,
    pub locked: Option<LockInfo>,
    pub branch_delete: BranchDeleteState,
}

#[derive(Debug, thiserror::Error)]
pub enum DeleteError {
    #[error("The main worktree can't be deleted")]
    MainWorktree,
    #[error(transparent)]
    Git(#[from] GitError),
}

#[derive(Debug, Clone)]
pub struct DeleteRequest<'a> {
    pub main_path: &'a Path,
    pub worktree_path: &'a Path,
    pub created_by_trlui: bool,
    /// Delete this branch after removal (`None` skips it).
    pub delete_branch: Option<&'a str>,
    pub default_branch: Option<&'a str>,
    /// Second confirmation for a locked worktree: `--force --force`.
    pub force_unlock: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeleteOutcome {
    pub branch_deleted: bool,
    /// Non-fatal problems for a warning toast.
    pub warnings: Vec<String>,
}

impl GitEngine {
    pub async fn inspect_worktree_for_delete(
        &self,
        main_path: &Path,
        wt: &Worktree,
        default_branch: Option<&str>,
    ) -> Result<DeleteInspection, DeleteError> {
        if wt.is_main || same_dir(main_path, &wt.path) {
            return Err(DeleteError::MainWorktree);
        }
        let path = &wt.path;

        let status = self
            .runner
            .exec(
                args!["-C", path, "status", "--porcelain"],
                CmdKind::Local,
                None,
            )
            .await?;
        let uncommitted_changes = status
            .stdout_text()
            .lines()
            .filter(|l| !l.trim().is_empty())
            .count();

        let unpushed_commits = self.count_unpushed(path).await?;
        let branch = self.read_live_branch(path).await?;
        let records = self.list_worktrees(main_path).await?;
        let own = records.iter().find(|r| same_dir(&r.path, path));
        let locked = own.filter(|r| r.locked).map(|r| LockInfo {
            reason: r.lock_reason.clone(),
        });

        let branch_delete = match &branch {
            LiveBranch::Detached(_) => BranchDeleteState::DisabledDetached,
            LiveBranch::Branch(name) => {
                if default_branch == Some(name.as_str()) {
                    BranchDeleteState::DisabledDefaultBranch
                } else if records
                    .iter()
                    .any(|r| !same_dir(&r.path, path) && r.branch_short() == Some(name.as_str()))
                {
                    BranchDeleteState::DisabledCheckedOutElsewhere
                } else {
                    BranchDeleteState::Enabled {
                        default_checked: wt.owns_branch,
                    }
                }
            }
        };

        Ok(DeleteInspection {
            path: path.clone(),
            branch,
            uncommitted_changes,
            unpushed_commits,
            locked,
            branch_delete,
        })
    }

    async fn count_unpushed(&self, wt: &Path) -> Result<usize, GitError> {
        let with_upstream = self
            .runner
            .probe(
                args!["-C", wt, "rev-list", "--count", "@{u}..HEAD"],
                CmdKind::Local,
                None,
            )
            .await?;
        let out = if with_upstream.success {
            with_upstream
        } else {
            self.runner
                .exec(
                    args!["-C", wt, "rev-list", "--count", "HEAD", "--not", "--remotes"],
                    CmdKind::Local,
                    None,
                )
                .await?
        };
        out.stdout_line()
            .trim()
            .parse()
            .map_err(|_| GitError::Parse(format!("rev-list count: {}", out.stdout_line())))
    }

    /// Remove the worktree, residual folder, branch and prune. Any failure other
    /// than the branch deletion aborts and is returned.
    pub async fn execute_worktree_delete(
        &self,
        req: &DeleteRequest<'_>,
    ) -> Result<DeleteOutcome, DeleteError> {
        if same_dir(req.main_path, req.worktree_path) {
            return Err(DeleteError::MainWorktree);
        }
        let mut outcome = DeleteOutcome::default();

        // Step 2.
        let mut args = args!["-C", req.main_path, "worktree", "remove", "--force"];
        if req.force_unlock {
            args.push("--force".into());
        }
        args.push(req.worktree_path.into());
        self.runner.exec(args, CmdKind::Local, None).await?;

        // Step 3.
        if req.worktree_path.exists() {
            let container = worktrees_container(req.main_path);
            if let Some(w) = remove_residual_dir(
                req.worktree_path,
                container.as_deref(),
                req.created_by_trlui,
            ) {
                outcome.warnings.push(w);
            }
        }

        // Step 4: failure is only a warning.
        if let Some(branch) = req.delete_branch {
            if req.default_branch == Some(branch) {
                outcome
                    .warnings
                    .push(format!("Branch {branch} is the default branch and was kept."));
            } else {
                match self
                    .runner
                    .exec(
                        args!["-C", req.main_path, "branch", "-D", branch],
                        CmdKind::Local,
                        None,
                    )
                    .await
                {
                    Ok(_) => outcome.branch_deleted = true,
                    Err(e) => outcome
                        .warnings
                        .push(format!("Couldn't delete branch {branch}: {e}")),
                }
            }
        }

        // Step 5.
        self.runner
            .exec(
                args!["-C", req.main_path, "worktree", "prune"],
                CmdKind::Local,
                None,
            )
            .await?;
        Ok(outcome)
    }
}

fn worktrees_container(main_path: &Path) -> Option<PathBuf> {
    let mut name = main_path.file_name()?.to_os_string();
    name.push(".worktrees");
    Some(main_path.parent()?.join(name))
}

/// Delete a leftover folder only if Trlui created it and it lies strictly inside
/// `container`. Otherwise leave it and return a warning.
pub fn remove_residual_dir(
    path: &Path,
    container: Option<&Path>,
    created_by_trlui: bool,
) -> Option<String> {
    let inside = container.is_some_and(|c| is_strict_descendant(path, c));
    if !(created_by_trlui && inside) {
        return Some(format!(
            "{} still exists and was left in place.",
            path.display()
        ));
    }
    match std::fs::remove_dir_all(path) {
        Ok(()) => None,
        Err(e) => Some(format!("Couldn't remove {}: {e}", path.display())),
    }
}
