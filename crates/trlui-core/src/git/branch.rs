//! Live branch, HEAD path, user prefix, base remote and default branch (Spec §5.1, §5.2, §5.6).

use std::path::{Path, PathBuf};

use super::{CancelToken, CmdKind, GitEngine, GitError};
use crate::config::{DefaultsConfig, Project};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LiveBranch {
    Branch(String),
    /// Short sha of a detached HEAD.
    Detached(String),
}

/// ASCII-fold, lowercase, collapse runs of non-`[a-z0-9]` into `-`, trim `-`.
pub fn sanitize_user_prefix(raw: &str) -> String {
    let folded = deunicode::deunicode(raw).to_ascii_lowercase();
    let mut out = String::with_capacity(folded.len());
    for c in folded.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    out.trim_end_matches('-').to_string()
}

impl GitEngine {
    pub async fn read_live_branch(&self, wt_path: &Path) -> Result<LiveBranch, GitError> {
        let out = self
            .runner
            .probe(
                args!["-C", wt_path, "symbolic-ref", "--short", "-q", "HEAD"],
                CmdKind::Local,
                None,
            )
            .await?;
        let name = out.stdout_line();
        if out.success && !name.is_empty() {
            return Ok(LiveBranch::Branch(name));
        }
        let out = self
            .runner
            .exec(
                args!["-C", wt_path, "rev-parse", "--short", "HEAD"],
                CmdKind::Local,
                None,
            )
            .await?;
        Ok(LiveBranch::Detached(out.stdout_line()))
    }

    /// Absolute path of the worktree's `HEAD` file (for the watcher).
    pub async fn resolve_head_file_path(&self, wt_path: &Path) -> Result<PathBuf, GitError> {
        let out = self
            .runner
            .exec(
                args![
                    "-C",
                    wt_path,
                    "rev-parse",
                    "--path-format=absolute",
                    "--git-path",
                    "HEAD"
                ],
                CmdKind::Local,
                None,
            )
            .await?;
        Ok(PathBuf::from(out.stdout_line()))
    }

    /// `<user>` for `<user>/<feature>` (§5.1).
    pub async fn resolve_user_prefix(&self, defaults: &DefaultsConfig, repo_root: &Path) -> String {
        if let Some(p) = defaults.branch_user_prefix.as_deref() {
            let s = sanitize_user_prefix(p);
            if !s.is_empty() {
                return s;
            }
        }
        if let Ok(out) = self
            .runner
            .probe(
                args!["-C", repo_root, "config", "user.name"],
                CmdKind::Local,
                None,
            )
            .await
        {
            let s = sanitize_user_prefix(&out.stdout_line());
            if out.success && !s.is_empty() {
                return s;
            }
        }
        let key = if cfg!(windows) { "USERNAME" } else { "USER" };
        let from_env = self
            .runner
            .env()
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(key))
            .map(|(_, v)| sanitize_user_prefix(v));
        match from_env {
            Some(s) if !s.is_empty() => s,
            _ => "user".to_string(),
        }
    }

    /// Project override, else `origin`, else the sole remote, else local-only (`None`).
    pub async fn resolve_base_remote(&self, project: &Project) -> Result<Option<String>, GitError> {
        if let Some(r) = project.base_remote.as_deref().filter(|r| !r.is_empty()) {
            return Ok(Some(r.to_string()));
        }
        let out = self
            .runner
            .exec(
                args!["-C", &project.root_path, "remote"],
                CmdKind::Local,
                None,
            )
            .await?;
        let text = out.stdout_text();
        let remotes: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
        if remotes.contains(&"origin") {
            Ok(Some("origin".to_string()))
        } else if remotes.len() == 1 {
            Ok(Some(remotes[0].to_string()))
        } else {
            Ok(None)
        }
    }

    /// Default branch, six-step precedence (§5.2).
    pub async fn resolve_default_branch(
        &self,
        project: &Project,
        base_remote: Option<&str>,
        cancel: Option<&CancelToken>,
    ) -> Result<String, GitError> {
        let repo = &project.root_path;

        // 1. Project override.
        if let Some(b) = project.default_branch.as_deref().filter(|b| !b.is_empty()) {
            return Ok(b.to_string());
        }

        if let Some(remote) = base_remote {
            // 2. Remote-tracking HEAD.
            let out = self
                .runner
                .probe(
                    args![
                        "-C",
                        repo,
                        "symbolic-ref",
                        "--short",
                        format!("refs/remotes/{remote}/HEAD")
                    ],
                    CmdKind::Local,
                    cancel,
                )
                .await?;
            if out.success {
                let full = out.stdout_line();
                let prefix = format!("{remote}/");
                let name = full.strip_prefix(&prefix).unwrap_or(&full);
                if !name.is_empty() {
                    return Ok(name.to_string());
                }
            }

            // 3. Ask the remote (read-only, cancellable).
            match self
                .runner
                .exec(
                    args!["-C", repo, "ls-remote", "--symref", remote, "HEAD"],
                    CmdKind::Network,
                    cancel,
                )
                .await
            {
                Ok(out) => {
                    if let Some(name) = parse_ls_remote_head(&out.stdout_text()) {
                        return Ok(name);
                    }
                }
                Err(GitError::Cancelled) => return Err(GitError::Cancelled),
                Err(e) => tracing::warn!("ls-remote {remote} failed: {e}"),
            }
        }

        // 4. init.defaultBranch, if that local branch exists.
        let out = self
            .runner
            .probe(
                args!["-C", repo, "config", "init.defaultBranch"],
                CmdKind::Local,
                cancel,
            )
            .await?;
        let configured = out.stdout_line();
        if out.success
            && !configured.is_empty()
            && self.ref_exists(repo, &format!("refs/heads/{configured}")).await?
        {
            return Ok(configured);
        }

        // 5. Local main, then master.
        for name in ["main", "master"] {
            if self.ref_exists(repo, &format!("refs/heads/{name}")).await? {
                return Ok(name.to_string());
            }
        }

        // 6.
        Err(GitError::DefaultBranchUndetermined)
    }
}

fn parse_ls_remote_head(stdout: &str) -> Option<String> {
    stdout.lines().find_map(|line| {
        let rest = line.strip_prefix("ref: refs/heads/")?;
        let name = rest.split('\t').next()?.trim();
        (!name.is_empty()).then(|| name.to_string())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize() {
        assert_eq!(sanitize_user_prefix("Grégory Chris"), "gregory-chris");
        assert_eq!(sanitize_user_prefix("  --Foo__Bar!! "), "foo-bar");
        assert_eq!(sanitize_user_prefix("a.b+c"), "a-b-c");
        assert_eq!(sanitize_user_prefix("!!! ???"), "");
        assert_eq!(sanitize_user_prefix(""), "");
        assert_eq!(sanitize_user_prefix("user42"), "user42");
    }

    #[test]
    fn ls_remote_parse() {
        let out = "ref: refs/heads/trunk\tHEAD\n0123abcd\tHEAD\n";
        assert_eq!(parse_ls_remote_head(out).as_deref(), Some("trunk"));
        assert_eq!(parse_ls_remote_head("0123abcd\tHEAD\n"), None);
    }
}
