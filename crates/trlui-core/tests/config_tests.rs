use chrono::Utc;
use trlui_core::TrluiPaths;
use trlui_core::config::*;
use trlui_core::ids::*;

fn paths() -> (tempfile::TempDir, TrluiPaths) {
    let t = tempfile::tempdir().unwrap();
    let p = TrluiPaths::from_base(t.path().join(".trlui"));
    (t, p)
}

fn sample() -> Config {
    let now = Utc::now();
    let mut c = Config::default();
    c.ui.window_bounds = Some(WindowBounds { x: 1, y: 2, width: 1280, height: 820 });
    c.defaults.branch_user_prefix = Some("greg".into());
    c.defaults.permission_mode = PermissionMode::AcceptEdits;
    c.projects.push(Project {
        last_settings: Default::default(),
        id: ProjectId::new(),
        name: "p".into(),
        root_path: "/r".into(),
        base_remote: None,
        default_branch: None,
        worktrees: vec![Worktree {
            id: WorktreeId::new(),
            path: "/r".into(),
            is_main: true,
            created_by_trlui: false,
            owns_branch: false,
            show_archived: false,
            collapsed: true,
            sessions: vec![Session {
                settings: Default::default(),
                id: SessionId::new(),
                claude_session_id: ClaudeSessionId::new(),
                claude_session_started: true,
                title: "t".into(),
                title_is_custom: false,
                archived: false,
                created_at: now,
                updated_at: now,
                stats: SessionStats { turns: 3, last_model: Some("m".into()), ..Default::default() },
                draft: "half typed".into(),
            }],
        }],
    });
    c
}

#[test]
fn configs_without_drafts_or_workspace_still_load() {
    let (_t, p) = paths();
    let mut json = serde_json::to_value(Config::default()).unwrap();
    json.as_object_mut().unwrap().remove("workspace");
    std::fs::create_dir_all(p.config_path().parent().unwrap()).unwrap();
    std::fs::write(p.config_path(), json.to_string()).unwrap();
    match ConfigStore::load(&p).unwrap() {
        LoadOutcome::Loaded(c) => assert_eq!(c.workspace, Default::default()),
        _ => panic!("expected Loaded"),
    }
}

#[test]
fn worktrees_without_a_fold_state_are_unfolded() {
    let mut json = serde_json::to_value(sample()).unwrap();
    let worktree = json["projects"][0]["worktrees"][0].as_object_mut().unwrap();
    assert_eq!(worktree.remove("collapsed"), Some(true.into()));
    let c: Config = serde_json::from_value(json).unwrap();
    assert!(!c.projects[0].worktrees[0].collapsed);
}

#[test]
fn workspace_round_trips() {
    let (_t, p) = paths();
    let (project, worktree) = (ProjectId::new(), WorktreeId::new());
    let workspace = WorkspaceState {
        selected: Some(SavedSelection::Terminal(0)),
        target: Some((project.clone(), worktree.clone())),
        collapsed: vec![project.clone()],
        terminals: vec![SavedTerminal {
            project,
            worktree,
            title: "cmd (1)".into(),
            index: 1,
            cwd: "/r/sub".into(),
        }],
    };
    let c = Config { workspace, ..Config::default() };
    ConfigStore::save_atomic(&p, &c).unwrap();
    match ConfigStore::load(&p).unwrap() {
        LoadOutcome::Loaded(back) => assert_eq!(back, c),
        _ => panic!("expected Loaded"),
    }
}

#[test]
fn defaults_match_spec() {
    let c = Config::default();
    assert_eq!(c.version, 1);
    assert_eq!(c.ui.sidebar_width, 280.0);
    assert!(c.ui.sidebar_visible);
    assert_eq!(c.ui.composer_height, 96.0);
    assert!(c.ui.window_bounds.is_none());
    assert!(!c.ui.show_cost_estimate);
    assert_eq!(c.defaults.permission_mode, PermissionMode::BypassPermissions);
    assert_eq!(c.defaults.claude_idle_timeout_minutes, 30);
    assert!(c.defaults.claude_path.is_none() && c.defaults.git_path.is_none());
}

#[test]
fn missing_file_loads_default() {
    let (_t, p) = paths();
    match ConfigStore::load(&p).unwrap() {
        LoadOutcome::Loaded(c) => assert_eq!(c, Config::default()),
        _ => panic!("expected Loaded"),
    }
}

#[test]
fn v1_roundtrip() {
    let (_t, p) = paths();
    let c = sample();
    ConfigStore::save_atomic(&p, &c).unwrap();
    assert!(!p.base().join("config.json.tmp").exists());
    match ConfigStore::load(&p).unwrap() {
        LoadOutcome::Loaded(back) => assert_eq!(back, c),
        _ => panic!("expected Loaded"),
    }
    let text = std::fs::read_to_string(p.config_path()).unwrap();
    assert!(text.contains("\"bypassPermissions\"") || text.contains("\"acceptEdits\""));
    assert!(!text.contains("\"status\"") && !text.contains("\"branch\""));
}

#[test]
fn missing_optional_fields_tolerated() {
    let (_t, p) = paths();
    std::fs::create_dir_all(p.base()).unwrap();
    std::fs::write(p.config_path(), r#"{"version":1,"ui":{"sidebar_width":300.0}}"#).unwrap();
    match ConfigStore::load(&p).unwrap() {
        LoadOutcome::Loaded(c) => {
            assert_eq!(c.ui.sidebar_width, 300.0);
            assert_eq!(c.ui.composer_height, 96.0);
            assert!(c.projects.is_empty());
        }
        _ => panic!("expected Loaded"),
    }
}

#[test]
fn newer_version_refused_and_untouched() {
    let (_t, p) = paths();
    std::fs::create_dir_all(p.base()).unwrap();
    let body = r#"{"version":2,"future":{"x":1}}"#;
    std::fs::write(p.config_path(), body).unwrap();
    match ConfigStore::load(&p) {
        Err(ConfigLoadError::UnsupportedVersion { found: 2, supported: 1 }) => {}
        other => panic!("unexpected: {other:?}"),
    }
    assert_eq!(std::fs::read_to_string(p.config_path()).unwrap(), body);
    let entries: Vec<_> = std::fs::read_dir(p.base()).unwrap().collect();
    assert_eq!(entries.len(), 1);
    // Saving a non-v1 config is refused too.
    let c = Config { version: 2, ..Default::default() };
    assert!(ConfigStore::save_atomic(&p, &c).is_err());
    assert_eq!(std::fs::read_to_string(p.config_path()).unwrap(), body);
}

#[test]
fn corrupt_file_renamed() {
    let (_t, p) = paths();
    std::fs::create_dir_all(p.base()).unwrap();
    std::fs::write(p.config_path(), "{ not json").unwrap();
    match ConfigStore::load(&p).unwrap() {
        LoadOutcome::RecoveredFromCorruption { config, backup_path } => {
            assert_eq!(config, Config::default());
            let name = backup_path.file_name().unwrap().to_string_lossy().into_owned();
            assert!(name.starts_with("config.json.corrupt-"), "{name}");
            let ts = name.trim_start_matches("config.json.corrupt-");
            assert_eq!(ts.len(), 16);
            assert!(ts.ends_with('Z') && ts.as_bytes()[8] == b'T');
            assert_eq!(std::fs::read_to_string(&backup_path).unwrap(), "{ not json");
            assert!(!p.config_path().exists());
        }
        _ => panic!("expected recovery"),
    }
}

#[test]
fn schema_mismatch_is_corrupt() {
    let (_t, p) = paths();
    std::fs::create_dir_all(p.base()).unwrap();
    std::fs::write(p.config_path(), r#"{"version":1,"projects":"nope"}"#).unwrap();
    assert!(matches!(
        ConfigStore::load(&p).unwrap(),
        LoadOutcome::RecoveredFromCorruption { .. }
    ));
}

#[test]
fn save_overwrites_atomically() {
    let (_t, p) = paths();
    ConfigStore::save_atomic(&p, &Config::default()).unwrap();
    let mut c2 = Config::default();
    c2.ui.sidebar_width = 333.0;
    ConfigStore::save_atomic(&p, &c2).unwrap();
    match ConfigStore::load(&p).unwrap() {
        LoadOutcome::Loaded(c) => assert_eq!(c.ui.sidebar_width, 333.0),
        _ => panic!(),
    }
    assert!(!p.base().join("config.json.tmp").exists());
}

#[test]
fn session_settings_round_trip_and_default_to_none() {
    use trlui_core::config::{Session, SessionMode, SessionSettings};
    let old = r#"{"id":"sess_01J00000000000000000000000","claude_session_id":"d8f3a1c0-5b2e-4c1a-9f0e-2a7b6c3d4e5f",
        "created_at":"2026-12-22T15:00:00Z","updated_at":"2026-12-22T15:00:00Z"}"#;
    let mut s: Session = serde_json::from_str(old).unwrap();
    assert_eq!(s.settings, SessionSettings::default());
    s.settings = SessionSettings {
        model: Some("opus".into()),
        effort: Some("low".into()),
        mode: Some(SessionMode::Plan),
    };
    let json = serde_json::to_value(&s).unwrap();
    assert_eq!(json["settings"], serde_json::json!({"model":"opus","effort":"low","mode":"plan"}));
    assert_eq!(serde_json::from_value::<Session>(json).unwrap(), s);
}

#[test]
fn session_mode_maps_to_cli_mode() {
    use trlui_core::config::{DefaultsConfig, SessionMode};
    let mut d = DefaultsConfig::default();
    assert_eq!(d.cli_mode(None), PermissionMode::BypassPermissions);
    assert_eq!(d.cli_mode(Some(SessionMode::Auto)), PermissionMode::BypassPermissions);
    assert_eq!(d.cli_mode(Some(SessionMode::Plan)), PermissionMode::Plan);
    assert_eq!(d.session_mode(None), SessionMode::Auto);

    d.permission_mode = PermissionMode::AcceptEdits;
    assert_eq!(d.cli_mode(Some(SessionMode::Auto)), PermissionMode::AcceptEdits);

    d.permission_mode = PermissionMode::Plan;
    assert_eq!(d.cli_mode(None), PermissionMode::Plan);
    assert_eq!(d.session_mode(None), SessionMode::Plan);
    assert_eq!(d.cli_mode(Some(SessionMode::Auto)), PermissionMode::BypassPermissions);
}

#[test]
fn active_tab_defaults_and_round_trips() {
    use trlui_core::config::Config;
    let old: Config = serde_json::from_str(r#"{"version":1,"ui":{}}"#).unwrap();
    assert_eq!(old.ui.active_tab, "sessions");
    let mut c = old;
    c.ui.active_tab = "database".into();
    let back: Config = serde_json::from_str(&serde_json::to_string(&c).unwrap()).unwrap();
    assert_eq!(back.ui.active_tab, "database");
}
