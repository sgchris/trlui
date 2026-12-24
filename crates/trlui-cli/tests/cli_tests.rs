use std::process::Command;

fn trlui() -> Command {
    Command::new(env!("CARGO_BIN_EXE_trlui"))
}

#[test]
fn help_and_version() {
    for flag in ["-h", "--help"] {
        let out = trlui().arg(flag).output().unwrap();
        assert!(out.status.success());
        assert!(String::from_utf8_lossy(&out.stdout).contains("USAGE"));
    }
    for flag in ["-V", "--version"] {
        let out = trlui().arg(flag).output().unwrap();
        assert!(out.status.success());
        assert!(String::from_utf8_lossy(&out.stdout).starts_with("trlui "));
    }
}

#[test]
fn nonexistent_path_exits_1() {
    let t = tempfile::tempdir().unwrap();
    let missing = t.path().join("missing");
    let out = trlui().arg(&missing).output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("no such file or directory"), "{err}");
    assert!(err.starts_with("trlui: "));
}

#[test]
fn non_git_dir_exits_1() {
    let t = tempfile::tempdir().unwrap();
    let out = trlui().arg(t.path()).output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("is not inside a Git working tree"), "{err}");
}

#[test]
fn bad_args_exit_1() {
    assert_eq!(trlui().arg("--bogus").output().unwrap().status.code(), Some(1));
    assert_eq!(trlui().args(["a", "b"]).output().unwrap().status.code(), Some(1));
}
