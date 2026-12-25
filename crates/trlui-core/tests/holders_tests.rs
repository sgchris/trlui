//! `find_holders` against real child processes.

use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use trlui_core::holders::{Holder, find_holders};

struct Kill(Child);

impl Drop for Kill {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn sleeper(cwd: &Path) -> Kill {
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
    Kill(cmd.current_dir(cwd).stdout(Stdio::null()).spawn().unwrap())
}

/// A process running elsewhere that keeps `file` open.
fn file_opener(cwd: &Path, file: &Path) -> Kill {
    #[cfg(windows)]
    let mut cmd = {
        let mut c = Command::new("powershell");
        c.args(["-NoProfile", "-Command"]).arg(format!(
            "$f = [IO.File]::Open('{}', 'Open', 'Read', 'None'); Start-Sleep 60",
            file.display()
        ));
        c
    };
    #[cfg(unix)]
    let mut cmd = {
        let mut c = Command::new("sh");
        c.args(["-c", "exec 3<\"$1\"; exec sleep 60", "sh"]).arg(file);
        c
    };
    Kill(cmd.current_dir(cwd).stdout(Stdio::null()).spawn().unwrap())
}

fn wait_for(dir: &Path, pid: u32) -> Vec<Holder> {
    let end = Instant::now() + Duration::from_secs(20);
    loop {
        let found = find_holders(dir);
        if found.iter().any(|h| h.pid == pid) || Instant::now() > end {
            return found;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

#[test]
fn finds_a_process_working_inside_the_folder() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("wt");
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    let child = sleeper(&dir.join("sub"));
    let found = wait_for(&dir, child.0.id());
    let h = found.iter().find(|h| h.pid == child.0.id()).expect("holder");
    let name = h.name.to_lowercase();
    assert!(name.contains("ping") || name.contains("sleep"), "{name}");
}

#[test]
fn finds_a_process_with_a_file_open_inside_the_folder() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("wt");
    let other = tmp.path().join("elsewhere");
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    std::fs::create_dir_all(&other).unwrap();
    let file = dir.join("sub").join("data.txt");
    std::fs::write(&file, "x").unwrap();
    let child = file_opener(&other, &file);
    let found = wait_for(&dir, child.0.id());
    assert!(found.iter().any(|h| h.pid == child.0.id()), "{found:?}");
}

#[test]
fn ignores_processes_outside_the_folder() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("wt");
    // A sibling whose name starts with the folder's name.
    let sibling = tmp.path().join("wt-other");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::create_dir_all(&sibling).unwrap();
    let _child = sleeper(&sibling);
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(find_holders(&dir), Vec::new());
}
