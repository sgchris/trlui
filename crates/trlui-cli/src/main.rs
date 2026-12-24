//! `trlui [path]` — focus or open a path in the running Trlui GUI.

mod launcher;

use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::time::{Duration, Instant};

use trlui_core::TrluiPaths;
use trlui_core::ipc::{IpcClient, IpcClientError, IpcRequest, IpcResponse};

const HELP: &str = "\
trlui — open Git worktrees, Claude sessions, and terminals

USAGE:
    trlui [path]

With no path, brings the Trlui window to the front. With a path inside a Git
working tree, opens it in Trlui (starting the app if needed).

OPTIONS:
    -h, --help       Print help
    -V, --version    Print version
";

const START_TIMEOUT: Duration = Duration::from_secs(15);
const POLL_INTERVAL: Duration = Duration::from_millis(100);

#[derive(Debug, PartialEq, Eq)]
enum Cli {
    Help,
    Version,
    Focus,
    Open(String),
}

fn parse_args(args: &[String]) -> Result<Cli, String> {
    match args {
        [] => Ok(Cli::Focus),
        [a] if a == "-h" || a == "--help" => Ok(Cli::Help),
        [a] if a == "-V" || a == "--version" => Ok(Cli::Version),
        [a] if a.starts_with('-') && a.len() > 1 => Err(format!("unknown option: {a}")),
        [p] => Ok(Cli::Open(p.clone())),
        _ => Err("expected at most one path argument".to_string()),
    }
}

/// Drop the Windows `\\?\` verbatim prefix that `canonicalize` adds.
fn display_path(p: PathBuf) -> PathBuf {
    let s = p.to_string_lossy();
    match s.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with("UNC\\") => PathBuf::from(rest),
        _ => p,
    }
}

fn build_open_request(arg: &str) -> Result<IpcRequest, String> {
    let canonical = Path::new(arg)
        .canonicalize()
        .map(display_path)
        .map_err(|_| format!("trlui: {arg}: no such file or directory"))?;
    let not_git = || format!("trlui: {arg} is not inside a Git working tree");
    let status = Command::new("git")
        .arg("-C")
        .arg(&canonical)
        .args(["rev-parse", "--show-toplevel"])
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map_err(|_| not_git())?;
    if !status.success() {
        return Err(not_git());
    }
    Ok(IpcRequest::OpenPath {
        path: canonical.to_string_lossy().into_owned(),
    })
}

fn report(resp: IpcResponse) -> ExitCode {
    if resp.ok {
        ExitCode::SUCCESS
    } else {
        eprintln!(
            "trlui: {}",
            resp.error.unwrap_or_else(|| "request failed".to_string())
        );
        ExitCode::from(1)
    }
}

fn fail(msg: impl std::fmt::Display) -> ExitCode {
    eprintln!("trlui: {msg}");
    ExitCode::from(1)
}

async fn send_and_launch(paths: &TrluiPaths, req: &IpcRequest) -> ExitCode {
    match IpcClient::send(paths, req).await {
        Ok(resp) => return report(resp),
        Err(IpcClientError::NotRunning) => {}
        Err(IpcClientError::Timeout) => return fail("timed out waiting for a response from Trlui"),
        Err(e) => return fail(e),
    }

    if let Err(e) = launcher::launch_gui() {
        return fail(format!("failed to start Trlui: {e}"));
    }
    let deadline = Instant::now() + START_TIMEOUT;
    while Instant::now() < deadline {
        match IpcClient::send(paths, req).await {
            Ok(resp) => return report(resp),
            Err(IpcClientError::NotRunning) => smol::Timer::after(POLL_INTERVAL).await,
            Err(IpcClientError::Timeout) => {
                return fail("timed out waiting for a response from Trlui");
            }
            Err(e) => return fail(e),
        };
    }
    fail("timed out waiting for Trlui to start")
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cli = match parse_args(&args) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("trlui: {e}\n\n{HELP}");
            return ExitCode::from(1);
        }
    };
    let req = match cli {
        Cli::Help => {
            print!("{HELP}");
            return ExitCode::SUCCESS;
        }
        Cli::Version => {
            println!("trlui {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        Cli::Focus => IpcRequest::Focus,
        Cli::Open(p) => match build_open_request(&p) {
            Ok(r) => r,
            Err(msg) => {
                eprintln!("{msg}");
                return ExitCode::from(1);
            }
        },
    };
    let paths = match TrluiPaths::from_home() {
        Ok(p) => p,
        Err(e) => return fail(e),
    };
    smol::block_on(send_and_launch(&paths, &req))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn parses() {
        assert_eq!(parse_args(&a(&[])), Ok(Cli::Focus));
        assert_eq!(parse_args(&a(&["-h"])), Ok(Cli::Help));
        assert_eq!(parse_args(&a(&["--version"])), Ok(Cli::Version));
        assert_eq!(parse_args(&a(&["/x"])), Ok(Cli::Open("/x".into())));
        assert!(parse_args(&a(&["--nope"])).is_err());
        assert!(parse_args(&a(&["a", "b"])).is_err());
    }

    #[test]
    fn strips_verbatim_prefix() {
        assert_eq!(display_path(PathBuf::from(r"\\?\C:\a")), PathBuf::from(r"C:\a"));
        assert_eq!(
            display_path(PathBuf::from(r"\\?\UNC\srv\share")),
            PathBuf::from(r"\\?\UNC\srv\share")
        );
    }
}
