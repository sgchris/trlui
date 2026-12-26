//! Integration tests against real `git` and local bare remotes (offline).

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use tempfile::TempDir;
use trlui_core::config::{DefaultsConfig, Project, Worktree};
use trlui_core::env::EnvMap;
use trlui_core::git::*;
use trlui_core::ids::{ProjectId, WorktreeId};
use trlui_core::paths::is_strict_descendant;

struct Sandbox {
    tmp: TempDir,
    env: EnvMap,
    git: PathBuf,
}

impl Sandbox {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let empty_cfg = tmp.path().join("empty.gitconfig");
        std::fs::write(&empty_cfg, "").unwrap();
        let mut env: EnvMap = std::env::vars().collect();
        env.insert("GIT_CONFIG_GLOBAL".into(), empty_cfg.display().to_string());
        env.insert("GIT_CONFIG_NOSYSTEM".into(), "1".into());
        env.insert("GIT_TERMINAL_PROMPT".into(), "0".into());
        let git = which::which("git").expect("git on PATH");
        Self { tmp, env, git }
    }

    fn engine(&self) -> GitEngine {
        GitEngine::new(self.git.clone(), self.env.clone())
    }

    fn dir(&self, name: &str) -> PathBuf {
        self.tmp.path().join(name)
    }

    fn git(&self, dir: &Path, args: &[&str]) -> String {
        let out = Command::new(&self.git)
            .arg("-C")
            .arg(dir)
            .args(args)
            .env_clear()
            .envs(&self.env)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    fn git_fails(&self, dir: &Path, args: &[&str]) -> bool {
        !Command::new(&self.git)
            .arg("-C")
            .arg(dir)
            .args(args)
            .env_clear()
            .envs(&self.env)
            .output()
            .unwrap()
            .status
            .success()
    }

    /// Repo with one commit on `branch`.
    fn repo(&self, name: &str, branch: &str) -> PathBuf {
        let p = self.dir(name);
        std::fs::create_dir_all(&p).unwrap();
        self.git(&p, &["init", "-q", "-b", branch]);
        self.git(&p, &["config", "user.name", "Test User"]);
        self.git(&p, &["config", "user.email", "t@example.com"]);
        self.commit(&p, "README", "hello");
        p
    }

    fn commit(&self, repo: &Path, file: &str, content: &str) {
        std::fs::write(repo.join(file), content).unwrap();
        self.git(repo, &["add", "."]);
        self.git(repo, &["commit", "-q", "-m", &format!("add {file}")]);
    }

    /// Bare remote named `name.git` whose HEAD is `branch`, seeded from `repo`.
    fn bare_remote(&self, name: &str, repo: &Path, branch: &str) -> PathBuf {
        let p = self.dir(&format!("{name}.git"));
        self.git(self.tmp.path(), &["init", "-q", "--bare", "-b", branch, p.to_str().unwrap()]);
        self.git(repo, &["push", "-q", p.to_str().unwrap(), &format!("{branch}:{branch}")]);
        p
    }

    /// Clone of a fresh bare remote (origin/HEAD set).
    fn cloned(&self, name: &str, branch: &str) -> (PathBuf, PathBuf) {
        let seed = self.repo(&format!("{name}-seed"), branch);
        let remote = self.bare_remote(name, &seed, branch);
        let clone = self.dir(&format!("{name}-clone"));
        self.git(
            self.tmp.path(),
            &["clone", "-q", remote.to_str().unwrap(), clone.to_str().unwrap()],
        );
        self.git(&clone, &["config", "user.name", "Test User"]);
        self.git(&clone, &["config", "user.email", "t@example.com"]);
        (clone, remote)
    }
}

fn run<F: std::future::Future>(f: F) -> F::Output {
    smol::block_on(f)
}

fn project(root: &Path) -> Project {
    Project {
        last_settings: Default::default(),
        id: ProjectId::new(),
        name: "p".into(),
        root_path: root.to_path_buf(),
        base_remote: None,
        default_branch: None,
        worktrees: vec![],
    }
}

fn wt_entry(path: &Path, created: bool, owns: bool) -> Worktree {
    Worktree {
        id: WorktreeId::new(),
        path: path.to_path_buf(),
        is_main: false,
        created_by_trlui: created,
        owns_branch: owns,
        show_archived: false,
        collapsed: false,
        sessions: vec![],
    }
}

fn same(a: &Path, b: &Path) -> bool {
    same_file::is_same_file(a, b).unwrap()
}

fn file_url(p: &Path) -> String {
    let s = p.display().to_string().replace('\\', "/");
    if s.starts_with('/') {
        format!("file://{s}")
    } else {
        format!("file:///{s}")
    }
}

// ---------- runner ----------

#[test]
fn runner_reports_stderr_verbatim_and_times_out_and_cancels() {
    let sb = Sandbox::new();
    let repo = sb.repo("r", "main");
    let e = sb.engine();

    let err = run(e
        .runner()
        .exec(args_of(&["-C", repo.to_str().unwrap(), "rev-parse", "--verify", "nope"]), CmdKind::Local, None))
    .unwrap_err();
    match err {
        GitError::Failed { stderr, code, .. } => {
            assert!(!stderr.is_empty());
            assert_eq!(code, Some(128));
        }
        other => panic!("{other:?}"),
    }

    // Slow command via a shell alias.
    let slow = args_of(&["-c", "alias.slow=!sleep 10", "slow"]);
    let fast = GitRunner::new(sb.git.clone(), sb.env.clone())
        .with_timeouts(Duration::from_millis(300), Duration::from_millis(300));
    let t = Instant::now();
    let err = run(fast.probe(slow.clone(), CmdKind::Local, None)).unwrap_err();
    assert!(matches!(err, GitError::Timeout { .. }), "{err:?}");
    assert!(t.elapsed() < Duration::from_secs(5));

    let (handle, token) = cancel_pair();
    let t = Instant::now();
    let (res, _) = run(smol::future::zip(
        e.runner().probe(slow, CmdKind::Local, Some(&token)),
        async {
            smol::Timer::after(Duration::from_millis(300)).await;
            handle.cancel();
        },
    ));
    assert!(matches!(res, Err(GitError::Cancelled)), "{res:?}");
    assert!(t.elapsed() < Duration::from_secs(5));
}

fn args_of(a: &[&str]) -> Vec<std::ffi::OsString> {
    a.iter().map(Into::into).collect()
}

// ---------- OpenPath ----------

#[test]
fn open_path_root_subdir_and_linked_worktree() {
    let sb = Sandbox::new();
    let repo = sb.repo("proj", "main");
    std::fs::create_dir_all(repo.join("a/b")).unwrap();
    let linked = sb.dir("proj.worktrees").join("feat");
    sb.git(&repo, &["worktree", "add", "-q", "-b", "feat", linked.to_str().unwrap()]);
    let e = sb.engine();

    let r = run(e.resolve_open_path(&repo)).unwrap();
    assert!(r.is_main && same(&r.main_path, &repo) && same(&r.matched_path, &repo));

    let r = run(e.resolve_open_path(&repo.join("a/b"))).unwrap();
    assert!(r.is_main && same(&r.matched_path, &repo));

    let r = run(e.resolve_open_path(&linked.join("."))).unwrap();
    assert!(!r.is_main);
    assert!(same(&r.main_path, &repo));
    assert!(same(&r.matched_path, &linked));
}

#[test]
fn open_path_symlink_alias() {
    let sb = Sandbox::new();
    let repo = sb.repo("proj", "main");
    let alias = sb.dir("alias");
    #[cfg(unix)]
    let ok = std::os::unix::fs::symlink(&repo, &alias).is_ok();
    #[cfg(windows)]
    let ok = std::os::windows::fs::symlink_dir(&repo, &alias).is_ok();
    if !ok {
        eprintln!("skipping: cannot create symlinks");
        return;
    }
    let r = run(sb.engine().resolve_open_path(&alias)).unwrap();
    assert!(r.is_main && same(&r.main_path, &repo));
}

#[test]
fn open_path_errors() {
    let sb = Sandbox::new();
    let plain = sb.dir("plain");
    std::fs::create_dir_all(&plain).unwrap();
    let e = sb.engine();
    let err = run(e.resolve_open_path(&plain)).unwrap_err();
    assert!(matches!(err, OpenPathError::NotInWorkTree { .. }), "{err:?}");
    assert!(err.to_string().ends_with("is not inside a Git working tree"));

    // Bare repo itself: not a work tree.
    let seed = sb.repo("seed", "main");
    let bare = sb.bare_remote("bare", &seed, "main");
    assert!(run(e.resolve_open_path(&bare)).is_err());

    // Linked worktree of a bare repo: first record is bare.
    let wt = sb.dir("bare-wt");
    sb.git(&bare, &["worktree", "add", "-q", wt.to_str().unwrap(), "main"]);
    let err = run(e.resolve_open_path(&wt)).unwrap_err();
    assert!(matches!(err, OpenPathError::BareRepository), "{err:?}");
    assert_eq!(err.to_string(), "Bare repositories are not supported");
}

// ---------- branch / prefix / remote / default branch ----------

#[test]
fn live_branch_and_head_path() {
    let sb = Sandbox::new();
    let repo = sb.repo("r", "main");
    let e = sb.engine();
    assert_eq!(run(e.read_live_branch(&repo)).unwrap(), LiveBranch::Branch("main".into()));
    let head = run(e.resolve_head_file_path(&repo)).unwrap();
    assert!(head.is_absolute() && head.ends_with("HEAD"));
    assert!(head.exists());

    sb.git(&repo, &["checkout", "-q", "--detach"]);
    match run(e.read_live_branch(&repo)).unwrap() {
        LiveBranch::Detached(sha) => assert!(sha.len() >= 4),
        other => panic!("{other:?}"),
    }
}

#[test]
fn user_prefix_precedence() {
    let sb = Sandbox::new();
    let repo = sb.repo("r", "main");
    sb.git(&repo, &["config", "user.name", "Grégory Chris"]);
    let e = sb.engine();
    let mut d = DefaultsConfig::default();
    assert_eq!(run(e.resolve_user_prefix(&d, &repo)), "gregory-chris");

    d.branch_user_prefix = Some("Boss Man".into());
    assert_eq!(run(e.resolve_user_prefix(&d, &repo)), "boss-man");

    // Punctuation-only config falls through.
    d.branch_user_prefix = Some("!!!".into());
    assert_eq!(run(e.resolve_user_prefix(&d, &repo)), "gregory-chris");

    // No user.name: env var, then literal.
    sb.git(&repo, &["config", "--unset", "user.name"]);
    d.branch_user_prefix = None;
    let key = if cfg!(windows) { "USERNAME" } else { "USER" };
    let mut env = sb.env.clone();
    env.retain(|k, _| !k.eq_ignore_ascii_case(key));
    env.insert(key.into(), "Env User".into());
    let e2 = GitEngine::new(sb.git.clone(), env.clone());
    assert_eq!(run(e2.resolve_user_prefix(&d, &repo)), "env-user");
    env.retain(|k, _| !k.eq_ignore_ascii_case(key));
    let e3 = GitEngine::new(sb.git.clone(), env);
    assert_eq!(run(e3.resolve_user_prefix(&d, &repo)), "user");
}

#[test]
fn base_remote_resolution() {
    let sb = Sandbox::new();
    let repo = sb.repo("r", "main");
    let e = sb.engine();
    let mut p = project(&repo);
    assert_eq!(run(e.resolve_base_remote(&p)).unwrap(), None);

    sb.git(&repo, &["remote", "add", "up", "/x/up"]);
    assert_eq!(run(e.resolve_base_remote(&p)).unwrap().as_deref(), Some("up"));

    sb.git(&repo, &["remote", "add", "fork", "/x/fork"]);
    assert_eq!(run(e.resolve_base_remote(&p)).unwrap(), None);

    sb.git(&repo, &["remote", "add", "origin", "/x/origin"]);
    assert_eq!(run(e.resolve_base_remote(&p)).unwrap().as_deref(), Some("origin"));

    p.base_remote = Some("fork".into());
    assert_eq!(run(e.resolve_base_remote(&p)).unwrap().as_deref(), Some("fork"));
}

#[test]
fn default_branch_step1_override() {
    let sb = Sandbox::new();
    let repo = sb.repo("r", "main");
    let mut p = project(&repo);
    p.default_branch = Some("custom".into());
    assert_eq!(run(sb.engine().resolve_default_branch(&p, None, None)).unwrap(), "custom");
}

#[test]
fn default_branch_step2_remote_tracking_head() {
    let sb = Sandbox::new();
    let (clone, _remote) = sb.cloned("s2", "trunk");
    // Local-only names that would win later steps must not matter.
    sb.git(&clone, &["branch", "main"]);
    let p = project(&clone);
    let e = sb.engine();
    let remote = run(e.resolve_base_remote(&p)).unwrap();
    assert_eq!(remote.as_deref(), Some("origin"));
    assert_eq!(
        run(e.resolve_default_branch(&p, remote.as_deref(), None)).unwrap(),
        "trunk"
    );
}

#[test]
fn default_branch_step3_ls_remote() {
    let sb = Sandbox::new();
    let repo = sb.repo("r", "main");
    let other = sb.repo("other", "develop");
    let remote = sb.bare_remote("s3", &other, "develop");
    sb.git(&repo, &["remote", "add", "origin", &file_url(&remote)]);
    // No refs/remotes/origin/HEAD here.
    let p = project(&repo);
    assert_eq!(
        run(sb.engine().resolve_default_branch(&p, Some("origin"), None)).unwrap(),
        "develop"
    );
}

#[test]
fn default_branch_ls_remote_failure_falls_through_and_cancel_propagates() {
    let sb = Sandbox::new();
    let repo = sb.repo("r", "main");
    sb.git(&repo, &["remote", "add", "origin", &file_url(&sb.dir("missing.git"))]);
    let p = project(&repo);
    let e = sb.engine();
    assert_eq!(run(e.resolve_default_branch(&p, Some("origin"), None)).unwrap(), "main");

    let (h, t) = cancel_pair();
    h.cancel();
    assert!(matches!(
        run(e.resolve_default_branch(&p, Some("origin"), Some(&t))),
        Err(GitError::Cancelled)
    ));
}

#[test]
fn default_branch_step4_init_default_branch() {
    let sb = Sandbox::new();
    let repo = sb.repo("r", "main");
    sb.git(&repo, &["branch", "dev"]);
    let p = project(&repo);
    let e = sb.engine();

    sb.git(&repo, &["config", "init.defaultBranch", "dev"]);
    assert_eq!(run(e.resolve_default_branch(&p, None, None)).unwrap(), "dev");

    // Configured but absent locally: ignored, falls to main.
    sb.git(&repo, &["config", "init.defaultBranch", "ghost"]);
    assert_eq!(run(e.resolve_default_branch(&p, None, None)).unwrap(), "main");
}

#[test]
fn default_branch_step5_main_then_master() {
    let sb = Sandbox::new();
    let e = sb.engine();
    let master = sb.repo("m", "master");
    assert_eq!(run(e.resolve_default_branch(&project(&master), None, None)).unwrap(), "master");
    sb.git(&master, &["branch", "main"]);
    assert_eq!(run(e.resolve_default_branch(&project(&master), None, None)).unwrap(), "main");
}

#[test]
fn default_branch_step6_error() {
    let sb = Sandbox::new();
    let repo = sb.repo("r", "weird");
    let err = run(sb.engine().resolve_default_branch(&project(&repo), None, None)).unwrap_err();
    assert!(matches!(err, GitError::DefaultBranchUndetermined));
    assert_eq!(
        err.to_string(),
        "Couldn't determine the default branch. Set default_branch for this project in config.json."
    );
}

// ---------- worktree creation ----------

fn plan_req<'a>(
    plan: &'a WorktreePlan,
    remote: Option<&'a str>,
    existing: bool,
    local: bool,
) -> CreateWorktreeRequest<'a> {
    CreateWorktreeRequest {
        plan,
        default_branch: "main",
        base_remote: remote,
        use_existing_branch: existing,
        use_local_base: local,
    }
}

#[test]
fn create_worktree_with_remote_is_no_track() {
    let sb = Sandbox::new();
    let (clone, remote) = sb.cloned("c1", "main");
    let e = sb.engine();

    // New commit on the remote that only a fetch will bring in.
    let pusher = sb.dir("pusher");
    sb.git(sb.tmp.path(), &["clone", "-q", remote.to_str().unwrap(), pusher.to_str().unwrap()]);
    sb.git(&pusher, &["config", "user.name", "P"]);
    sb.git(&pusher, &["config", "user.email", "p@example.com"]);
    sb.commit(&pusher, "new.txt", "x");
    sb.git(&pusher, &["push", "-q", "origin", "main"]);

    let pre = run(e.precheck_create_worktree(&clone, "gregory-chris", "my feature")).unwrap();
    assert!(!pre.branch_exists);
    assert_eq!(pre.plan.branch_name, "gregory-chris/my-feature");
    assert!(pre.plan.worktree_path.ends_with("my-feature"));

    let created = run(e.create_worktree(&plan_req(&pre.plan, Some("origin"), false, false), None)).unwrap();
    assert!(created.created_by_trlui && created.owns_branch);
    assert!(created.path.join("new.txt").exists(), "based on fetched origin/main");
    assert!(sb.git_fails(&clone, &["config", "--get", "branch.gregory-chris/my-feature.remote"]));
    assert_eq!(
        run(e.read_live_branch(&created.path)).unwrap(),
        LiveBranch::Branch("gregory-chris/my-feature".into())
    );

    // Folder now exists.
    let err = run(e.precheck_create_worktree(&clone, "gregory-chris", "my-feature")).unwrap_err();
    assert!(matches!(err, PrecheckError::PathExists(_)), "{err:?}");
}

#[test]
fn create_worktree_local_only() {
    let sb = Sandbox::new();
    let repo = sb.repo("lo", "main");
    let e = sb.engine();
    let pre = run(e.precheck_create_worktree(&repo, "u", "f")).unwrap();
    let c = run(e.create_worktree(&plan_req(&pre.plan, None, false, false), None)).unwrap();
    assert!(c.path.exists() && c.owns_branch);

    let pre2 = run(e.precheck_create_worktree(&repo, "u", "g")).unwrap();
    let req = CreateWorktreeRequest {
        default_branch: "nope",
        ..plan_req(&pre2.plan, None, false, false)
    };
    let err = run(e.create_worktree(&req, None)).unwrap_err();
    assert!(matches!(err, CreateWorktreeError::BaseRefMissing { .. }), "{err:?}");
    assert!(!pre2.plan.worktree_path.exists());
}

#[test]
fn precheck_failures_and_existing_branch() {
    let sb = Sandbox::new();
    let repo = sb.repo("pc", "main");
    let e = sb.engine();

    let err = run(e.precheck_create_worktree(&repo, "u", "a/b")).unwrap_err();
    assert!(matches!(err, PrecheckError::InvalidName(_)));

    // A branch named like the user prefix blocks `<user>/…`.
    sb.git(&repo, &["branch", "taken"]);
    let err = run(e.precheck_create_worktree(&repo, "taken", "x")).unwrap_err();
    assert!(matches!(err, PrecheckError::UserRefConflict { .. }), "{err:?}");
    assert!(err.to_string().contains("branch_user_prefix"));

    // Invalid ref name for the branch (user part).
    let err = run(e.precheck_create_worktree(&repo, "bad@{x", "f")).unwrap_err();
    assert!(matches!(err, PrecheckError::InvalidBranchName { .. }), "{err:?}");

    // Existing branch is flagged and can be reused without ownership.
    sb.git(&repo, &["branch", "u/old"]);
    let pre = run(e.precheck_create_worktree(&repo, "u", "old")).unwrap();
    assert!(pre.branch_exists);
    let c = run(e.create_worktree(&plan_req(&pre.plan, None, true, false), None)).unwrap();
    assert!(c.created_by_trlui && !c.owns_branch);
    assert_eq!(
        run(e.read_live_branch(&c.path)).unwrap(),
        LiveBranch::Branch("u/old".into())
    );
}

#[test]
fn fetch_failure_then_local_fallback_and_cancel() {
    let sb = Sandbox::new();
    let (clone, _remote) = sb.cloned("c2", "main");
    sb.git(&clone, &["remote", "set-url", "origin", &file_url(&sb.dir("gone.git"))]);
    let e = sb.engine();
    let pre = run(e.precheck_create_worktree(&clone, "u", "f")).unwrap();

    let err = run(e.create_worktree(&plan_req(&pre.plan, Some("origin"), false, false), None)).unwrap_err();
    match err {
        CreateWorktreeError::FetchFailed { remote, stderr } => {
            assert_eq!(remote, "origin");
            assert!(!stderr.is_empty());
        }
        other => panic!("{other:?}"),
    }
    assert!(!pre.plan.worktree_path.exists());

    let (h, t) = cancel_pair();
    h.cancel();
    let err = run(e.create_worktree(&plan_req(&pre.plan, Some("origin"), false, false), Some(&t))).unwrap_err();
    assert!(matches!(err, CreateWorktreeError::Cancelled), "{err:?}");

    let c = run(e.create_worktree(&plan_req(&pre.plan, Some("origin"), false, true), None)).unwrap();
    assert!(c.path.exists());
}

// ---------- worktree deletion ----------

fn new_wt(sb: &Sandbox, main: &Path, feature: &str) -> (Worktree, WorktreePlan) {
    let e = sb.engine();
    let pre = run(e.precheck_create_worktree(main, "u", feature)).unwrap();
    let c = run(e.create_worktree(&plan_req(&pre.plan, None, false, false), None)).unwrap();
    (wt_entry(&c.path, true, true), pre.plan)
}

#[test]
fn inspect_counts_and_branch_state() {
    let sb = Sandbox::new();
    let (clone, _remote) = sb.cloned("d1", "main");
    let e = sb.engine();
    let pre = run(e.precheck_create_worktree(&clone, "u", "f")).unwrap();
    let c = run(e.create_worktree(&plan_req(&pre.plan, Some("origin"), false, false), None)).unwrap();
    let wt = wt_entry(&c.path, true, true);

    std::fs::write(c.path.join("untracked"), "1").unwrap();
    std::fs::write(c.path.join("README"), "changed").unwrap();
    let i = run(e.inspect_worktree_for_delete(&clone, &wt, Some("main"))).unwrap();
    assert_eq!(i.uncommitted_changes, 2);
    assert_eq!(i.unpushed_commits, 0);
    assert_eq!(i.branch, LiveBranch::Branch("u/f".into()));
    assert!(i.locked.is_none());
    assert_eq!(i.branch_delete, BranchDeleteState::Enabled { default_checked: true });

    // Unpushed without upstream: commits not on any remote.
    sb.git(&c.path, &["add", "."]);
    sb.git(&c.path, &["commit", "-q", "-m", "one"]);
    sb.commit(&c.path, "two", "2");
    let i = run(e.inspect_worktree_for_delete(&clone, &wt, Some("main"))).unwrap();
    assert_eq!((i.uncommitted_changes, i.unpushed_commits), (0, 2));

    // With upstream: @{u}..HEAD.
    sb.git(&c.path, &["push", "-q", "-u", "origin", "u/f"]);
    sb.commit(&c.path, "three", "3");
    let i = run(e.inspect_worktree_for_delete(&clone, &wt, Some("main"))).unwrap();
    assert_eq!(i.unpushed_commits, 1);

    // Not owned: enabled but unchecked.
    let attached = wt_entry(&c.path, false, false);
    let i = run(e.inspect_worktree_for_delete(&clone, &attached, Some("main"))).unwrap();
    assert_eq!(i.branch_delete, BranchDeleteState::Enabled { default_checked: false });
}

#[test]
fn inspect_rejects_main_and_disables_branch_delete() {
    let sb = Sandbox::new();
    let repo = sb.repo("d2", "main");
    let e = sb.engine();

    let mut main_entry = wt_entry(&repo, false, false);
    main_entry.is_main = true;
    assert!(matches!(
        run(e.inspect_worktree_for_delete(&repo, &main_entry, Some("main"))),
        Err(DeleteError::MainWorktree)
    ));
    // Even if mislabelled, the main path is refused.
    assert!(matches!(
        run(e.inspect_worktree_for_delete(&repo, &wt_entry(&repo, true, true), Some("main"))),
        Err(DeleteError::MainWorktree)
    ));

    // Branch == default branch (checked out in a second worktree via --force).
    let on_main = sb.dir("d2-onmain");
    sb.git(&repo, &["worktree", "add", "-q", "--force", on_main.to_str().unwrap(), "main"]);
    let wt = wt_entry(&on_main, true, true);
    let i = run(e.inspect_worktree_for_delete(&repo, &wt, Some("main"))).unwrap();
    assert_eq!(i.branch_delete, BranchDeleteState::DisabledDefaultBranch);
    // Different default: it is checked out in the main worktree.
    let i = run(e.inspect_worktree_for_delete(&repo, &wt, Some("zzz"))).unwrap();
    assert_eq!(i.branch_delete, BranchDeleteState::DisabledCheckedOutElsewhere);

    // Detached HEAD.
    let (wt2, _) = new_wt(&sb, &repo, "det");
    sb.git(&wt2.path, &["checkout", "-q", "--detach"]);
    let i = run(e.inspect_worktree_for_delete(&repo, &wt2, Some("main"))).unwrap();
    assert!(matches!(i.branch, LiveBranch::Detached(_)));
    assert_eq!(i.branch_delete, BranchDeleteState::DisabledDetached);
}

#[test]
fn locked_worktree_needs_double_force() {
    let sb = Sandbox::new();
    let repo = sb.repo("d3", "main");
    let e = sb.engine();
    let (wt, _) = new_wt(&sb, &repo, "locked");
    sb.git(&repo, &["worktree", "lock", "--reason", "on usb", wt.path.to_str().unwrap()]);

    let i = run(e.inspect_worktree_for_delete(&repo, &wt, Some("main"))).unwrap();
    assert_eq!(i.locked, Some(LockInfo { reason: Some("on usb".into()) }));

    let mut req = DeleteRequest {
        main_path: &repo,
        worktree_path: &wt.path,
        created_by_trlui: true,
        delete_branch: Some("u/locked"),
        default_branch: Some("main"),
        force_unlock: false,
    };
    let err = run(e.execute_worktree_delete(&req)).unwrap_err();
    assert!(matches!(err, DeleteError::Git(GitError::Failed { .. })), "{err:?}");
    assert!(wt.path.exists());
    assert!(!sb.git_fails(&repo, &["show-ref", "--verify", "--quiet", "refs/heads/u/locked"]));

    req.force_unlock = true;
    let out = run(e.execute_worktree_delete(&req)).unwrap();
    assert!(out.branch_deleted && out.warnings.is_empty(), "{out:?}");
    assert!(!wt.path.exists());
    assert!(sb.git_fails(&repo, &["show-ref", "--verify", "--quiet", "refs/heads/u/locked"]));
}

#[test]
fn delete_removes_dirty_worktree_and_branch_failure_is_a_warning() {
    let sb = Sandbox::new();
    let repo = sb.repo("d4", "main");
    let e = sb.engine();
    let (wt, _) = new_wt(&sb, &repo, "dirty");
    std::fs::write(wt.path.join("scratch"), "x").unwrap();

    let req = DeleteRequest {
        main_path: &repo,
        worktree_path: &wt.path,
        created_by_trlui: true,
        delete_branch: Some("u/does-not-exist"),
        default_branch: Some("main"),
        force_unlock: false,
    };
    let out = run(e.execute_worktree_delete(&req)).unwrap();
    assert!(!wt.path.exists());
    assert!(!out.branch_deleted);
    assert_eq!(out.warnings.len(), 1, "{out:?}");
    // Branch kept because it was not asked to be deleted.
    assert!(!sb.git_fails(&repo, &["show-ref", "--verify", "--quiet", "refs/heads/u/dirty"]));
    // Pruned: no stale entries.
    assert_eq!(run(e.list_worktrees(&repo)).unwrap().len(), 1);
}

#[test]
fn delete_refuses_default_branch_and_main_worktree() {
    let sb = Sandbox::new();
    let repo = sb.repo("d5", "main");
    let e = sb.engine();
    let on_main = sb.dir("d5-onmain");
    sb.git(&repo, &["worktree", "add", "-q", "--force", on_main.to_str().unwrap(), "main"]);
    let req = DeleteRequest {
        main_path: &repo,
        worktree_path: &on_main,
        created_by_trlui: true,
        delete_branch: Some("main"),
        default_branch: Some("main"),
        force_unlock: false,
    };
    let out = run(e.execute_worktree_delete(&req)).unwrap();
    assert!(!out.branch_deleted);
    assert_eq!(out.warnings.len(), 1);
    assert!(!sb.git_fails(&repo, &["show-ref", "--verify", "--quiet", "refs/heads/main"]));

    let req = DeleteRequest {
        worktree_path: &repo,
        ..req
    };
    assert!(matches!(
        run(e.execute_worktree_delete(&req)),
        Err(DeleteError::MainWorktree)
    ));
    assert!(repo.join(".git").exists());
}

#[test]
fn residual_cleanup_honors_ownership_and_container() {
    let sb = Sandbox::new();
    let container = sb.dir("proj.worktrees");
    let inside = container.join("leftover");
    let outside = sb.dir("elsewhere");
    for d in [&inside, &outside] {
        std::fs::create_dir_all(d.join("sub")).unwrap();
    }

    // Not created by Trlui: kept.
    assert!(remove_residual_dir(&inside, Some(&container), false).is_some());
    assert!(inside.exists());
    // Created by Trlui but outside the container: kept.
    assert!(remove_residual_dir(&outside, Some(&container), true).is_some());
    assert!(outside.exists());
    // The container itself is never a strict descendant.
    assert!(remove_residual_dir(&container, Some(&container), true).is_some());
    assert!(container.exists());
    // Traversal out of the container: kept.
    let sneaky = container.join("..").join("elsewhere");
    assert!(!is_strict_descendant(&sneaky, &container));
    assert!(remove_residual_dir(&sneaky, Some(&container), true).is_some());
    assert!(outside.exists());
    // No container known: kept.
    assert!(remove_residual_dir(&inside, None, true).is_some());
    // Created by Trlui and strictly inside: removed.
    assert!(remove_residual_dir(&inside, Some(&container), true).is_none());
    assert!(!inside.exists());
}

/// Make `wt` undeletable in the way the OS allows; the returned child works inside it.
fn block_delete(wt: &Path) -> std::process::Child {
    let sub = wt.join("held");
    std::fs::create_dir_all(&sub).unwrap();
    std::fs::write(sub.join("f"), "x").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&sub, std::fs::Permissions::from_mode(0o555)).unwrap();
    }
    #[cfg(windows)]
    let mut cmd = {
        let mut c = Command::new("ping");
        c.args(["-n", "60", "127.0.0.1"]);
        c
    };
    #[cfg(unix)]
    let mut cmd = {
        let mut c = Command::new("sleep");
        c.arg("60");
        c
    };
    cmd.current_dir(&sub)
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap()
}

#[test]
fn blocked_delete_names_the_process_and_can_be_retried() {
    let sb = Sandbox::new();
    let repo = sb.repo("d9", "main");
    let e = sb.engine();
    let (wt, _) = new_wt(&sb, &repo, "held");
    let mut child = block_delete(&wt.path);
    std::thread::sleep(Duration::from_millis(500));

    let req = DeleteRequest {
        main_path: &repo,
        worktree_path: &wt.path,
        created_by_trlui: true,
        delete_branch: None,
        default_branch: Some("main"),
        force_unlock: false,
    };
    let first = run(e.execute_worktree_delete(&req));
    let pid = child.id();
    child.kill().unwrap();
    child.wait().unwrap();
    let err = first.unwrap_err();
    let DeleteError::Blocked { holders, .. } = &err else {
        panic!("{err:?}");
    };
    assert!(holders.iter().any(|h| h.pid == pid), "{err}");
    assert!(err.to_string().contains(&format!("(PID {pid})")), "{err}");
    assert!(wt.path.exists());

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let sub = wt.path.join("held");
        std::fs::set_permissions(sub, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    // Git has already unregistered it; inspection and deletion still work.
    let i = run(e.inspect_worktree_for_delete(&repo, &wt, Some("main"))).unwrap();
    assert!(i.leftover, "{i:?}");
    assert_eq!(i.branch_delete, BranchDeleteState::DisabledDetached);
    let out = run(e.execute_worktree_delete(&req)).unwrap();
    assert!(out.warnings.is_empty(), "{out:?}");
    assert!(!wt.path.exists());
}
