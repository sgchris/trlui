//! Pure terminal decisions: naming, shell/env, exit mapping, status, grid sizing.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use trlui_core::env::EnvMap;

pub const TERM_SCROLLBACK: usize = 10_000;

/// Lowercased file stem of the shell program (`/bin/zsh` → `zsh`, `C:\..\cmd.exe` → `cmd`).
pub fn shell_name(program: &Path) -> String {
    let s = program.to_string_lossy();
    let base = s.rsplit(['/', '\\']).next().unwrap_or(&s);
    let stem = match base.rfind('.') {
        Some(i) if i > 0 => &base[..i],
        _ => base,
    };
    stem.to_lowercase()
}

/// Program and args for a new terminal shell.
pub fn shell_command(env: &EnvMap) -> (PathBuf, Vec<String>) {
    #[cfg(windows)]
    {
        let comspec = env
            .iter()
            .find(|(k, v)| k.eq_ignore_ascii_case("COMSPEC") && !v.is_empty())
            .map(|(_, v)| PathBuf::from(v))
            .unwrap_or_else(|| PathBuf::from("cmd.exe"));
        (comspec, Vec::new())
    }
    #[cfg(not(windows))]
    {
        (trlui_core::env::resolve_shell(env), vec!["-l".to_string()])
    }
}

/// `base` plus the terminal identification variables (overriding any existing).
pub fn terminal_env(base: &EnvMap) -> HashMap<String, String> {
    let mut env = base.clone();
    env.insert("TERM".into(), "xterm-256color".into());
    env.insert("COLORTERM".into(), "truecolor".into());
    env.insert("TERM_PROGRAM".into(), "Trlui".into());
    // Black on white, for programs that don't ask the terminal.
    env.insert("COLORFGBG".into(), "0;15".into());
    env
}

/// Smallest positive integer not in `used`.
pub fn next_terminal_index(used: impl IntoIterator<Item = u32>) -> u32 {
    let used: HashSet<u32> = used.into_iter().collect();
    (1..).find(|n| !used.contains(n)).unwrap_or(1)
}

pub fn terminal_title(shell_name: &str, index: u32) -> String {
    format!("{shell_name} ({index})")
}

/// Exit code, or `128 + signal` on Unix, or `-1` when neither is known.
pub fn exit_code(status: &std::process::ExitStatus) -> i32 {
    if let Some(c) = status.code() {
        return c;
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(sig) = status.signal() {
            return 128 + sig;
        }
    }
    -1
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TermStatus {
    Running { pid: Option<u32> },
    Exited(i32),
    SpawnFailed(String),
}

impl TermStatus {
    pub fn is_running(&self) -> bool {
        matches!(self, TermStatus::Running { .. })
    }

    pub fn banner(&self) -> Option<String> {
        match self {
            TermStatus::Running { .. } => None,
            TermStatus::Exited(c) => Some(format!("[Process exited with code {c}]")),
            TermStatus::SpawnFailed(e) => Some(format!("[Failed to start shell: {e}]")),
        }
    }

    pub fn status_label(&self) -> String {
        match self {
            TermStatus::Running { pid: Some(p) } => format!("PID {p}"),
            TermStatus::Running { pid: None } => "PID —".into(),
            TermStatus::Exited(c) => format!("exited {c}"),
            TermStatus::SpawnFailed(_) => "failed".into(),
        }
    }
}

/// New status for an exit signal; `None` for stale generations or when already not running.
pub fn apply_exit(
    current_gen: u64,
    signal_gen: u64,
    status: &TermStatus,
    code: i32,
) -> Option<TermStatus> {
    (current_gen == signal_gen && status.is_running()).then_some(TermStatus::Exited(code))
}

/// `(cols, rows)` for a pixel area; non-finite or tiny input clamps to 2×1.
pub fn grid_size(width: f32, height: f32, cell_width: f32, line_height: f32) -> (u16, u16) {
    fn cells(px: f32, cell: f32, min: u16) -> u16 {
        let px = if px.is_finite() && px > 0.0 { px } else { 0.0 };
        let q = if cell.is_finite() && cell > 0.0 { (px / cell).floor() } else { 0.0 };
        (q as u32).clamp(min as u32, u16::MAX as u32) as u16
    }
    (cells(width, cell_width, 2), cells(height, line_height, 1))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TermStopBudget(pub Duration);

impl TermStopBudget {
    pub fn single() -> Self {
        Self(Duration::from_secs(2))
    }

    pub fn quit() -> Self {
        Self(Duration::from_millis(1500))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_name_basename() {
        assert_eq!(shell_name(Path::new("/bin/zsh")), "zsh");
        assert_eq!(shell_name(Path::new("/opt/homebrew/bin/fish")), "fish");
        assert_eq!(shell_name(Path::new(r"C:\Windows\System32\cmd.exe")), "cmd");
    }

    #[test]
    fn next_index_fills_smallest_gap() {
        assert_eq!(next_terminal_index([]), 1);
        assert_eq!(next_terminal_index([1, 2]), 3);
        assert_eq!(next_terminal_index([2, 3]), 1);
        assert_eq!(next_terminal_index([1, 3]), 2);
    }

    #[test]
    fn title_format() {
        assert_eq!(terminal_title("zsh", 2), "zsh (2)");
    }

    #[test]
    fn env_adds_and_overrides_terminal_vars() {
        let mut base = EnvMap::new();
        base.insert("TERM".into(), "dumb".into());
        base.insert("PATH".into(), "/x".into());
        let e = terminal_env(&base);
        assert_eq!(e["TERM"], "xterm-256color");
        assert_eq!(e["COLORTERM"], "truecolor");
        assert_eq!(e["TERM_PROGRAM"], "Trlui");
        // Black on white, for programs that don't ask.
        assert_eq!(e["COLORFGBG"], "0;15");
        assert_eq!(e["PATH"], "/x");
    }

    #[cfg(unix)]
    #[test]
    fn shell_command_uses_login_flag() {
        let mut env = EnvMap::new();
        env.insert("SHELL".into(), "/bin/bash".into());
        assert_eq!(
            shell_command(&env),
            (PathBuf::from("/bin/bash"), vec!["-l".to_string()])
        );
    }

    #[cfg(windows)]
    #[test]
    fn shell_command_uses_comspec() {
        let mut env = EnvMap::new();
        env.insert("COMSPEC".into(), r"C:\Windows\System32\cmd.exe".into());
        assert_eq!(shell_command(&env).1, Vec::<String>::new());
        assert_eq!(
            shell_command(&env).0,
            PathBuf::from(r"C:\Windows\System32\cmd.exe")
        );
        assert_eq!(shell_command(&EnvMap::new()).0, PathBuf::from("cmd.exe"));
    }

    #[test]
    fn banners_match_spec() {
        assert_eq!(
            TermStatus::Exited(42).banner().as_deref(),
            Some("[Process exited with code 42]")
        );
        assert_eq!(TermStatus::Running { pid: Some(7) }.banner(), None);
        assert_eq!(TermStatus::Running { pid: Some(7) }.status_label(), "PID 7");
        assert_eq!(TermStatus::Exited(0).status_label(), "exited 0");
    }

    #[test]
    fn spawn_failure_status_text() {
        let s = TermStatus::SpawnFailed("No such file or directory".into());
        assert_eq!(
            s.banner().as_deref(),
            Some("[Failed to start shell: No such file or directory]")
        );
        assert!(!s.is_running());
    }

    #[test]
    fn stale_generation_signal_is_ignored() {
        let running = TermStatus::Running { pid: Some(1) };
        assert_eq!(apply_exit(2, 1, &running, 0), None);
        assert_eq!(apply_exit(2, 2, &running, 42), Some(TermStatus::Exited(42)));
        assert_eq!(apply_exit(2, 2, &TermStatus::Exited(1), 5), None);
    }

    #[test]
    fn grid_size_floors() {
        assert_eq!(grid_size(805.0, 170.0, 8.0, 17.0), (100, 10));
    }

    #[test]
    fn grid_size_clamps_zero_bounds() {
        assert_eq!(grid_size(0.0, 0.0, 8.0, 17.0), (2, 1));
        assert_eq!(grid_size(5.0, 3.0, 8.0, 17.0), (2, 1));
        assert_eq!(grid_size(f32::NAN, -10.0, 8.0, 17.0), (2, 1));
    }

    #[cfg(unix)]
    #[test]
    fn exit_code_maps_signal() {
        use std::os::unix::process::ExitStatusExt;
        assert_eq!(exit_code(&std::process::ExitStatus::from_raw(42 << 8)), 42);
        assert_eq!(exit_code(&std::process::ExitStatus::from_raw(9)), 137);
    }
}
