//! Pure config mutations, selection reconciliation and on-disk validation.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use trlui_core::TrluiPaths;
use trlui_core::config::{SessionSettings, Config, Project, Session, SessionStats, Worktree};
use trlui_core::git::{CreatedWorktree, OpenPathResolution, WorktreeRecord};
use trlui_core::ids::{ClaudeSessionId, ProjectId, SessionId, WorktreeId};

use super::ActiveView;

pub fn same_dir(a: &Path, b: &Path) -> bool {
    same_file::is_same_file(a, b).unwrap_or(false) || a == b
}

/// Drop a Windows `\\?\` verbatim prefix (`\\?\UNC\` becomes `\\`).
pub fn strip_verbatim(p: PathBuf) -> PathBuf {
    let s = p.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        p
    }
}

pub fn folder_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

pub fn normalize_project_name(raw: &str) -> Option<String> {
    let t = raw.trim();
    (!t.is_empty()).then(|| t.to_string())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenPathOutcome {
    pub project_id: ProjectId,
    pub worktree_id: WorktreeId,
    pub project_created: bool,
    pub worktree_attached: bool,
}

fn new_worktree(path: PathBuf, is_main: bool) -> Worktree {
    Worktree {
        id: WorktreeId::new(),
        path,
        is_main,
        created_by_trlui: false,
        owns_branch: false,
        show_archived: false,
        collapsed: false,
        sessions: Vec::new(),
    }
}

pub fn apply_open_path(
    config: &mut Config,
    res: &OpenPathResolution,
    same: impl Fn(&Path, &Path) -> bool,
) -> OpenPathOutcome {
    let (pi, project_created) = match config
        .projects
        .iter()
        .position(|p| same(&p.root_path, &res.main_path))
    {
        Some(i) => (i, false),
        None => {
            config.projects.push(Project {
                last_settings: Default::default(),
                id: ProjectId::new(),
                name: folder_name(&res.main_path),
                root_path: res.main_path.clone(),
                base_remote: None,
                default_branch: None,
                worktrees: vec![new_worktree(res.main_path.clone(), true)],
            });
            (config.projects.len() - 1, true)
        }
    };
    let project = &mut config.projects[pi];
    let mut worktree_attached = false;
    let worktree_id = if res.is_main {
        match project.worktrees.iter().find(|w| w.is_main) {
            Some(w) => w.id.clone(),
            None => {
                let w = new_worktree(project.root_path.clone(), true);
                let id = w.id.clone();
                project.worktrees.insert(0, w);
                id
            }
        }
    } else {
        match project
            .worktrees
            .iter()
            .find(|w| same(&w.path, &res.matched_path))
        {
            Some(w) => w.id.clone(),
            None => {
                worktree_attached = true;
                attach_worktree(project, res.matched_path.clone())
            }
        }
    };
    OpenPathOutcome {
        project_id: project.id.clone(),
        worktree_id,
        project_created,
        worktree_attached,
    }
}

pub fn new_empty_session(now: DateTime<Utc>) -> Session {
    Session {
        id: SessionId::new(),
        claude_session_id: ClaudeSessionId::new(),
        claude_session_started: false,
        title: "New Session".into(),
        title_is_custom: false,
        archived: false,
        created_at: now,
        updated_at: now,
        stats: SessionStats::default(),
        settings: Default::default(),
        draft: String::new(),
    }
}

/// Give a new (or reused empty) session the project's last picked settings.
pub fn apply_last_settings(config: &mut Config, pid: &ProjectId, sid: &SessionId) {
    let Some(project) = config.projects.iter_mut().find(|p| &p.id == pid) else {
        return;
    };
    let last = project.last_settings.clone();
    if let Some(s) = project.worktrees.iter_mut().flat_map(|w| &mut w.sessions).find(|s| &s.id == sid) {
        s.settings = last;
    }
}

/// Save a pick on the session and as its project's last one.
pub fn set_session_settings(config: &mut Config, sid: &SessionId, settings: SessionSettings) {
    for project in &mut config.projects {
        let session = project.worktrees.iter_mut().flat_map(|w| &mut w.sessions).find(|s| &s.id == sid);
        if let Some(s) = session {
            s.settings = settings.clone();
            project.last_settings = settings;
            return;
        }
    }
}

/// Sessions a worktree keeps in its list; older ones are archived by themselves.
pub const VISIBLE_SESSIONS: usize = 8;

/// Non-archived sessions past the `VISIBLE_SESSIONS` most recently used, except those to `keep`.
pub fn sessions_to_archive(wt: &Worktree, keep: impl Fn(&SessionId) -> bool) -> Vec<SessionId> {
    let mut sessions: Vec<&Session> = wt.sessions.iter().filter(|s| !s.archived).collect();
    sessions.sort_by_key(|s| std::cmp::Reverse((s.updated_at, s.created_at)));
    sessions
        .into_iter()
        .skip(VISIBLE_SESSIONS)
        .filter(|s| !keep(&s.id))
        .map(|s| s.id.clone())
        .collect()
}

/// Nothing was ever typed or done in it, so it can be reused or dropped.
pub fn is_blank(session: &Session, has_transcript: bool) -> bool {
    !session.archived
        && !has_transcript
        && !session.claude_session_started
        && !session.title_is_custom
        && session.stats.turns == 0
        && session.draft.trim().is_empty()
}

pub fn has_transcript(paths: &TrluiPaths, id: &SessionId) -> bool {
    paths
        .session_transcript_path(id)
        .metadata()
        .is_ok_and(|m| m.len() > 0)
}

/// Removes every blank session and returns their ids.
pub fn prune_blank_sessions(
    config: &mut Config,
    has_transcript: impl Fn(&SessionId) -> bool,
) -> Vec<SessionId> {
    let mut dropped = Vec::new();
    for worktree in config.projects.iter_mut().flat_map(|p| &mut p.worktrees) {
        worktree.sessions.retain(|s| {
            let blank = is_blank(s, has_transcript(&s.id));
            if blank {
                dropped.push(s.id.clone());
            }
            !blank
        });
    }
    dropped
}

/// The oldest blank session of the worktree.
pub fn reusable_empty_session(
    wt: &Worktree,
    has_transcript: impl Fn(&SessionId) -> bool,
) -> Option<SessionId> {
    wt.sessions
        .iter()
        .filter(|s| is_blank(s, has_transcript(&s.id)))
        .min_by_key(|s| s.created_at)
        .map(|s| s.id.clone())
}

pub fn attach_worktree(project: &mut Project, path: PathBuf) -> WorktreeId {
    let w = new_worktree(path, false);
    let id = w.id.clone();
    project.worktrees.push(w);
    id
}

pub fn register_created_worktree(project: &mut Project, created: &CreatedWorktree) -> WorktreeId {
    let mut w = new_worktree(created.path.clone(), false);
    w.created_by_trlui = created.created_by_trlui;
    w.owns_branch = created.owns_branch;
    let id = w.id.clone();
    project.worktrees.push(w);
    id
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum RegistryError {
    #[error("not found")]
    NotFound,
    #[error("The main worktree can't be removed")]
    MainWorktree,
}

/// Where a project goes when dropped in `gap` (0 is above the first project, `len` below
/// the last): its index now and after. `None` if it wouldn't move.
pub fn project_move(config: &Config, id: &ProjectId, gap: usize) -> Option<(usize, usize)> {
    let from = config.projects.iter().position(|p| &p.id == id)?;
    let gap = gap.min(config.projects.len());
    let to = if gap > from { gap - 1 } else { gap };
    (to != from).then_some((from, to))
}

pub fn move_project(config: &mut Config, id: &ProjectId, gap: usize) -> bool {
    let Some((from, to)) = project_move(config, id, gap) else {
        return false;
    };
    let project = config.projects.remove(from);
    config.projects.insert(to, project);
    true
}

pub fn remove_project(config: &mut Config, id: &ProjectId) -> Option<Project> {
    let i = config.projects.iter().position(|p| &p.id == id)?;
    Some(config.projects.remove(i))
}

pub fn remove_worktree(
    config: &mut Config,
    pid: &ProjectId,
    wid: &WorktreeId,
) -> Result<Worktree, RegistryError> {
    let project = find_project_mut(config, pid).ok_or(RegistryError::NotFound)?;
    let i = project
        .worktrees
        .iter()
        .position(|w| &w.id == wid)
        .ok_or(RegistryError::NotFound)?;
    if project.worktrees[i].is_main {
        return Err(RegistryError::MainWorktree);
    }
    Ok(project.worktrees.remove(i))
}

pub fn worktree_session_ids(w: &Worktree) -> Vec<SessionId> {
    w.sessions.iter().map(|s| s.id.clone()).collect()
}

pub fn project_session_ids(p: &Project) -> Vec<SessionId> {
    p.worktrees.iter().flat_map(worktree_session_ids).collect()
}

pub fn session_location(config: &Config, id: &SessionId) -> Option<(ProjectId, WorktreeId)> {
    config.projects.iter().find_map(|p| {
        p.worktrees
            .iter()
            .find(|w| w.sessions.iter().any(|s| &s.id == id))
            .map(|w| (p.id.clone(), w.id.clone()))
    })
}

pub fn find_project<'a>(config: &'a Config, id: &ProjectId) -> Option<&'a Project> {
    config.projects.iter().find(|p| &p.id == id)
}

pub fn find_project_mut<'a>(config: &'a mut Config, id: &ProjectId) -> Option<&'a mut Project> {
    config.projects.iter_mut().find(|p| &p.id == id)
}

pub fn find_worktree<'a>(
    config: &'a Config,
    pid: &ProjectId,
    wid: &WorktreeId,
) -> Option<&'a Worktree> {
    find_project(config, pid)?.worktrees.iter().find(|w| &w.id == wid)
}

pub fn find_worktree_mut<'a>(
    config: &'a mut Config,
    pid: &ProjectId,
    wid: &WorktreeId,
) -> Option<&'a mut Worktree> {
    find_project_mut(config, pid)?
        .worktrees
        .iter_mut()
        .find(|w| &w.id == wid)
}

pub fn reconcile_selection(
    config: &Config,
    view: &ActiveView,
    target: Option<&(ProjectId, WorktreeId)>,
) -> (ActiveView, Option<(ProjectId, WorktreeId)>) {
    let view = match view {
        ActiveView::Session(id) if session_location(config, id).is_none() => ActiveView::Empty,
        v => v.clone(),
    };
    let target = target
        .filter(|(p, w)| find_worktree(config, p, w).is_some())
        .cloned();
    (view, target)
}

/// Removes each transcript; missing files are fine, other failures become warnings.
pub fn delete_transcripts(paths: &TrluiPaths, ids: &[SessionId]) -> Vec<String> {
    let mut warnings = Vec::new();
    for id in ids {
        let p = paths.session_transcript_path(id);
        if let Err(e) = std::fs::remove_file(&p)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            warnings.push(format!("Couldn't delete {}: {e}", p.display()));
        }
    }
    warnings
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProjectHealth {
    pub missing: bool,
    pub missing_worktrees: HashSet<WorktreeId>,
}

pub fn assess_project(
    project: &Project,
    root_exists: bool,
    listing: Option<&[WorktreeRecord]>,
    path_exists: impl Fn(&Path) -> bool,
    same: impl Fn(&Path, &Path) -> bool,
) -> ProjectHealth {
    if !root_exists {
        return ProjectHealth {
            missing: true,
            missing_worktrees: HashSet::new(),
        };
    }
    let missing_worktrees = project
        .worktrees
        .iter()
        .filter(|w| {
            !path_exists(&w.path)
                || listing.is_some_and(|recs| {
                    !recs.iter().any(|r| !r.prunable && same(&r.path, &w.path))
                })
        })
        .map(|w| w.id.clone())
        .collect();
    ProjectHealth {
        missing: false,
        missing_worktrees,
    }
}

/// The target worktree, if it is still configured and present on disk.
pub fn actionable_target(
    config: &Config,
    target: Option<&(ProjectId, WorktreeId)>,
    missing: impl Fn(&ProjectId, &WorktreeId) -> bool,
) -> Option<(ProjectId, WorktreeId)> {
    let (pid, wid) = target?;
    (find_worktree(config, pid, wid).is_some() && !missing(pid, wid))
        .then(|| (pid.clone(), wid.clone()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn eq(a: &Path, b: &Path) -> bool {
        a == b
    }

    fn res(main: &str, matched: &str, is_main: bool) -> OpenPathResolution {
        OpenPathResolution {
            main_path: main.into(),
            matched_path: matched.into(),
            is_main,
        }
    }

    fn rec(path: &str) -> WorktreeRecord {
        WorktreeRecord {
            path: path.into(),
            ..Default::default()
        }
    }

    fn now() -> DateTime<Utc> {
        Utc::now()
    }

    fn session_at(offset: i64, turns: u64, archived: bool) -> Session {
        let mut s = new_empty_session(now() + chrono::Duration::seconds(offset));
        s.stats.turns = turns;
        s.archived = archived;
        s
    }

    /// main + linked worktree with one session in the linked one.
    fn sample() -> (Config, ProjectId, WorktreeId, WorktreeId, SessionId) {
        let mut c = Config::default();
        let o = apply_open_path(&mut c, &res("/r/p", "/r/p", true), eq);
        let lid = attach_worktree(&mut c.projects[0], "/r/p.worktrees/l".into());
        let s = new_empty_session(now());
        let sid = s.id.clone();
        find_worktree_mut(&mut c, &o.project_id, &lid)
            .unwrap()
            .sessions
            .push(s);
        (c, o.project_id, o.worktree_id, lid, sid)
    }

    #[test]
    fn actionable_target_requires_known_present_worktree() {
        let (c, pid, _, lid, _) = sample();
        let present = |_: &ProjectId, _: &WorktreeId| false;
        let target = (pid.clone(), lid.clone());
        assert_eq!(actionable_target(&c, None, present), None);
        assert_eq!(actionable_target(&c, Some(&(pid, WorktreeId::new())), present), None);
        assert_eq!(actionable_target(&c, Some(&target), |_, _| true), None);
        assert_eq!(actionable_target(&c, Some(&target), present), Some(target.clone()));
    }

    #[test]
    fn apply_open_path_creates_project_with_main_worktree() {
        let mut c = Config::default();
        let o = apply_open_path(&mut c, &res("/r/hibob", "/r/hibob", true), eq);
        assert!(o.project_created && !o.worktree_attached);
        let p = &c.projects[0];
        assert_eq!(p.name, "hibob");
        assert_eq!(p.worktrees.len(), 1);
        let w = &p.worktrees[0];
        assert!(w.is_main && !w.created_by_trlui && !w.owns_branch);
        assert_eq!(o.worktree_id, w.id);
    }

    #[test]
    fn apply_open_path_attaches_linked_worktree_once() {
        let mut c = Config::default();
        let r = res("/r/hibob", "/r/hibob.worktrees/f", false);
        let a = apply_open_path(&mut c, &r, eq);
        let b = apply_open_path(&mut c, &r, eq);
        assert!(a.project_created && a.worktree_attached);
        assert!(!b.project_created && !b.worktree_attached);
        assert_eq!(a.worktree_id, b.worktree_id);
        let w = &c.projects[0].worktrees[1];
        assert!(!w.is_main && !w.created_by_trlui && !w.owns_branch);
    }

    #[test]
    fn apply_open_path_reuses_existing_project_via_identity() {
        let same = |a: &Path, b: &Path| a == b || (a.ends_with("hibob") && b.ends_with("hibob"));
        let mut c = Config::default();
        apply_open_path(&mut c, &res("/r/hibob", "/r/hibob", true), same);
        let o = apply_open_path(&mut c, &res("/alias/hibob", "/alias/hibob", true), same);
        assert!(!o.project_created);
        assert_eq!(c.projects.len(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn same_dir_follows_symlink() {
        let d = tempfile::tempdir().unwrap();
        let real = d.path().join("real");
        std::fs::create_dir(&real).unwrap();
        let link = d.path().join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        assert!(same_dir(&link, &real));
    }

    #[test]
    fn only_an_untouched_session_is_blank() {
        let blank = session_at(0, 0, false);
        assert!(is_blank(&blank, false));
        assert!(!is_blank(&blank, true), "it has a transcript");
        let touched: [fn(&mut Session); 5] = [
            |s| s.stats.turns = 1,
            |s| s.claude_session_started = true,
            |s| s.draft = "half a thought".into(),
            |s| s.title_is_custom = true,
            |s| s.archived = true,
        ];
        for (i, touch) in touched.into_iter().enumerate() {
            let mut s = blank.clone();
            touch(&mut s);
            assert!(!is_blank(&s, false), "case {i}");
        }
        let mut spaces = blank.clone();
        spaces.draft = " \n".into();
        assert!(is_blank(&spaces, false));
    }

    #[test]
    fn reusable_empty_session_skips_used_and_archived() {
        let s1 = session_at(0, 0, true);
        let s2 = session_at(1, 1, false);
        let s3 = session_at(2, 0, false);
        let s4 = session_at(3, 0, false);
        let (id3, id4) = (s3.id.clone(), s4.id.clone());
        let mut w = new_worktree("/r".into(), true);
        w.sessions = vec![s4, s3, s2, s1];
        assert_eq!(reusable_empty_session(&w, |id| *id == id3), Some(id4));
    }

    #[test]
    fn projects_move_to_the_gap_they_are_dropped_in() {
        let order = |from: usize, gap: usize| {
            let mut c = Config::default();
            for name in ["a", "b", "c", "d"] {
                let path = format!("/r/{name}");
                apply_open_path(&mut c, &res(&path, &path, true), eq);
            }
            let id = c.projects[from].id.clone();
            let moved = move_project(&mut c, &id, gap);
            let names: String = c.projects.iter().map(|p| p.name.as_str()).collect();
            (moved, names)
        };
        assert_eq!(order(2, 0), (true, "cabd".into()));
        assert_eq!(order(2, 1), (true, "acbd".into()));
        assert_eq!(order(1, 3), (true, "acbd".into()));
        assert_eq!(order(0, 4), (true, "bcda".into()));
        assert_eq!(order(0, 99), (true, "bcda".into()));
        assert_eq!(order(1, 1), (false, "abcd".into()), "the gap above itself");
        assert_eq!(order(1, 2), (false, "abcd".into()), "the gap below itself");
        assert!(!move_project(&mut Config::default(), &ProjectId::new(), 0));
    }

    #[test]
    fn sessions_past_the_most_recently_used_are_archived() {
        let mut w = new_worktree("/r".into(), true);
        w.sessions = (0..8).map(|i| session_at(i, 0, false)).collect();
        w.sessions.push(session_at(-100, 0, true));
        assert_eq!(sessions_to_archive(&w, |_| false), vec![], "archived ones don't count");

        w.sessions.extend((8..10).map(|i| session_at(i, 0, false)));
        // The oldest one was used last.
        w.sessions[0].updated_at = now() + chrono::Duration::seconds(60);
        let ids: Vec<SessionId> = w.sessions.iter().map(|s| s.id.clone()).collect();
        assert_eq!(sessions_to_archive(&w, |_| false), vec![ids[2].clone(), ids[1].clone()]);
        assert_eq!(sessions_to_archive(&w, |id| *id == ids[1]), vec![ids[2].clone()]);
    }

    #[test]
    fn a_pick_is_remembered_per_project_and_copied_to_new_sessions() {
        let repo = std::path::PathBuf::from("/repo");
        let other = std::path::PathBuf::from("/other");
        let mut config = Config::default();
        let mut open = |path: &std::path::Path| {
            let res = trlui_core::git::OpenPathResolution {
                main_path: path.to_path_buf(),
                matched_path: path.to_path_buf(),
                is_main: true,
            };
            let o = apply_open_path(&mut config, &res, |a, b| a == b);
            (o.project_id, o.worktree_id)
        };
        let (pid, wid) = open(&repo);
        let (pid2, wid2) = open(&other);
        let add = |config: &mut Config, pid: &ProjectId, wid: &WorktreeId| {
            let s = new_empty_session(now());
            let id = s.id.clone();
            find_worktree_mut(config, pid, wid).unwrap().sessions.push(s);
            apply_last_settings(config, pid, &id);
            id
        };
        let settings = |config: &Config, id: &SessionId| {
            config
                .projects
                .iter()
                .flat_map(|p| &p.worktrees)
                .flat_map(|w| &w.sessions)
                .find(|s| &s.id == id)
                .unwrap()
                .settings
                .clone()
        };
        let opus = SessionSettings {
            model: Some("opus".into()),
            effort: Some("low".into()),
            mode: None,
        };
        let sonnet = SessionSettings { model: Some("sonnet".into()), ..opus.clone() };

        let first = add(&mut config, &pid, &wid);
        assert_eq!(settings(&config, &first), SessionSettings::default());
        set_session_settings(&mut config, &first, opus.clone());
        let second = add(&mut config, &pid, &wid);
        assert_eq!(settings(&config, &second), opus);
        set_session_settings(&mut config, &second, sonnet.clone());
        assert_eq!(settings(&config, &first), opus, "each session keeps its own");
        let third = add(&mut config, &pid, &wid);
        assert_eq!(settings(&config, &third), sonnet);
        let elsewhere = add(&mut config, &pid2, &wid2);
        assert_eq!(settings(&config, &elsewhere), SessionSettings::default());
    }

    #[test]
    fn new_empty_session_matches_spec() {
        let t = now();
        let s = new_empty_session(t);
        assert_eq!(s.title, "New Session");
        assert!(!s.claude_session_started && !s.title_is_custom && !s.archived);
        assert_eq!(s.created_at, t);
        assert_eq!(s.updated_at, t);
    }

    #[test]
    fn remove_worktree_refuses_main() {
        let (mut c, pid, main, _, _) = sample();
        assert_eq!(
            remove_worktree(&mut c, &pid, &main),
            Err(RegistryError::MainWorktree)
        );
    }

    #[test]
    fn reconcile_selection_clears_removed() {
        let (mut c, pid, main, linked, sid) = sample();
        let view = ActiveView::Session(sid);
        let target = Some((pid.clone(), linked.clone()));
        let (v, t) = reconcile_selection(&c, &view, target.as_ref());
        assert_eq!(v, view);
        assert_eq!(t, target);
        remove_worktree(&mut c, &pid, &linked).unwrap();
        let (v, t) = reconcile_selection(&c, &view, target.as_ref());
        assert_eq!(v, ActiveView::Empty);
        assert_eq!(t, None);
        let other = Some((pid.clone(), main));
        assert_eq!(reconcile_selection(&c, &ActiveView::Empty, other.as_ref()).1, other);
    }

    #[test]
    fn normalize_project_name_rejects_blank() {
        assert_eq!(normalize_project_name("  "), None);
        assert_eq!(normalize_project_name("  Hi Bob "), Some("Hi Bob".into()));
    }

    #[test]
    fn strip_verbatim_windows_prefix() {
        assert_eq!(strip_verbatim(r"\\?\C:\dev\x".into()), PathBuf::from(r"C:\dev\x"));
        assert_eq!(strip_verbatim(r"\\?\UNC\srv\s".into()), PathBuf::from(r"\\srv\s"));
        assert_eq!(strip_verbatim("/dev/x".into()), PathBuf::from("/dev/x"));
    }

    #[test]
    fn delete_transcripts_ignores_missing_files() {
        let d = tempfile::tempdir().unwrap();
        let paths = TrluiPaths::from_base(d.path().to_path_buf());
        std::fs::create_dir_all(paths.sessions_dir()).unwrap();
        let (a, b) = (SessionId::new(), SessionId::new());
        std::fs::write(paths.session_transcript_path(&a), b"{}").unwrap();
        let warnings = delete_transcripts(&paths, &[a.clone(), b]);
        assert!(warnings.is_empty());
        assert!(!paths.session_transcript_path(&a).exists());
    }

    fn health_fixture() -> (Project, WorktreeId, WorktreeId) {
        let mut c = Config::default();
        let o = apply_open_path(&mut c, &res("/r/p", "/r/p", true), eq);
        let p = &mut c.projects[0];
        let a = attach_worktree(p, "/r/p.worktrees/a".into());
        let b = attach_worktree(p, "/r/p.worktrees/b".into());
        let _ = o;
        (c.projects.remove(0), a, b)
    }

    #[test]
    fn assess_marks_project_missing_when_root_gone() {
        let (p, _, _) = health_fixture();
        let h = assess_project(&p, false, None, |_| false, eq);
        assert!(h.missing);
        assert!(h.missing_worktrees.is_empty());
    }

    #[test]
    fn assess_marks_prunable_or_unlisted_worktree_missing() {
        let (p, a, b) = health_fixture();
        let mut ra = rec("/r/p.worktrees/a");
        ra.prunable = true;
        let listing = vec![rec("/r/p"), ra];
        let h = assess_project(&p, true, Some(&listing), |_| true, eq);
        assert!(!h.missing);
        assert_eq!(h.missing_worktrees, HashSet::from([a, b]));
    }

    #[test]
    fn assess_marks_deleted_dir_missing_even_if_listed() {
        let (p, a, _) = health_fixture();
        let listing = vec![rec("/r/p"), rec("/r/p.worktrees/a"), rec("/r/p.worktrees/b")];
        let h = assess_project(
            &p,
            true,
            Some(&listing),
            |path| path != Path::new("/r/p.worktrees/a"),
            eq,
        );
        assert_eq!(h.missing_worktrees, HashSet::from([a]));
    }

    #[test]
    fn assess_without_listing_uses_existence_only() {
        let (p, _, _) = health_fixture();
        let h = assess_project(&p, true, None, |_| true, eq);
        assert_eq!(h, ProjectHealth::default());
    }
}
