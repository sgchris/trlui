//! Reads where each shell currently is, so a restart can reopen it there.

use std::path::PathBuf;

use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

/// Working directory of each process, in order; `None` when it can't be read.
pub fn process_cwds(pids: &[u32]) -> Vec<Option<PathBuf>> {
    let ids: Vec<Pid> = pids.iter().map(|p| Pid::from_u32(*p)).collect();
    let mut system = System::new();
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&ids),
        ProcessRefreshKind::new().with_cwd(UpdateKind::Always),
    );
    ids.iter()
        .map(|id| system.process(*id).and_then(|p| p.cwd()).map(PathBuf::from))
        .collect()
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;
    use crate::state::terminal_model::TermStopBudget;
    use crate::state::terminal_pty::{PtyHandle, SpawnSpec};

    #[test]
    fn follows_a_cd_in_the_shell() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("inner");
        std::fs::create_dir(&target).unwrap();
        #[cfg(windows)]
        let (program, cd) = ("cmd.exe", format!("cd /d \"{}\"\r", target.display()));
        #[cfg(unix)]
        let (program, cd) = ("/bin/sh", format!("cd '{}'\r", target.display()));
        let spec = SpawnSpec {
            program: program.into(),
            args: Vec::new(),
            cwd: dir.path().to_path_buf(),
            env: std::env::vars().collect(),
            cols: 80,
            rows: 24,
            cell_width: 8,
            cell_height: 16,
        };
        let (tx, _rx) = smol::channel::unbounded();
        let pty = PtyHandle::spawn(&spec, 1, tx).unwrap();
        pty.write(cd.into_bytes());
        let want = std::fs::canonicalize(&target).unwrap();
        let end = Instant::now() + Duration::from_secs(10);
        loop {
            let got = process_cwds(&[pty.pid().unwrap()]).remove(0);
            if got.is_some_and(|c| std::fs::canonicalize(c).is_ok_and(|c| c == want)) {
                break;
            }
            assert!(Instant::now() < end, "cwd never changed");
            std::thread::sleep(Duration::from_millis(100));
        }
        smol::block_on(pty.shutdown(TermStopBudget::single()));
    }
}
