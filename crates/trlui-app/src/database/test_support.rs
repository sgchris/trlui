use std::path::PathBuf;

use super::claude::{ClaudeAccess, ClaudeHost};

use trlui_core::ids::{ConnectionId, TabId};
use trlui_db::model::{ConnectionConfig, PostgresConfig, SqliteConfig, Target};

pub fn config(name: &str, target: Target) -> ConnectionConfig {
    ConnectionConfig {
        id: ConnectionId::new(),
        name: name.into(),
        tabs: Default::default(),
        target,
    }
}

/// The tab a connection opens on.
pub fn tab(config: &ConnectionConfig) -> TabId {
    config.tabs.active().clone()
}

pub fn sqlite(name: &str, path: impl Into<PathBuf>) -> ConnectionConfig {
    config(
        name,
        Target::Sqlite(SqliteConfig {
            path: path.into(),
            create_if_missing: true,
            ..Default::default()
        }),
    )
}

pub fn postgres(name: &str) -> ConnectionConfig {
    config(
        name,
        Target::Postgres(PostgresConfig {
            database: name.into(),
            ..Default::default()
        }),
    )
}

/// The stand-in `claude` of `trlui-core`, built on first use.
pub fn fake_claude() -> PathBuf {
    static BUILT: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    BUILT
        .get_or_init(|| {
            let built = std::process::Command::new(env!("CARGO"))
                .args(["build", "-p", "trlui-core", "--bin", "fake_claude"])
                .current_dir(env!("CARGO_MANIFEST_DIR"))
                .status()
                .expect("cargo runs");
            assert!(built.success(), "fake_claude didn't build");
            // Test binaries sit somewhere under `<target>/<profile>`, where bins go.
            let name = format!("fake_claude{}", std::env::consts::EXE_SUFFIX);
            let exe = std::env::current_exe().unwrap();
            exe.ancestors()
                .skip(1)
                .map(|dir| dir.join(&name))
                .find(|bin| bin.is_file())
                .expect("fake_claude is beside the tests")
        })
        .clone()
}

/// Claude as the chat sees it, with what reached the stand-in written to files.
pub struct FakeClaude {
    pub access: std::cell::RefCell<Result<ClaudeAccess, String>>,
    args: PathBuf,
    texts: PathBuf,
}

impl FakeClaude {
    pub fn new(dir: &std::path::Path) -> std::rc::Rc<Self> {
        let (args, texts) = (dir.join("claude-args"), dir.join("claude-texts"));
        let mut env: trlui_core::env::EnvMap = std::env::vars().collect();
        env.insert("FAKE_CLAUDE_ARGS_FILE".into(), args.display().to_string());
        env.insert("FAKE_CLAUDE_TEXTS".into(), texts.display().to_string());
        let claude_path = fake_claude();
        let access = ClaudeAccess {
            check: trlui_core::env::ToolCheck::Ok {
                path: claude_path.clone(),
                version: trlui_core::env::MIN_CLAUDE,
            },
            claude_path,
            env,
            idle_minutes: 30,
        };
        std::rc::Rc::new(Self {
            access: std::cell::RefCell::new(Ok(access)),
            args,
            texts,
        })
    }

    /// The arguments of each process started.
    pub fn started(&self) -> Vec<String> {
        lines(&self.args)
    }

    /// The prompts received, in order.
    pub fn received(&self) -> Vec<String> {
        lines(&self.texts)
            .iter()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }
}

fn lines(path: &std::path::Path) -> Vec<String> {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    text.lines().map(String::from).collect()
}

impl ClaudeHost for std::rc::Rc<FakeClaude> {
    fn access(&self, _: &gpui::App) -> Result<ClaudeAccess, String> {
        self.access.borrow().clone()
    }
    fn models(&self, _: &gpui::App) -> Vec<trlui_core::claude::ModelInfo> {
        Vec::new()
    }
    fn load_models(&self, _: &mut gpui::App) {}
    fn observe(&self, _: Box<dyn Fn(&mut gpui::App)>, _: &mut gpui::App) -> gpui::Subscription {
        gpui::Subscription::new(|| {})
    }
}
