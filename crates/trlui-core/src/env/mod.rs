//! Login environment resolution and tool discovery/version checks.

pub mod versions;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use smol::process::{Command, Stdio};

use crate::config::DefaultsConfig;
pub use versions::{MIN_CLAUDE, MIN_GIT, Version};

pub type EnvMap = HashMap<String, String>;

pub const ENV_MARKER: &[u8] = b"\0__TRLUI_ENV__\0";
const PROBE_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolCheck {
    Ok { path: PathBuf, version: Version },
    Missing,
    TooOld {
        path: PathBuf,
        found: Version,
        minimum: Version,
    },
}

#[derive(Debug, Clone)]
pub struct ToolchainStatus {
    pub env: EnvMap,
    pub git: ToolCheck,
    pub claude: ToolCheck,
}

/// Shell for the login probe: `$SHELL`, then the passwd entry, then a default.
pub fn resolve_shell(env: &EnvMap) -> PathBuf {
    if let Some(s) = env.get("SHELL").filter(|s| !s.is_empty()) {
        return PathBuf::from(s);
    }
    #[cfg(unix)]
    if let Ok(Some(user)) = nix::unistd::User::from_uid(nix::unistd::Uid::current()) {
        let shell = user.shell;
        if !shell.as_os_str().is_empty() {
            return shell;
        }
    }
    if cfg!(target_os = "macos") {
        PathBuf::from("/bin/zsh")
    } else {
        PathBuf::from("/bin/sh")
    }
}

/// Parse `env -0` output that follows the marker. Noise before the marker
/// (login banners, rc-file output) is ignored. Returns `None` if no marker.
pub fn parse_env_output(stdout: &[u8]) -> Option<EnvMap> {
    let pos = stdout
        .windows(ENV_MARKER.len())
        .position(|w| w == ENV_MARKER)?;
    let rest = &stdout[pos + ENV_MARKER.len()..];
    let mut map = EnvMap::new();
    for entry in rest.split(|b| *b == 0) {
        if entry.is_empty() {
            continue;
        }
        let s = String::from_utf8_lossy(entry);
        if let Some((k, v)) = s.split_once('=')
            && !k.is_empty()
        {
            map.insert(k.to_string(), v.to_string());
        }
    }
    Some(map)
}

fn path_key(env: &EnvMap) -> Option<String> {
    env.keys().find(|k| k.eq_ignore_ascii_case("PATH")).cloned()
}

/// Process environment with Homebrew and `~/.local/bin` prepended to `PATH`.
pub fn fallback_env(process_env: EnvMap, home: Option<&Path>) -> EnvMap {
    let mut env = process_env;
    let mut prefix: Vec<PathBuf> = vec![
        PathBuf::from("/opt/homebrew/bin"),
        PathBuf::from("/usr/local/bin"),
    ];
    if let Some(h) = home {
        prefix.push(h.join(".local/bin"));
    }
    let key = path_key(&env).unwrap_or_else(|| "PATH".to_string());
    let existing = env.get(&key).cloned().unwrap_or_default();
    let mut parts: Vec<PathBuf> = prefix;
    parts.extend(std::env::split_paths(&existing));
    if let Ok(joined) = std::env::join_paths(parts) {
        env.insert(key, joined.to_string_lossy().into_owned());
    }
    env
}

fn process_env() -> EnvMap {
    std::env::vars().collect()
}

async fn run_with_timeout(
    mut cmd: Command,
    timeout: Duration,
) -> Option<std::process::Output> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let child = cmd.spawn().ok()?;
    smol::future::or(async { child.output().await.ok() }, async {
        smol::Timer::after(timeout).await;
        None
    })
    .await
}

/// Resolve the user's login environment (see Spec §3.3).
pub async fn resolve_login_env() -> EnvMap {
    resolve_login_env_with(Duration::from_secs(10)).await
}

pub async fn resolve_login_env_with(timeout: Duration) -> EnvMap {
    let base = process_env();
    if cfg!(windows) {
        return base;
    }
    let home = dirs::home_dir();
    let shell = resolve_shell(&base);
    let mut cmd = Command::new(&shell);
    cmd.args([
        "-l",
        "-i",
        "-c",
        r#"printf "\0__TRLUI_ENV__\0"; env -0"#,
    ]);
    match run_with_timeout(cmd, timeout).await {
        Some(out) if out.status.success() => {
            if let Some(env) = parse_env_output(&out.stdout) {
                return env;
            }
            tracing::warn!("login shell output had no env marker; using fallback env");
        }
        Some(out) => tracing::warn!("login shell exited with {}; using fallback env", out.status),
        None => tracing::warn!("login shell failed or timed out; using fallback env"),
    }
    fallback_env(base, home.as_deref())
}

/// Find a binary: explicit override first, else on the resolved `PATH`.
pub fn find_binary(name: &str, override_path: Option<&Path>, env: &EnvMap) -> Option<PathBuf> {
    if let Some(p) = override_path {
        return p.exists().then(|| p.to_path_buf());
    }
    let path = path_key(env).and_then(|k| env.get(&k).cloned())?;
    let cwd = std::env::current_dir().ok()?;
    which::which_in(name, Some(path), cwd).ok()
}

async fn probe_version(path: &Path, env: &EnvMap) -> Option<String> {
    let mut cmd = Command::new(path);
    cmd.arg("--version").env_clear().envs(env);
    let out = run_with_timeout(cmd, PROBE_TIMEOUT).await?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

fn judge(path: PathBuf, parsed: Option<Version>, minimum: Version) -> ToolCheck {
    match parsed {
        None => ToolCheck::Missing,
        Some(v) if v < minimum => ToolCheck::TooOld {
            path,
            found: v,
            minimum,
        },
        Some(v) => ToolCheck::Ok { path, version: v },
    }
}

/// Classify a tool given its `--version` output (pure; used by tests).
pub fn check_git_output(path: PathBuf, output: &str) -> ToolCheck {
    judge(path, versions::parse_git_version(output), MIN_GIT)
}

pub fn check_claude_output(path: PathBuf, output: &str) -> ToolCheck {
    judge(path, versions::parse_claude_version(output), MIN_CLAUDE)
}

pub async fn check_toolchain(env: EnvMap, defaults: &DefaultsConfig) -> ToolchainStatus {
    let git = match find_binary("git", defaults.git_path.as_deref(), &env) {
        None => ToolCheck::Missing,
        Some(p) => match probe_version(&p, &env).await {
            Some(out) => check_git_output(p, &out),
            None => ToolCheck::Missing,
        },
    };
    let claude = match find_binary("claude", defaults.claude_path.as_deref(), &env) {
        None => ToolCheck::Missing,
        Some(p) => match probe_version(&p, &env).await {
            Some(out) => check_claude_output(p, &out),
            None => ToolCheck::Missing,
        },
    };
    ToolchainStatus { env, git, claude }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marker_extraction_ignores_noise() {
        let mut out = b"Welcome banner\nmotd\n".to_vec();
        out.extend_from_slice(ENV_MARKER);
        out.extend_from_slice(b"PATH=/a:/b\0FOO=bar=baz\0EMPTY=\0");
        let env = parse_env_output(&out).unwrap();
        assert_eq!(env["PATH"], "/a:/b");
        assert_eq!(env["FOO"], "bar=baz");
        assert_eq!(env["EMPTY"], "");
        assert!(parse_env_output(b"no marker here").is_none());
    }

    #[test]
    fn fallback_prepends_path() {
        let mut base = EnvMap::new();
        base.insert("PATH".into(), "/usr/bin".into());
        let env = fallback_env(base, Some(Path::new("/home/u")));
        let parts: Vec<PathBuf> = std::env::split_paths(&env["PATH"]).collect();
        assert_eq!(parts[0], PathBuf::from("/opt/homebrew/bin"));
        assert_eq!(parts[1], PathBuf::from("/usr/local/bin"));
        assert_eq!(parts[2], Path::new("/home/u").join(".local/bin"));
        assert_eq!(parts[3], PathBuf::from("/usr/bin"));
    }

    #[test]
    fn shell_resolution_prefers_env() {
        let mut env = EnvMap::new();
        env.insert("SHELL".into(), "/bin/fish".into());
        assert_eq!(resolve_shell(&env), PathBuf::from("/bin/fish"));
    }

    #[test]
    fn version_boundaries() {
        let p = PathBuf::from("git");
        assert!(matches!(
            check_git_output(p.clone(), "git version 2.35.9"),
            ToolCheck::TooOld { .. }
        ));
        assert!(matches!(
            check_git_output(p.clone(), "git version 2.36.0"),
            ToolCheck::Ok { .. }
        ));
        let c = PathBuf::from("claude");
        assert!(matches!(
            check_claude_output(c.clone(), "2.1.351 (Claude Code)"),
            ToolCheck::TooOld { .. }
        ));
        assert!(matches!(
            check_claude_output(c.clone(), "2.1.352 (Claude Code)"),
            ToolCheck::Ok { .. }
        ));
        assert_eq!(check_claude_output(c, "garbage"), ToolCheck::Missing);
    }

    #[test]
    fn find_binary_honors_override() {
        let env = EnvMap::new();
        assert!(find_binary("git", Some(Path::new("/definitely/not/here")), &env).is_none());
    }

    #[cfg(unix)]
    #[test]
    fn login_env_with_fake_shell() {
        use std::os::unix::fs::PermissionsExt;
        let t = tempfile::tempdir().unwrap();
        let sh = t.path().join("fakeshell");
        std::fs::write(
            &sh,
            "#!/bin/sh\necho banner noise\nshift 3\neval \"$1\"\n",
        )
        .unwrap();
        std::fs::set_permissions(&sh, std::fs::Permissions::from_mode(0o755)).unwrap();
        let out = smol::block_on(async {
            let mut cmd = Command::new(&sh);
            cmd.args(["-l", "-i", "-c", r#"printf "\0__TRLUI_ENV__\0"; env -0"#]);
            run_with_timeout(cmd, Duration::from_secs(10)).await
        })
        .unwrap();
        let env = parse_env_output(&out.stdout).unwrap();
        assert!(env.contains_key("PATH"));
    }
}
