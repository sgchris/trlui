//! `OpenPath` resolution (Spec §4.1 steps 1–3).

use std::path::{Path, PathBuf};

use super::{CmdKind, GitEngine, GitError, same_dir};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenPathResolution {
    pub main_path: PathBuf,
    pub matched_path: PathBuf,
    pub is_main: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum OpenPathError {
    #[error("{} is not inside a Git working tree", target.display())]
    NotInWorkTree { target: PathBuf, stderr: String },
    #[error("Bare repositories are not supported")]
    BareRepository,
    #[error(transparent)]
    Git(#[from] GitError),
}

impl GitEngine {
    pub async fn resolve_open_path(
        &self,
        target: &Path,
    ) -> Result<OpenPathResolution, OpenPathError> {
        let top = match self
            .runner
            .exec(
                args![
                    "-C",
                    target,
                    "rev-parse",
                    "--path-format=absolute",
                    "--show-toplevel"
                ],
                CmdKind::Local,
                None,
            )
            .await
        {
            Ok(out) => PathBuf::from(out.stdout_line()),
            Err(GitError::Failed { stderr, .. }) => {
                return Err(OpenPathError::NotInWorkTree {
                    target: target.to_path_buf(),
                    stderr,
                });
            }
            Err(e) => return Err(e.into()),
        };

        let records = self.list_worktrees(&top).await?;
        let first = records
            .first()
            .ok_or_else(|| GitError::Parse("empty worktree list".into()))?;
        if first.bare {
            return Err(OpenPathError::BareRepository);
        }
        let main_path = first.path.clone();

        let live: Vec<_> = records.iter().filter(|r| !r.prunable).collect();
        match live.iter().find(|r| same_dir(&r.path, &top)) {
            Some(rec) => Ok(OpenPathResolution {
                is_main: same_dir(&rec.path, &main_path),
                matched_path: rec.path.clone(),
                main_path,
            }),
            None => {
                tracing::warn!(
                    "no worktree record matches {}; using main worktree",
                    top.display()
                );
                Ok(OpenPathResolution {
                    matched_path: main_path.clone(),
                    main_path,
                    is_main: true,
                })
            }
        }
    }
}
