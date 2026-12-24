//! Detached GUI launch.

use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// `<App>.app` when `exe` is `<App>.app/Contents/Resources/bin/trlui`.
pub fn bundle_from_exe(exe: &Path) -> Option<PathBuf> {
    let app = exe.parent()?.parent()?.parent()?.parent()?;
    let in_bundle = exe.parent()?.file_name()? == "bin"
        && exe.parent()?.parent()?.file_name()? == "Resources"
        && exe.parent()?.parent()?.parent()?.file_name()? == "Contents";
    (in_bundle && app.extension().is_some_and(|e| e == "app")).then(|| app.to_path_buf())
}

/// Sibling `trlui-app` next to the CLI binary.
pub fn sibling_app(exe: &Path) -> Option<PathBuf> {
    let name = format!("trlui-app{}", std::env::consts::EXE_SUFFIX);
    let p = exe.parent()?.join(name);
    p.is_file().then_some(p)
}

pub fn launch_gui() -> io::Result<()> {
    let exe = std::env::current_exe().and_then(|p| p.canonicalize())?;

    if cfg!(target_os = "macos")
        && let Some(app) = bundle_from_exe(&exe)
    {
        Command::new("open")
            .arg("-a")
            .arg(app)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        return Ok(());
    }

    let app = sibling_app(&exe).ok_or_else(|| {
        io::Error::new(io::ErrorKind::NotFound, "could not find the trlui-app binary")
    })?;
    let mut cmd = Command::new(app);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    detach(&mut cmd);
    cmd.spawn()?;
    Ok(())
}

#[cfg(unix)]
fn detach(cmd: &mut Command) {
    use std::os::unix::process::CommandExt;
    // SAFETY: `setsid` is async-signal-safe and runs between fork and exec;
    // it touches no Rust-managed state. It detaches the GUI from the CLI's
    // session so closing the terminal does not kill it.
    unsafe {
        cmd.pre_exec(|| {
            nix::unistd::setsid()
                .map(|_| ())
                .map_err(|e| io::Error::from_raw_os_error(e as i32))
        });
    }
}

#[cfg(windows)]
fn detach(cmd: &mut Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    cmd.creation_flags(CREATE_NEW_PROCESS_GROUP | DETACHED_PROCESS);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_bundle() {
        let exe = Path::new("/Applications/Trlui.app/Contents/Resources/bin/trlui");
        assert_eq!(
            bundle_from_exe(exe),
            Some(PathBuf::from("/Applications/Trlui.app"))
        );
        assert_eq!(bundle_from_exe(Path::new("/repo/target/debug/trlui")), None);
        assert_eq!(
            bundle_from_exe(Path::new("/x/Foo/Contents/Resources/bin/trlui")),
            None
        );
    }
}
