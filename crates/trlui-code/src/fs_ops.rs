//! Create, rename and delete, each only strictly inside the worktree.

use std::fs::{self, OpenOptions};
use std::io;
use std::path::{Component, Path, PathBuf};

use trlui_core::paths::is_strict_descendant;

#[derive(Debug, thiserror::Error)]
pub enum FsError {
    #[error("{0}")]
    BadName(&'static str),
    #[error("A file or folder with this name already exists")]
    Exists,
    #[error("That is outside the worktree")]
    Outside,
    #[error("This can't be changed")]
    Protected,
    #[error(transparent)]
    Io(#[from] io::Error),
}

/// One name, without separators; the error says what is wrong with it.
pub fn check_name(name: &str) -> Result<(), &'static str> {
    match name {
        "" => return Err("Enter a name"),
        "." | ".." => return Err("This name is reserved"),
        _ => {}
    }
    if name.contains(['/', '\0']) {
        return Err("A name can't contain / or a zero byte");
    }
    if cfg!(windows) {
        check_windows_name(name)?;
    }
    Ok(())
}

fn check_windows_name(name: &str) -> Result<(), &'static str> {
    if name.contains(['<', '>', ':', '"', '|', '?', '*', '\\']) || name.chars().any(|c| c < ' ') {
        return Err("A name can't contain < > : \" | ? * or \\");
    }
    if name.ends_with(['.', ' ']) {
        return Err("A name can't end with a dot or a space");
    }
    // A device name stays one with any extension.
    let stem = name
        .split('.')
        .next()
        .unwrap_or(name)
        .trim_end()
        .to_ascii_uppercase();
    let numbered = stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"))
        .is_some_and(|n| n.chars().count() == 1 && "123456789¹²³".contains(n));
    if numbered || ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"].contains(&stem.as_str()) {
        return Err("Windows reserves this name");
    }
    Ok(())
}

/// Missing folders above are created.
pub fn create_file(root: &Path, path: &Path) -> Result<(), FsError> {
    check_new(root, path)?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(exists)?;
    }
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(exists)?;
    Ok(())
}

/// Missing folders above are created.
pub fn create_dir(root: &Path, path: &Path) -> Result<(), FsError> {
    check_new(root, path)?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(exists)?;
    }
    fs::create_dir(path).map_err(exists)
}

/// Never replaces anything. A link is renamed, not what it points to.
pub fn rename(root: &Path, from: &Path, to: &Path) -> Result<(), FsError> {
    check_inside(root, from)?;
    check_inside(root, to)?;
    fs::symlink_metadata(from)?;
    let name = to.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    check_name(name).map_err(FsError::BadName)?;
    if from == to {
        return Ok(());
    }
    if fs::symlink_metadata(to).is_ok() && !only_case_differs(from, to)? {
        return Err(FsError::Exists);
    }
    Ok(fs::rename(from, to)?)
}

/// The only caller of `trash`. Where there is no recycle bin, nothing is deleted.
pub fn move_to_bin(root: &Path, path: &Path) -> Result<(), FsError> {
    check_inside(root, path)?;
    fs::symlink_metadata(path)?;
    trash::delete(path).map_err(|e| {
        let why = match e {
            trash::Error::Os { description, .. } => description,
            other => other.to_string(),
        };
        FsError::Io(io::Error::other(why))
    })
}

/// The files below `dir`, counted up to `limit`. Links are counted, not followed.
pub fn count_files(dir: &Path, limit: usize) -> usize {
    let mut count = 0;
    let mut dirs = vec![dir.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
            if count >= limit {
                return count;
            }
            match entry.file_type() {
                Ok(kind) if kind.is_dir() => dirs.push(entry.path()),
                _ => count += 1,
            }
        }
    }
    count
}

fn exists(e: io::Error) -> FsError {
    if e.kind() == io::ErrorKind::AlreadyExists {
        FsError::Exists
    } else {
        FsError::Io(e)
    }
}

/// Inside the worktree, not there yet, and every new part a usable name.
fn check_new(root: &Path, path: &Path) -> Result<(), FsError> {
    check_inside(root, path)?;
    let below = path.strip_prefix(root).map_err(|_| FsError::Outside)?;
    let mut at = root.to_path_buf();
    for part in below.components() {
        at.push(part);
        // What is there already was named by someone else.
        if fs::symlink_metadata(&at).is_err() {
            let name = part.as_os_str().to_str().unwrap_or_default();
            check_name(name).map_err(FsError::BadName)?;
        }
    }
    // A dangling link too: creating through it could leave the worktree.
    if fs::symlink_metadata(path).is_ok() {
        return Err(FsError::Exists);
    }
    Ok(())
}

/// Strictly inside `root` by any spelling, and not `.git` or in it.
fn check_inside(root: &Path, path: &Path) -> Result<(), FsError> {
    if path.components().any(|c| c == Component::ParentDir) {
        return Err(FsError::Outside);
    }
    if path == root {
        return Err(FsError::Protected);
    }
    // The last part is not followed, so a link stands for itself.
    if !is_strict_descendant(path, root) {
        return Err(FsError::Outside);
    }
    let canon_root = root.canonicalize()?;
    let below = resolve(path).ok_or(FsError::Outside)?;
    let below = below
        .strip_prefix(&canon_root)
        .map_err(|_| FsError::Outside)?;
    let git = below
        .components()
        .any(|c| c.as_os_str().eq_ignore_ascii_case(".git"));
    if git { Err(FsError::Protected) } else { Ok(()) }
}

/// `path` as the file system names it, as far as it exists. A last part that is a link is kept.
fn resolve(path: &Path) -> Option<PathBuf> {
    // Also resolves other spellings of the name itself, such as Windows' short names.
    if fs::symlink_metadata(path).is_ok_and(|m| !m.is_symlink()) {
        return path.canonicalize().ok();
    }
    let mut existing = path.parent()?;
    let mut tail = vec![path.file_name()?];
    loop {
        if let Ok(mut resolved) = existing.canonicalize() {
            resolved.extend(tail.iter().rev());
            return Some(resolved);
        }
        // There, but leading nowhere that can be checked.
        if fs::symlink_metadata(existing).is_ok() {
            return None;
        }
        tail.push(existing.file_name()?);
        existing = existing.parent()?;
    }
}

/// Whether `to`, though it seems to exist, is `from` under another case.
fn only_case_differs(from: &Path, to: &Path) -> io::Result<bool> {
    let (Some(parent), Some(old), Some(new)) = (from.parent(), from.file_name(), to.file_name())
    else {
        return Ok(false);
    };
    if to.parent() != Some(parent)
        || old.to_string_lossy().to_lowercase() != new.to_string_lossy().to_lowercase()
    {
        return Ok(false);
    }
    // Where case matters the other one has an entry of its own.
    for entry in fs::read_dir(parent)? {
        if entry?.file_name() == new {
            return Ok(false);
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A worktree `root` beside an `outside` folder that must never be touched.
    struct Fixture {
        _dir: tempfile::TempDir,
        root: PathBuf,
        outside: PathBuf,
    }

    fn fixture() -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        let outside = dir.path().join("outside");
        fs::create_dir_all(root.join(".git")).unwrap();
        fs::write(root.join(".git/HEAD"), "ref").unwrap();
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(root.join("src/a.rs"), "a").unwrap();
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("keep"), "keep").unwrap();
        Fixture {
            _dir: dir,
            root,
            outside,
        }
    }

    impl Fixture {
        /// A linked folder; false where links can't be made.
        fn link(&self, name: &str, target: &Path) -> bool {
            // `mklink` reads a `/` as the start of a switch.
            let at: PathBuf = self.root.join(name).components().collect();
            #[cfg(unix)]
            let made = std::os::unix::fs::symlink(target, &at).is_ok();
            #[cfg(windows)]
            let made = std::os::windows::fs::symlink_dir(target, &at).is_ok()
                // A junction needs no rights.
                || std::process::Command::new("cmd")
                    .args(["/C", "mklink", "/J"])
                    .arg(&at)
                    .arg(target)
                    .output()
                    .is_ok_and(|out| out.status.success());
            made
        }

        fn untouched(&self) -> bool {
            fs::read_to_string(self.outside.join("keep")).is_ok_and(|t| t == "keep")
                && fs::read_dir(&self.outside).unwrap().count() == 1
                && fs::read_to_string(self.root.join(".git/HEAD")).is_ok_and(|t| t == "ref")
        }
    }

    #[test]
    fn a_link_that_leads_nowhere_is_not_a_folder_yet_to_be_made() {
        let f = fixture();
        let target = f.outside.join("soon");
        fs::create_dir(&target).unwrap();
        if !f.link("dangling", &target) {
            return;
        }
        fs::remove_dir(&target).unwrap();
        let made = create_file(&f.root, &f.root.join("dangling/new"));
        assert!(matches!(made, Err(FsError::Outside)), "{made:?}");
    }

    /// Every operation on `path`, which must all fail with `expected`.
    fn refused(f: &Fixture, path: &Path, expected: fn(&FsError) -> bool) {
        let good = f.root.join("src/a.rs");
        let results = [
            ("create_file", create_file(&f.root, path)),
            ("create_dir", create_dir(&f.root, path)),
            ("rename from", rename(&f.root, path, &f.root.join("to"))),
            ("rename to", rename(&f.root, &good, path)),
            ("move_to_bin", move_to_bin(&f.root, path)),
        ];
        for (what, result) in results {
            match result {
                Err(e) if expected(&e) => {}
                other => panic!("{what} {}: {other:?}", path.display()),
            }
        }
        assert!(good.exists() && f.untouched(), "{}", path.display());
    }

    fn outside(e: &FsError) -> bool {
        matches!(e, FsError::Outside)
    }

    fn protected(e: &FsError) -> bool {
        matches!(e, FsError::Protected)
    }

    #[test]
    fn bad_names_are_explained() {
        for name in ["", ".", "..", "a/b", "a\0b"] {
            assert!(check_name(name).is_err(), "{name:?}");
        }
        for name in ["a", "a.rs", ".env", "..a", "CONSOLE", "com", "nul-"] {
            assert_eq!(check_name(name), Ok(()), "{name:?}");
        }
        for name in [
            "a<", "a>", "a:", "a\"", "a|", "a?", "a*", "a\\b", "a.", "a ", "CON", "nul", "Nul.txt",
            "COM1", "lpt9.log", "con .txt", "AUX", "PRN", "a\u{1}",
        ] {
            assert_eq!(check_name(name).is_err(), cfg!(windows), "{name:?}");
        }
    }

    #[test]
    fn files_and_folders_are_created_with_the_folders_above() {
        let f = fixture();
        create_file(&f.root, &f.root.join("a/b/c.rs")).unwrap();
        assert_eq!(fs::read(f.root.join("a/b/c.rs")).unwrap(), b"");
        create_dir(&f.root, &f.root.join("d/e")).unwrap();
        assert!(f.root.join("d/e").is_dir());
    }

    #[test]
    fn creating_over_something_leaves_it_alone() {
        let f = fixture();
        for path in ["src/a.rs", "src"] {
            let path = f.root.join(path);
            assert!(matches!(create_file(&f.root, &path), Err(FsError::Exists)));
            assert!(matches!(create_dir(&f.root, &path), Err(FsError::Exists)));
        }
        assert_eq!(fs::read_to_string(f.root.join("src/a.rs")).unwrap(), "a");
    }

    #[test]
    fn a_new_name_is_checked_in_every_part() {
        let f = fixture();
        let bad = f.root.join("ok/nul\0/x");
        assert!(matches!(
            create_file(&f.root, &bad),
            Err(FsError::BadName(_))
        ));
        assert!(!f.root.join("ok").exists());
    }

    #[test]
    fn nothing_outside_the_worktree_is_reached() {
        let f = fixture();
        refused(&f, &f.root.join("../x"), outside);
        refused(&f, &f.root.join("../outside/keep"), outside);
        refused(&f, &f.root.join("src/../../outside/keep"), outside);
        refused(&f, &f.outside.join("keep"), outside);
        refused(&f, &f.outside, outside);
        refused(&f, Path::new("x"), outside);
        #[cfg(windows)]
        refused(&f, Path::new(r"Z:\x"), outside);
    }

    #[test]
    fn a_link_that_leaves_the_worktree_is_not_passed_through() {
        let f = fixture();
        if !f.link("out", &f.outside.clone()) {
            eprintln!("skipping: cannot create links");
            return;
        }
        refused(&f, &f.root.join("out/keep"), outside);
        refused(&f, &f.root.join("out/new"), outside);
    }

    #[test]
    fn the_root_and_git_are_protected() {
        let f = fixture();
        refused(&f, &f.root, protected);
        refused(&f, &f.root.join(".git"), protected);
        refused(&f, &f.root.join(".git/HEAD"), protected);
        refused(&f, &f.root.join(".GIT/HEAD"), protected);
        refused(&f, &f.root.join("src/.git"), protected);
        if f.link("g", &f.root.join(".git")) {
            refused(&f, &f.root.join("g/HEAD"), protected);
        }
    }

    #[test]
    fn renaming_moves_and_never_replaces() {
        let f = fixture();
        let a = f.root.join("src/a.rs");
        let b = f.root.join("src/b.rs");
        fs::write(&b, "b").unwrap();
        assert!(matches!(rename(&f.root, &a, &b), Err(FsError::Exists)));
        assert!(matches!(
            rename(&f.root, &a, &f.root.join("src")),
            Err(FsError::Exists)
        ));
        assert_eq!(fs::read_to_string(&b).unwrap(), "b");
        rename(&f.root, &a, &f.root.join("src/c.rs")).unwrap();
        assert!(!a.exists());
        assert_eq!(fs::read_to_string(f.root.join("src/c.rs")).unwrap(), "a");
        rename(&f.root, &f.root.join("src"), &f.root.join("lib")).unwrap();
        assert!(f.root.join("lib/c.rs").exists());
        let missing = rename(&f.root, &a, &f.root.join("z"));
        assert!(matches!(missing, Err(FsError::Io(_))), "{missing:?}");
    }

    fn listed(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn only_the_case_can_be_changed() {
        let f = fixture();
        let src = f.root.join("src");
        rename(&f.root, &src.join("a.rs"), &src.join("A.rs")).unwrap();
        assert_eq!(listed(&src), ["A.rs"]);
        rename(&f.root, &src, &f.root.join("Src")).unwrap();
        assert!(listed(&f.root).contains(&"Src".to_string()));
    }

    #[test]
    fn a_link_is_renamed_as_a_link() {
        let f = fixture();
        if !f.link("out", &f.outside.clone()) {
            eprintln!("skipping: cannot create links");
            return;
        }
        rename(&f.root, &f.root.join("out"), &f.root.join("moved")).unwrap();
        assert!(fs::symlink_metadata(f.root.join("moved")).is_ok());
        assert!(f.untouched());
    }

    #[test]
    fn files_are_counted_up_to_a_limit() {
        let f = fixture();
        for n in 0..20 {
            fs::write(f.root.join(format!("src/{n}")), "").unwrap();
        }
        fs::create_dir(f.root.join("src/empty")).unwrap();
        assert_eq!(count_files(&f.root.join("src"), 1000), 21);
        assert_eq!(count_files(&f.root.join("src"), 5), 5);
        if f.link("src/out", &f.outside.clone()) {
            // The link itself, not what it holds.
            assert_eq!(count_files(&f.root.join("src"), 1000), 22);
        }
    }

    // These put a small file made here into the user's recycle bin. CI on Linux has none.
    #[test]
    #[cfg_attr(target_os = "linux", ignore = "needs a recycle bin")]
    fn a_file_and_a_folder_go_to_the_bin() {
        let f = fixture();
        move_to_bin(&f.root, &f.root.join("src/a.rs")).unwrap();
        assert!(!f.root.join("src/a.rs").exists());
        fs::write(f.root.join("src/b.rs"), "b").unwrap();
        move_to_bin(&f.root, &f.root.join("src")).unwrap();
        assert!(!f.root.join("src").exists());
        assert!(f.untouched());
    }

    #[test]
    #[cfg_attr(target_os = "linux", ignore = "needs a recycle bin")]
    fn a_link_goes_to_the_bin_alone() {
        let f = fixture();
        if !f.link("out", &f.outside.clone()) {
            eprintln!("skipping: cannot create links");
            return;
        }
        move_to_bin(&f.root, &f.root.join("out")).unwrap();
        assert!(fs::symlink_metadata(f.root.join("out")).is_err());
        assert!(f.untouched());
    }

    #[test]
    #[cfg_attr(target_os = "linux", ignore = "needs a recycle bin")]
    fn a_folder_with_a_link_inside_leaves_the_target() {
        let f = fixture();
        if !f.link("src/out", &f.outside.clone()) {
            eprintln!("skipping: cannot create links");
            return;
        }
        move_to_bin(&f.root, &f.root.join("src")).unwrap();
        assert!(f.untouched());
    }
}
