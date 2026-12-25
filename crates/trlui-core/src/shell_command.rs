//! The `trlui` shell command: locate the bundled CLI and link it onto `PATH` (Spec §12.2).

use std::path::{Component, Path, PathBuf};

pub const INSTALLED_BUNDLE: &str = "/Applications/Trlui.app";
pub const CLI_IN_BUNDLE: &str = "Contents/Resources/bin/trlui";
pub const ADMIN_LINK: &str = "/usr/local/bin/trlui";
pub const PATH_SNIPPET: &str = r#"export PATH="$HOME/.local/bin:$PATH""#;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CliSource {
    Ready(PathBuf),
    /// Found in a bundle that is likely to disappear (build dir, disk image, translocation).
    Temporary(PathBuf),
    NotBundled,
}

/// Prefer the installed app's CLI, else the one in the bundle running `gui_exe`.
pub fn locate_cli(gui_exe: &Path, installed_bundle: &Path) -> CliSource {
    let installed = installed_bundle.join(CLI_IN_BUNDLE);
    if installed.is_file() {
        return CliSource::Ready(installed);
    }
    let Some(bundle) = containing_bundle(gui_exe) else {
        return CliSource::NotBundled;
    };
    let cli = bundle.join(CLI_IN_BUNDLE);
    if !cli.is_file() {
        CliSource::NotBundled
    } else if is_temporary(bundle) {
        CliSource::Temporary(cli)
    } else {
        CliSource::Ready(cli)
    }
}

/// `<X>.app` for an executable at `<X>.app/Contents/MacOS/<exe>`.
fn containing_bundle(exe: &Path) -> Option<&Path> {
    let macos = exe.parent()?;
    let contents = macos.parent()?;
    let bundle = contents.parent()?;
    (macos.file_name()? == "MacOS"
        && contents.file_name()? == "Contents"
        && bundle.extension()? == "app")
        .then_some(bundle)
}

fn is_temporary(bundle: &Path) -> bool {
    bundle.starts_with("/Volumes/")
        || bundle.components().any(|c| {
            matches!(c, Component::Normal(n) if n == "target" || n == "AppTranslocation")
        })
}

pub fn user_link(home: &Path) -> PathBuf {
    home.join(".local").join("bin").join("trlui")
}

pub fn path_contains(path_var: &str, dir: &Path) -> bool {
    std::env::split_paths(path_var).any(|entry| {
        !entry.as_os_str().is_empty()
            && (entry == dir || same_file::is_same_file(&entry, dir).unwrap_or(false))
    })
}

/// Only a missing path or a symlink (broken or not) may be replaced.
pub fn check_replaceable(link: &Path) -> Result<(), InstallError> {
    match std::fs::symlink_metadata(link) {
        Ok(meta) if meta.is_symlink() => Ok(()),
        Ok(_) => Err(InstallError::NotASymlink(link.to_path_buf())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(source) => Err(InstallError::Io { path: link.to_path_buf(), source }),
    }
}

/// Point `link` at `cli`, renaming over an existing link so it is never missing.
#[cfg(unix)]
pub fn install_symlink(cli: &Path, link: &Path) -> Result<(), InstallError> {
    let io = |source| InstallError::Io { path: link.to_path_buf(), source };
    if let Some(dir) = link.parent() {
        std::fs::create_dir_all(dir).map_err(io)?;
    }
    check_replaceable(link)?;
    let staged = link.with_file_name(format!(".trlui-install-{}", std::process::id()));
    if std::fs::symlink_metadata(&staged).is_ok_and(|m| m.is_symlink()) {
        std::fs::remove_file(&staged).map_err(io)?;
    }
    std::os::unix::fs::symlink(cli, &staged).map_err(io)?;
    std::fs::rename(&staged, link).map_err(|source| {
        let _ = std::fs::remove_file(&staged);
        io(source)
    })
}

#[cfg(not(unix))]
pub fn install_symlink(_cli: &Path, _link: &Path) -> Result<(), InstallError> {
    Err(InstallError::Unsupported)
}

/// Whether `link` resolves to the same file as `cli`.
pub fn verify_link(link: &Path, cli: &Path) -> bool {
    match (std::fs::canonicalize(link), std::fs::canonicalize(cli)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

/// The single `osascript -e` argument that links `cli` with administrator rights.
pub fn admin_osascript_arg(cli: &Path) -> String {
    let shell_quoted = format!("'{}'", cli.to_string_lossy().replace('\'', r"'\''"));
    let script = format!("mkdir -p /usr/local/bin && ln -sfn {shell_quoted} {ADMIN_LINK}");
    let escaped = script.replace('\\', r"\\").replace('"', r#"\""#);
    format!(r#"do shell script "{escaped}" with administrator privileges"#)
}

#[derive(Debug, PartialEq, Eq)]
pub enum AdminOutcome {
    Installed,
    Cancelled,
    Failed(String),
}

pub fn admin_outcome(success: bool, stderr: &str) -> AdminOutcome {
    if success {
        AdminOutcome::Installed
    } else if stderr.contains("(-128)") {
        AdminOutcome::Cancelled
    } else {
        AdminOutcome::Failed(stderr.trim().to_string())
    }
}

#[derive(Debug, thiserror::Error)]
pub enum InstallError {
    #[error("{0} already exists and is not a symlink. Move it away and try again.")]
    NotASymlink(PathBuf),
    #[error("could not install to {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("installing the trlui command is only supported on macOS and Linux")]
    Unsupported,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Creates the CLI file, returns the GUI exe path.
    fn bundle(root: &Path) -> PathBuf {
        let cli = root.join(CLI_IN_BUNDLE);
        std::fs::create_dir_all(cli.parent().unwrap()).unwrap();
        std::fs::write(&cli, "").unwrap();
        root.join("Contents/MacOS/Trlui")
    }

    #[test]
    fn locate_prefers_installed_bundle() {
        let t = tempfile::tempdir().unwrap();
        let (inst, dev) = (t.path().join("Applications/Trlui.app"), t.path().join("target/Trlui.app"));
        bundle(&inst);
        let exe = bundle(&dev);
        assert_eq!(locate_cli(&exe, &inst), CliSource::Ready(inst.join(CLI_IN_BUNDLE)));
    }

    #[test]
    fn locate_flags_temporary_and_unbundled() {
        let t = tempfile::tempdir().unwrap();
        let none = t.path().join("none.app");
        let dev = t.path().join("target/release/Trlui.app");
        let exe = bundle(&dev);
        assert_eq!(locate_cli(&exe, &none), CliSource::Temporary(dev.join(CLI_IN_BUNDLE)));
        let home_apps = t.path().join("Apps/Trlui.app");
        let exe = bundle(&home_apps);
        // The temp dir itself must not look temporary, or this asserts nothing.
        assert_eq!(locate_cli(&exe, &none), CliSource::Ready(home_apps.join(CLI_IN_BUNDLE)));
        assert_eq!(locate_cli(&t.path().join("target/debug/trlui-app"), &none), CliSource::NotBundled);
    }

    #[cfg(unix)]
    #[test]
    fn path_lookup() {
        let d = Path::new("/h/.local/bin");
        assert!(path_contains("/usr/bin:/h/.local/bin/", d));
        assert!(!path_contains("/usr/bin:/h/.local/bin2", d));
        assert!(!path_contains("", d));
    }

    #[cfg(unix)]
    #[test]
    fn installs_and_replaces_symlink() {
        let t = tempfile::tempdir().unwrap();
        let app = t.path().join("My App.app");
        bundle(&app);
        let (cli, link) = (app.join(CLI_IN_BUNDLE), user_link(t.path()));
        install_symlink(&cli, &link).unwrap();
        assert!(verify_link(&link, &cli));
        std::fs::remove_file(&link).unwrap();
        std::os::unix::fs::symlink("/nowhere", &link).unwrap(); // broken link from an old install
        install_symlink(&cli, &link).unwrap();
        assert!(verify_link(&link, &cli));
    }

    #[cfg(unix)]
    #[test]
    fn refuses_to_replace_non_symlink() {
        let t = tempfile::tempdir().unwrap();
        let link = t.path().join("trlui");
        std::fs::write(&link, "mine").unwrap();
        assert!(matches!(install_symlink(Path::new("/x"), &link), Err(InstallError::NotASymlink(_))));
        assert_eq!(std::fs::read_to_string(&link).unwrap(), "mine");
        let dir = t.path().join("d");
        std::fs::create_dir(&dir).unwrap();
        assert!(check_replaceable(&dir).is_err());
    }

    #[test]
    fn real_files_are_not_replaceable() {
        let t = tempfile::tempdir().unwrap();
        let file = t.path().join("trlui");
        std::fs::write(&file, "mine").unwrap();
        assert!(matches!(check_replaceable(&file), Err(InstallError::NotASymlink(_))));
        assert!(check_replaceable(t.path()).is_err());
        assert!(check_replaceable(&t.path().join("absent")).is_ok());
    }

    #[test]
    fn admin_script_quotes_path() {
        assert_eq!(
            admin_osascript_arg(Path::new("/Applications/Trlui.app/Contents/Resources/bin/trlui")),
            r#"do shell script "mkdir -p /usr/local/bin && ln -sfn '/Applications/Trlui.app/Contents/Resources/bin/trlui' /usr/local/bin/trlui" with administrator privileges"#
        );
        // Shell quoting first ('\''), then AppleScript escaping of \ and ".
        assert_eq!(
            admin_osascript_arg(Path::new(r#"/A b/it's "x"/trlui"#)),
            r#"do shell script "mkdir -p /usr/local/bin && ln -sfn '/A b/it'\\''s \"x\"/trlui' /usr/local/bin/trlui" with administrator privileges"#
        );
    }

    #[test]
    fn cancel_is_not_an_error() {
        assert_eq!(admin_outcome(true, ""), AdminOutcome::Installed);
        assert_eq!(
            admin_outcome(false, "0:94: execution error: User canceled. (-128)\n"),
            AdminOutcome::Cancelled
        );
        assert_eq!(admin_outcome(false, "ln: denied\n"), AdminOutcome::Failed("ln: denied".into()));
    }
}
