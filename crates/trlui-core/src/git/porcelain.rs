//! Parser for `git worktree list --porcelain -z`.

use std::path::PathBuf;

use super::GitError;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WorktreeRecord {
    pub path: PathBuf,
    pub head: Option<String>,
    /// Full ref, e.g. `refs/heads/main`.
    pub branch: Option<String>,
    pub bare: bool,
    pub detached: bool,
    pub locked: bool,
    pub lock_reason: Option<String>,
    pub prunable: bool,
    pub prunable_reason: Option<String>,
}

impl WorktreeRecord {
    /// Branch name without `refs/heads/`.
    pub fn branch_short(&self) -> Option<&str> {
        self.branch
            .as_deref()
            .map(|b| b.strip_prefix("refs/heads/").unwrap_or(b))
    }
}

/// Fields are NUL-terminated; an empty token ends a record.
pub fn parse_worktree_porcelain_z(bytes: &[u8]) -> Result<Vec<WorktreeRecord>, GitError> {
    let mut records = Vec::new();
    let mut cur: Option<WorktreeRecord> = None;

    for tok in bytes.split(|b| *b == 0) {
        if tok.is_empty() {
            records.extend(cur.take());
            continue;
        }
        let line = String::from_utf8_lossy(tok);
        let (key, val) = match line.split_once(' ') {
            Some((k, v)) => (k, Some(v)),
            None => (&*line, None),
        };
        if key == "worktree" {
            records.extend(cur.take());
            let path = val.ok_or_else(|| GitError::Parse("worktree line without path".into()))?;
            cur = Some(WorktreeRecord {
                path: PathBuf::from(path),
                ..Default::default()
            });
            continue;
        }
        let rec = cur
            .as_mut()
            .ok_or_else(|| GitError::Parse(format!("field before worktree line: {key}")))?;
        match key {
            "HEAD" => rec.head = val.map(str::to_string),
            "branch" => rec.branch = val.map(str::to_string),
            "bare" => rec.bare = true,
            "detached" => rec.detached = true,
            "locked" => {
                rec.locked = true;
                rec.lock_reason = val.map(str::to_string);
            }
            "prunable" => {
                rec.prunable = true;
                rec.prunable_reason = val.map(str::to_string);
            }
            _ => {}
        }
    }
    records.extend(cur.take());
    Ok(records)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn z(parts: &[&str]) -> Vec<u8> {
        let mut v = Vec::new();
        for p in parts {
            v.extend_from_slice(p.as_bytes());
            v.push(0);
        }
        v
    }

    #[test]
    fn normal_and_detached() {
        let b = z(&[
            "worktree /r/main",
            "HEAD aaa",
            "branch refs/heads/main",
            "",
            "worktree /r/wt",
            "HEAD bbb",
            "detached",
            "",
        ]);
        let r = parse_worktree_porcelain_z(&b).unwrap();
        assert_eq!(r.len(), 2);
        assert_eq!(r[0].path, PathBuf::from("/r/main"));
        assert_eq!(r[0].branch_short(), Some("main"));
        assert_eq!(r[0].head.as_deref(), Some("aaa"));
        assert!(!r[0].detached);
        assert!(r[1].detached);
        assert_eq!(r[1].branch, None);
    }

    #[test]
    fn bare_locked_prunable() {
        let b = z(&[
            "worktree /r/bare.git",
            "bare",
            "",
            "worktree /r/a",
            "HEAD 1",
            "branch refs/heads/a",
            "locked",
            "",
            "worktree /r/b",
            "HEAD 2",
            "branch refs/heads/b",
            "locked why not",
            "prunable gitdir file points to non-existent location",
            "",
        ]);
        let r = parse_worktree_porcelain_z(&b).unwrap();
        assert!(r[0].bare);
        assert!(r[1].locked && r[1].lock_reason.is_none());
        assert!(r[2].locked);
        assert_eq!(r[2].lock_reason.as_deref(), Some("why not"));
        assert!(r[2].prunable);
        assert_eq!(
            r[2].prunable_reason.as_deref(),
            Some("gitdir file points to non-existent location")
        );
    }

    #[test]
    fn awkward_paths() {
        let b = z(&[
            "worktree /r/with space/\"quoted\"/ünï/new\nline",
            "HEAD c",
            "branch refs/heads/feat/x",
            "",
        ]);
        let r = parse_worktree_porcelain_z(&b).unwrap();
        assert_eq!(r.len(), 1);
        assert_eq!(
            r[0].path,
            PathBuf::from("/r/with space/\"quoted\"/ünï/new\nline")
        );
        assert_eq!(r[0].branch_short(), Some("feat/x"));
    }

    #[test]
    fn missing_trailing_separator_and_empty() {
        let b = z(&["worktree /r/a", "HEAD 1"]);
        assert_eq!(parse_worktree_porcelain_z(&b).unwrap().len(), 1);
        assert!(parse_worktree_porcelain_z(b"").unwrap().is_empty());
        assert!(parse_worktree_porcelain_z(&z(&["HEAD 1"])).is_err());
    }
}
