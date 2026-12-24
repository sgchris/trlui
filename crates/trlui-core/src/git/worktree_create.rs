//! Worktree creation (Spec §5.3 steps 1–4; the caller registers it in config).

use std::path::{Path, PathBuf};

use super::{CancelToken, CmdKind, GitEngine, GitError};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FeatureNameError {
    #[error("Name can't be empty")]
    Empty,
    #[error("Name can be at most 100 characters")]
    TooLong,
    #[error("Name must start with a letter or digit")]
    BadStart,
    #[error("Name can't contain '{0}'")]
    BadChar(char),
    #[error("Name can't contain '..'")]
    DoubleDot,
    #[error("Name can't end in '.lock'")]
    EndsWithLock,
}

/// Replace each run of whitespace with `-`.
pub fn normalize_feature_name(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut in_ws = false;
    for c in raw.chars() {
        if c.is_whitespace() {
            if !in_ws {
                out.push('-');
            }
            in_ws = true;
        } else {
            out.push(c);
            in_ws = false;
        }
    }
    out
}

/// `^[A-Za-z0-9][A-Za-z0-9._-]{0,99}$`, no `..`, no trailing `.lock`.
pub fn validate_feature_name(name: &str) -> Result<(), FeatureNameError> {
    let mut chars = name.chars();
    let first = chars.next().ok_or(FeatureNameError::Empty)?;
    if name.chars().count() > 100 {
        return Err(FeatureNameError::TooLong);
    }
    if !first.is_ascii_alphanumeric() {
        return Err(FeatureNameError::BadStart);
    }
    if let Some(c) = chars.find(|c| !(c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))) {
        return Err(FeatureNameError::BadChar(c));
    }
    if name.contains("..") {
        return Err(FeatureNameError::DoubleDot);
    }
    if name.ends_with(".lock") {
        return Err(FeatureNameError::EndsWithLock);
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreePlan {
    pub main_path: PathBuf,
    /// `<parent_of_main>/<main_folder_name>.worktrees`
    pub worktrees_container: PathBuf,
    pub worktree_path: PathBuf,
    pub user: String,
    pub feature_name: String,
    /// `<user>/<feature-name>`
    pub branch_name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreateWorktreePrecheck {
    pub plan: WorktreePlan,
    /// The branch already exists; the UI may offer **Use existing branch**.
    pub branch_exists: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum PrecheckError {
    #[error(transparent)]
    InvalidName(#[from] FeatureNameError),
    #[error("main worktree path {} has no parent folder or name", .0.display())]
    BadMainPath(PathBuf),
    #[error("'{branch}' is not a valid branch name: {stderr}")]
    InvalidBranchName { branch: String, stderr: String },
    #[error("{} already exists", .0.display())]
    PathExists(PathBuf),
    #[error(
        "A branch named '{user}' already exists, so Git can't create '{user}/…'. Set branch_user_prefix in config.json to a different value."
    )]
    UserRefConflict { user: String },
    #[error(transparent)]
    Git(#[from] GitError),
}

#[derive(Debug, Clone)]
pub struct CreateWorktreeRequest<'a> {
    pub plan: &'a WorktreePlan,
    pub default_branch: &'a str,
    /// `None` means local-only.
    pub base_remote: Option<&'a str>,
    /// Check out the existing `<user>/<feature>` branch instead of creating it.
    pub use_existing_branch: bool,
    /// After a fetch failure the user chose **Use local `<default_branch>`**.
    pub use_local_base: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreatedWorktree {
    pub path: PathBuf,
    pub branch_name: String,
    pub created_by_trlui: bool,
    pub owns_branch: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum CreateWorktreeError {
    /// The UI can offer **Use local `<default_branch>`**.
    #[error("Couldn't fetch from {remote}: {stderr}")]
    FetchFailed { remote: String, stderr: String },
    #[error("Base ref {base_ref} does not exist")]
    BaseRefMissing { base_ref: String },
    #[error("cancelled")]
    Cancelled,
    #[error("io error at {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error(transparent)]
    Git(GitError),
}

impl From<GitError> for CreateWorktreeError {
    fn from(e: GitError) -> Self {
        match e {
            GitError::Cancelled => Self::Cancelled,
            e => Self::Git(e),
        }
    }
}

/// Compute paths and branch name; validates the feature name.
pub fn plan_worktree(
    main_path: &Path,
    user: &str,
    feature_name: &str,
) -> Result<WorktreePlan, PrecheckError> {
    let feature_name = normalize_feature_name(feature_name);
    validate_feature_name(&feature_name)?;
    let (Some(parent), Some(folder)) = (main_path.parent(), main_path.file_name()) else {
        return Err(PrecheckError::BadMainPath(main_path.to_path_buf()));
    };
    let mut container_name = folder.to_os_string();
    container_name.push(".worktrees");
    let worktrees_container = parent.join(container_name);
    Ok(WorktreePlan {
        main_path: main_path.to_path_buf(),
        worktree_path: worktrees_container.join(&feature_name),
        worktrees_container,
        user: user.to_string(),
        branch_name: format!("{user}/{feature_name}"),
        feature_name,
    })
}

impl GitEngine {
    pub async fn precheck_create_worktree(
        &self,
        main_path: &Path,
        user: &str,
        feature_name: &str,
    ) -> Result<CreateWorktreePrecheck, PrecheckError> {
        let plan = plan_worktree(main_path, user, feature_name)?;

        let out = self
            .runner
            .probe(
                args!["-C", main_path, "check-ref-format", "--branch", &plan.branch_name],
                CmdKind::Local,
                None,
            )
            .await?;
        if !out.success {
            return Err(PrecheckError::InvalidBranchName {
                branch: plan.branch_name.clone(),
                stderr: out.stderr,
            });
        }
        if plan.worktree_path.exists() {
            return Err(PrecheckError::PathExists(plan.worktree_path.clone()));
        }
        if self
            .ref_exists(main_path, &format!("refs/heads/{user}"))
            .await?
        {
            return Err(PrecheckError::UserRefConflict {
                user: user.to_string(),
            });
        }
        let branch_exists = self
            .ref_exists(main_path, &format!("refs/heads/{}", plan.branch_name))
            .await?;
        Ok(CreateWorktreePrecheck {
            plan,
            branch_exists,
        })
    }

    pub async fn create_worktree(
        &self,
        req: &CreateWorktreeRequest<'_>,
        cancel: Option<&CancelToken>,
    ) -> Result<CreatedWorktree, CreateWorktreeError> {
        let plan = req.plan;
        let main = &plan.main_path;

        let base_ref = if req.use_existing_branch {
            None
        } else {
            Some(self.prepare_base_ref(req, cancel).await?)
        };

        std::fs::create_dir_all(&plan.worktrees_container).map_err(|source| {
            CreateWorktreeError::Io {
                path: plan.worktrees_container.clone(),
                source,
            }
        })?;

        let args = match &base_ref {
            Some(base) => args![
                "-C",
                main,
                "worktree",
                "add",
                "--no-track",
                "-b",
                &plan.branch_name,
                &plan.worktree_path,
                base
            ],
            None => args![
                "-C",
                main,
                "worktree",
                "add",
                &plan.worktree_path,
                &plan.branch_name
            ],
        };
        self.runner.exec(args, CmdKind::Local, cancel).await?;

        Ok(CreatedWorktree {
            path: plan.worktree_path.clone(),
            branch_name: plan.branch_name.clone(),
            created_by_trlui: true,
            owns_branch: !req.use_existing_branch,
        })
    }

    /// Fetch (when a remote is in play) and return the verified base ref.
    async fn prepare_base_ref(
        &self,
        req: &CreateWorktreeRequest<'_>,
        cancel: Option<&CancelToken>,
    ) -> Result<String, CreateWorktreeError> {
        let main = &req.plan.main_path;
        let default = req.default_branch;

        let base_ref = match req.base_remote {
            Some(remote) if !req.use_local_base => {
                match self
                    .runner
                    .exec(
                        args!["-C", main, "fetch", remote, default],
                        CmdKind::Network,
                        cancel,
                    )
                    .await
                {
                    Ok(_) => {}
                    Err(GitError::Failed { stderr, .. }) => {
                        return Err(CreateWorktreeError::FetchFailed {
                            remote: remote.to_string(),
                            stderr,
                        });
                    }
                    Err(e @ GitError::Timeout { .. }) => {
                        return Err(CreateWorktreeError::FetchFailed {
                            remote: remote.to_string(),
                            stderr: e.to_string(),
                        });
                    }
                    Err(e) => return Err(e.into()),
                }
                format!("refs/remotes/{remote}/{default}")
            }
            _ => format!("refs/heads/{default}"),
        };

        let out = self
            .runner
            .probe(
                args!["-C", main, "rev-parse", "--verify", "--quiet", &base_ref],
                CmdKind::Local,
                cancel,
            )
            .await?;
        if !out.success {
            return Err(CreateWorktreeError::BaseRefMissing { base_ref });
        }
        Ok(base_ref)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize() {
        assert_eq!(normalize_feature_name("my  new\tfeature"), "my-new-feature");
        assert_eq!(normalize_feature_name("a b "), "a-b-");
    }

    #[test]
    fn validate_boundaries() {
        assert_eq!(validate_feature_name(""), Err(FeatureNameError::Empty));
        assert!(validate_feature_name("a").is_ok());
        assert!(validate_feature_name(&"a".repeat(100)).is_ok());
        assert_eq!(
            validate_feature_name(&"a".repeat(101)),
            Err(FeatureNameError::TooLong)
        );
        assert!(validate_feature_name("a.b_c-d").is_ok());
        assert_eq!(validate_feature_name(".a"), Err(FeatureNameError::BadStart));
        assert_eq!(validate_feature_name("-a"), Err(FeatureNameError::BadStart));
        assert_eq!(validate_feature_name("_a"), Err(FeatureNameError::BadStart));
        assert_eq!(validate_feature_name("é"), Err(FeatureNameError::BadStart));
        assert_eq!(
            validate_feature_name("a/b"),
            Err(FeatureNameError::BadChar('/'))
        );
        assert_eq!(
            validate_feature_name("a b"),
            Err(FeatureNameError::BadChar(' '))
        );
        assert_eq!(validate_feature_name("a..b"), Err(FeatureNameError::DoubleDot));
        assert_eq!(
            validate_feature_name("a.lock"),
            Err(FeatureNameError::EndsWithLock)
        );
        assert!(validate_feature_name("a.locked").is_ok());
    }

    #[test]
    fn plan_paths() {
        let p = plan_worktree(Path::new("/dev/hibob"), "gregory-chris", "my feature").unwrap();
        assert_eq!(p.worktrees_container, Path::new("/dev/hibob.worktrees"));
        assert_eq!(
            p.worktree_path,
            Path::new("/dev/hibob.worktrees").join("my-feature")
        );
        assert_eq!(p.branch_name, "gregory-chris/my-feature");
        assert!(plan_worktree(Path::new("/"), "u", "x").is_err());
    }
}
