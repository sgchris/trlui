//! Which processes are using a folder: working directory, executable or an
//! open handle inside it. Processes of other users may not be visible.

use std::collections::BTreeSet;
use std::path::Path;
#[cfg(not(target_os = "linux"))]
use std::path::PathBuf;

use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Holder {
    pub pid: u32,
    pub name: String,
}

/// Processes using `dir` or anything below it, ordered by PID. Blocking.
pub fn find_holders(dir: &Path) -> Vec<Holder> {
    let Ok(dir) = std::fs::canonicalize(dir) else {
        return Vec::new();
    };
    let mut system = System::new();
    system.refresh_processes_specifics(
        ProcessesToUpdate::All,
        ProcessRefreshKind::new()
            .with_cwd(UpdateKind::Always)
            .with_exe(UpdateKind::Always),
    );
    let inside = |p: &Path| std::fs::canonicalize(p).is_ok_and(|p| p.starts_with(&dir));
    let mut pids: BTreeSet<u32> = open_handle_pids(&dir).into_iter().collect();
    for (pid, process) in system.processes() {
        // Linux lists threads as processes.
        if process.thread_kind().is_some() {
            continue;
        }
        if process.cwd().is_some_and(inside) || process.exe().is_some_and(inside) {
            pids.insert(pid.as_u32());
        }
    }
    pids.into_iter()
        .map(|pid| Holder {
            pid,
            name: system.process(Pid::from_u32(pid)).map_or_else(
                || "unknown process".into(),
                |p| p.name().to_string_lossy().into_owned(),
            ),
        })
        .collect()
}

/// The folder and everything in it, without following links.
#[cfg(windows)]
fn entries(dir: &Path) -> Vec<PathBuf> {
    const LIMIT: usize = 20_000;
    let mut found = vec![dir.to_path_buf()];
    let mut next = 0;
    while next < found.len() && found.len() < LIMIT {
        if std::fs::symlink_metadata(&found[next]).is_ok_and(|m| m.is_dir())
            && let Ok(read) = std::fs::read_dir(&found[next])
        {
            found.extend(read.flatten().map(|e| e.path()));
        }
        next += 1;
    }
    found
}

/// PIDs holding a handle on any entry, asked of NTFS one entry at a time.
#[cfg(windows)]
fn open_handle_pids(dir: &Path) -> Vec<u32> {
    let own = std::process::id();
    let mut pids = BTreeSet::new();
    let mut buffer = vec![0usize; 64];
    for path in entries(dir) {
        pids.extend(windows::pids_using(&path, &mut buffer));
    }
    // Querying opens a handle of our own.
    pids.remove(&own);
    pids.into_iter().collect()
}

#[cfg(windows)]
mod windows {
    use std::ffi::c_void;
    use std::os::windows::fs::OpenOptionsExt as _;
    use std::os::windows::io::{AsRawHandle as _, RawHandle};
    use std::path::Path;

    const FILE_READ_ATTRIBUTES: u32 = 0x80;
    const SHARE_ALL: u32 = 0x7;
    const BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const PROCESS_IDS_USING_FILE: i32 = 47;
    const INFO_LENGTH_MISMATCH: i32 = 0xC000_0004_u32 as i32;

    #[repr(C)]
    struct IoStatusBlock {
        status: usize,
        information: usize,
    }

    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn NtQueryInformationFile(
            file: RawHandle,
            io: *mut IoStatusBlock,
            information: *mut c_void,
            length: u32,
            class: i32,
        ) -> i32;
    }

    pub fn pids_using(path: &Path, buffer: &mut Vec<usize>) -> Vec<u32> {
        // Attribute access is granted even when others share nothing.
        let Ok(file) = std::fs::OpenOptions::new()
            .access_mode(FILE_READ_ATTRIBUTES)
            .share_mode(SHARE_ALL)
            .custom_flags(BACKUP_SEMANTICS | OPEN_REPARSE_POINT)
            .open(path)
        else {
            return Vec::new();
        };
        loop {
            let mut io = IoStatusBlock {
                status: 0,
                information: 0,
            };
            let bytes = (buffer.len() * size_of::<usize>()) as u32;
            // SAFETY: the handle is open for the whole call, and `buffer` is
            // writable, pointer-aligned and `bytes` long.
            let status = unsafe {
                NtQueryInformationFile(
                    file.as_raw_handle(),
                    &mut io,
                    buffer.as_mut_ptr().cast(),
                    bytes,
                    PROCESS_IDS_USING_FILE,
                )
            };
            if status == INFO_LENGTH_MISMATCH && buffer.len() < 1 << 16 {
                buffer.resize(buffer.len() * 2, 0);
                continue;
            }
            if status < 0 {
                return Vec::new();
            }
            // A 32-bit count, padded to pointer size, then the PIDs.
            let count = (buffer[0] & 0xFFFF_FFFF).min(buffer.len() - 1);
            return buffer[1..=count].iter().map(|p| *p as u32).collect();
        }
    }
}

#[cfg(target_os = "linux")]
fn open_handle_pids(dir: &Path) -> Vec<u32> {
    let Ok(processes) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    processes
        .flatten()
        .filter_map(|p| {
            let pid: u32 = p.file_name().to_str()?.parse().ok()?;
            let holds = std::fs::read_dir(p.path().join("fd"))
                .ok()?
                .flatten()
                .any(|fd| std::fs::read_link(fd.path()).is_ok_and(|t| t.starts_with(dir)));
            holds.then_some(pid)
        })
        .collect()
}

/// macOS and other Unixes have no `/proc`; ask `lsof`.
#[cfg(all(unix, not(target_os = "linux")))]
fn open_handle_pids(dir: &Path) -> Vec<u32> {
    let lsof = ["/usr/sbin/lsof", "/usr/local/bin/lsof"]
        .into_iter()
        .map(PathBuf::from)
        .find(|p| p.exists())
        .unwrap_or_else(|| "lsof".into());
    // `lsof` exits non-zero even when it lists matches, so only stdout counts.
    let Ok(out) = std::process::Command::new(lsof)
        .args(["-t", "-w", "+D"])
        .arg(dir)
        .output()
    else {
        return Vec::new();
    };
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| l.trim().parse().ok())
        .collect()
}
