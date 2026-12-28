//! Reading and writing one text file without changing what wasn't edited.

use std::borrow::Cow;
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::hash::{DefaultHasher, Hasher as _};
use std::io::{self, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Eol {
    Lf,
    Crlf,
    Mixed,
}

/// What was on disk, to notice changes. Compares content, not only times.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stamp {
    pub len: u64,
    pub hash: u64,
}

#[derive(Debug, Clone)]
pub struct TextFile {
    /// With `\n` line endings only, unless `eol` is `Mixed`. Without the BOM.
    pub text: String,
    pub eol: Eol,
    pub bom: bool,
    pub stamp: Stamp,
}

#[derive(Debug, thiserror::Error)]
pub enum LoadError {
    #[error("this file can't be shown as text")]
    NotText,
    #[error("this file is too large to open ({} MB)", .0 / (1024 * 1024))]
    TooLarge(u64),
    #[error("the file no longer exists")]
    Missing,
    #[error(transparent)]
    Io(#[from] io::Error),
}

#[derive(Debug, thiserror::Error)]
pub enum SaveError {
    #[error("the file has changed on disk")]
    ChangedOnDisk,
    #[error("the file no longer exists")]
    Missing,
    #[error(transparent)]
    Io(#[from] io::Error),
}

/// Up to here everything works; above it there is no highlighting or suggestions.
pub const FULL_LIMIT: u64 = 2 * 1024 * 1024;
/// Above this a file isn't opened.
pub const OPEN_LIMIT: u64 = 20 * 1024 * 1024;

const BOM: &[u8] = b"\xef\xbb\xbf";
/// One save at a time: two of one file would share its temporary file.
static SAVING: Mutex<()> = Mutex::new(());
/// A NUL byte this early means the file isn't text.
const BINARY_PROBE: usize = 8 * 1024;

impl Stamp {
    fn of(bytes: &[u8]) -> Self {
        let mut hasher = DefaultHasher::new();
        hasher.write(bytes);
        Self {
            len: bytes.len() as u64,
            hash: hasher.finish(),
        }
    }
}

/// The stamp of a file that holds `bytes`.
pub fn stamp_of(bytes: &[u8]) -> Stamp {
    Stamp::of(bytes)
}

pub fn load(path: &Path) -> Result<TextFile, LoadError> {
    let missing = |e: io::Error| match e.kind() {
        io::ErrorKind::NotFound => LoadError::Missing,
        _ => LoadError::Io(e),
    };
    let metadata = fs::metadata(path).map_err(missing)?;
    // Opening a pipe or a device could block for ever.
    if !metadata.is_file() {
        return Err(io::Error::other("not a file").into());
    }
    if metadata.len() > OPEN_LIMIT {
        return Err(LoadError::TooLarge(metadata.len()));
    }
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    File::open(path)
        .map_err(missing)?
        .take(OPEN_LIMIT + 1)
        .read_to_end(&mut bytes)?;
    // It may have grown since it was measured.
    if bytes.len() as u64 > OPEN_LIMIT {
        return Err(LoadError::TooLarge(bytes.len() as u64));
    }
    if bytes[..bytes.len().min(BINARY_PROBE)].contains(&0) {
        return Err(LoadError::NotText);
    }
    let stamp = Stamp::of(&bytes);
    let bom = bytes.starts_with(BOM);
    if bom {
        bytes.drain(..BOM.len());
    }
    let mut text = String::from_utf8(bytes).map_err(|_| LoadError::NotText)?;
    let eol = eol_of(&text);
    if eol == Eol::Crlf {
        text = text.replace("\r\n", "\n");
    }
    Ok(TextFile {
        text,
        eol,
        bom,
        stamp,
    })
}

/// `Lf` when there is no line break at all.
fn eol_of(text: &str) -> Eol {
    let crlf = text.matches("\r\n").count();
    let lone = text.matches('\n').count() - crlf;
    match (crlf, lone) {
        (0, _) => Eol::Lf,
        // Normalizing `\r\r\n` would lose a byte on the way back.
        (_, 0) if !text.contains("\r\r\n") => Eol::Crlf,
        _ => Eol::Mixed,
    }
}

/// The bytes to write: the file's own line endings, also for pasted ones.
fn encode(text: &str, eol: Eol, bom: bool) -> Vec<u8> {
    let text = match eol {
        Eol::Mixed => Cow::Borrowed(text),
        Eol::Lf => Cow::Owned(text.replace("\r\n", "\n")),
        Eol::Crlf => Cow::Owned(text.replace("\r\n", "\n").replace('\n', "\r\n")),
    };
    let mut bytes = Vec::with_capacity(BOM.len() + text.len());
    if bom {
        bytes.extend_from_slice(BOM);
    }
    bytes.extend_from_slice(text.as_bytes());
    bytes
}

/// The file a chain of symlinks ends at, which needn't exist.
fn follow(path: &Path) -> io::Result<PathBuf> {
    let mut path = path.to_path_buf();
    for _ in 0..40 {
        match fs::symlink_metadata(&path) {
            Ok(m) if m.is_symlink() => {
                let target = fs::read_link(&path)?;
                // An absolute target replaces the whole path.
                path = path.parent().unwrap_or(Path::new("")).join(target);
            }
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => return Ok(path),
        }
    }
    Err(io::Error::other("too many symbolic links"))
}

/// Fails unless the file still holds what `expected` describes.
fn check(path: &Path, expected: Option<&Stamp>) -> Result<(), SaveError> {
    let Some(expected) = expected else {
        return Ok(());
    };
    let missing = |e: io::Error| match e.kind() {
        io::ErrorKind::NotFound => SaveError::Missing,
        _ => SaveError::Io(e),
    };
    let metadata = fs::metadata(path).map_err(missing)?;
    if metadata.len() != expected.len || Stamp::of(&fs::read(path).map_err(missing)?) != *expected {
        return Err(SaveError::ChangedOnDisk);
    }
    Ok(())
}

/// `expected`: what the caller last saw on disk. `None` overwrites on purpose.
pub fn save(
    path: &Path,
    text: &str,
    eol: Eol,
    bom: bool,
    expected: Option<&Stamp>,
) -> Result<Stamp, SaveError> {
    let bytes = encode(text, eol, bom);
    save_bytes(path, &bytes, expected)?;
    Ok(Stamp::of(&bytes))
}

/// As [`save`], with the bytes as they are to be.
pub fn save_bytes(path: &Path, bytes: &[u8], expected: Option<&Stamp>) -> Result<(), SaveError> {
    let _saving = SAVING.lock().unwrap_or_else(|e| e.into_inner());
    let path = follow(path)?;
    check(&path, expected)?;
    let permissions = match fs::metadata(&path) {
        Ok(m) => Some(m.permissions()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return Err(e.into()),
    };
    // Renaming over it would get round the flag (and Windows can't).
    if permissions.as_ref().is_some_and(|p| p.readonly()) {
        return Err(
            io::Error::new(io::ErrorKind::PermissionDenied, "the file is read-only").into(),
        );
    }
    let mut name = OsString::from(".");
    name.push(
        path.file_name()
            .ok_or_else(|| io::Error::other("not a file"))?,
    );
    name.push(".trlui-tmp");
    let tmp = path.with_file_name(name);
    let written = replace(&path, &tmp, bytes, permissions, expected);
    // Gone already after a successful rename.
    if let Err(e) = fs::remove_file(&tmp)
        && e.kind() != io::ErrorKind::NotFound
    {
        tracing::warn!("couldn't delete {}: {e}", tmp.display());
    }
    written
}

/// Write `bytes` to `tmp` and rename it over `path`.
fn replace(
    path: &Path,
    tmp: &Path,
    bytes: &[u8],
    permissions: Option<fs::Permissions>,
    expected: Option<&Stamp>,
) -> Result<(), SaveError> {
    // A leftover may have other permissions, so it is never reused.
    match fs::remove_file(tmp) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e.into()),
        _ => {}
    }
    let mut file = OpenOptions::new().write(true).create_new(true).open(tmp)?;
    if let Some(permissions) = permissions {
        file.set_permissions(permissions)?;
    }
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    // Again, as writing took a while.
    check(path, expected)?;
    match fs::rename(tmp, path) {
        Ok(()) =>
        {
            #[cfg(unix)]
            if let Some(dir) = path.parent() {
                let _ = File::open(dir).and_then(|d| d.sync_all());
            }
        }
        Err(e) if is_held(&e) => {
            return in_place(path, tmp, |file| {
                file.write_all(bytes).and_then(|()| file.sync_all())
            });
        }
        Err(e) => return Err(e.into()),
    }
    Ok(())
}

/// Write into the file itself. A whole copy, `tmp`, is first set aside where no
/// later save removes it, as the file is cut to nothing while this runs.
fn in_place(
    path: &Path,
    tmp: &Path,
    write: impl FnOnce(&mut File) -> io::Result<()>,
) -> Result<(), SaveError> {
    let mut file = OpenOptions::new().write(true).open(path)?;
    let kept = set_aside(tmp, path);
    match file.set_len(0).and_then(|()| write(&mut file)) {
        Ok(()) => {
            if let Err(e) = fs::remove_file(&kept) {
                tracing::warn!("couldn't delete {}: {e}", kept.display());
            }
            Ok(())
        }
        Err(e) => Err(io::Error::new(
            e.kind(),
            format!("{e}. Your text was kept in {}", kept.display()),
        )
        .into()),
    }
}

/// Rename `tmp` to a name of its own beside `path`, and say where it is now.
fn set_aside(tmp: &Path, path: &Path) -> PathBuf {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let mut kept = path.with_file_name(format!(".{name}.trlui-recovered"));
    let mut n = 1;
    while kept.exists() {
        kept = path.with_file_name(format!(".{name}.trlui-recovered-{n}"));
        n += 1;
    }
    match fs::rename(tmp, &kept) {
        Ok(()) => kept,
        Err(_) => tmp.to_path_buf(),
    }
}

/// Another program has the file open in a way that forbids renaming over it.
fn is_held(e: &io::Error) -> bool {
    // Access denied, sharing violation, lock violation; or busy.
    let codes: &[i32] = if cfg!(windows) {
        &[5, 32, 33]
    } else {
        &[16, 26]
    };
    e.raw_os_error().is_some_and(|code| codes.contains(&code))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::{TempDir, tempdir};

    fn file(bytes: &[u8]) -> (TempDir, PathBuf) {
        let dir = tempdir().unwrap();
        let path = dir.path().join("a.txt");
        fs::write(&path, bytes).unwrap();
        (dir, path)
    }

    fn names(dir: &TempDir) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    /// Load, edit the text, and save what was loaded.
    fn edit(path: &Path, change: impl FnOnce(&str) -> String) -> Stamp {
        let f = load(path).unwrap();
        save(path, &change(&f.text), f.eol, f.bom, Some(&f.stamp)).unwrap()
    }

    #[test]
    fn files_round_trip_byte_for_byte() {
        for (bytes, eol, text) in [
            (&b"a\nb\n"[..], Eol::Lf, "a\nb\n"),
            (b"a\r\nb\r\n", Eol::Crlf, "a\nb\n"),
            (b"a\r\nb\r\nc", Eol::Crlf, "a\nb\nc"),
            (b"a\r\nb\nc\r\n", Eol::Mixed, "a\r\nb\nc\r\n"),
            // A doubled return can't be told apart once normalized.
            (b"a\r\r\nb\r\n", Eol::Mixed, "a\r\r\nb\r\n"),
            (b"a\rb\r\n", Eol::Crlf, "a\rb\n"),
            (b"no break", Eol::Lf, "no break"),
            (b"", Eol::Lf, ""),
            (b"\xef\xbb\xbfa\r\n", Eol::Crlf, "a\n"),
            (b"\xef\xbb\xbf", Eol::Lf, ""),
        ] {
            let (dir, path) = file(bytes);
            let f = load(&path).unwrap();
            assert_eq!((f.eol, f.text.as_str()), (eol, text), "{bytes:?}");
            assert_eq!(f.bom, bytes.starts_with(b"\xef\xbb\xbf"));
            let stamp = edit(&path, str::to_string);
            assert_eq!(fs::read(&path).unwrap(), bytes);
            assert_eq!(stamp, f.stamp);
            assert_eq!(names(&dir), ["a.txt"]);
        }
    }

    #[test]
    fn editing_one_line_changes_only_that_line() {
        let (_dir, path) = file(b"one\r\ntwo\r\nthree\r\n");
        edit(&path, |t| t.replace("two", "2"));
        assert_eq!(fs::read(&path).unwrap(), b"one\r\n2\r\nthree\r\n");
    }

    #[test]
    fn pasted_line_endings_take_the_files_kind() {
        let (_dir, path) = file(b"a\n");
        edit(&path, |t| format!("{t}b\r\nc\n"));
        assert_eq!(fs::read(&path).unwrap(), b"a\nb\nc\n");

        let (_dir, path) = file(b"a\r\n");
        edit(&path, |t| format!("{t}b\r\nc\n"));
        assert_eq!(fs::read(&path).unwrap(), b"a\r\nb\r\nc\r\n");

        let (_dir, path) = file(b"a\r\nb\n");
        edit(&path, |t| format!("{t}c\r\n"));
        assert_eq!(fs::read(&path).unwrap(), b"a\r\nb\nc\r\n");
    }

    #[test]
    fn other_than_utf8_text_is_refused() {
        let utf16: &[u8] = b"\xff\xfeh\0i\0\n\0";
        let png: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR";
        let latin1: &[u8] = b"caf\xe9\n";
        let mut late = vec![b'a'; 9000];
        late.push(0xff);
        for bytes in [utf16, png, latin1, &late] {
            let (_dir, path) = file(bytes);
            assert!(matches!(load(&path), Err(LoadError::NotText)), "{bytes:?}");
        }
    }

    #[test]
    fn size_limits() {
        let (_dir, path) = file(&vec![b'a'; OPEN_LIMIT as usize]);
        assert_eq!(load(&path).unwrap().stamp.len, OPEN_LIMIT);
        fs::write(&path, vec![b'a'; OPEN_LIMIT as usize + 1]).unwrap();
        assert!(matches!(load(&path), Err(LoadError::TooLarge(n)) if n == OPEN_LIMIT + 1));
        assert_eq!(FULL_LIMIT, 2 * 1024 * 1024);
        assert_eq!(OPEN_LIMIT, 20 * 1024 * 1024);
    }

    #[test]
    fn missing_and_folders() {
        let dir = tempdir().unwrap();
        assert!(matches!(
            load(&dir.path().join("no")),
            Err(LoadError::Missing)
        ));
        assert!(matches!(load(dir.path()), Err(LoadError::Io(_))));
    }

    #[test]
    fn a_file_changed_since_loading_is_left_alone() {
        let (dir, path) = file(b"mine\n");
        let f = load(&path).unwrap();
        // The same length, so only the content tells.
        fs::write(&path, b"them\n").unwrap();
        let result = save(&path, "new\n", f.eol, f.bom, Some(&f.stamp));
        assert!(matches!(result, Err(SaveError::ChangedOnDisk)));
        assert_eq!(fs::read(&path).unwrap(), b"them\n");
        assert_eq!(names(&dir), ["a.txt"]);
        // Overwriting on purpose.
        save(&path, "new\n", f.eol, f.bom, None).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"new\n");
    }

    #[test]
    fn a_deleted_file_is_not_recreated() {
        let (dir, path) = file(b"a\n");
        let f = load(&path).unwrap();
        fs::remove_file(&path).unwrap();
        let result = save(&path, "b\n", f.eol, f.bom, Some(&f.stamp));
        assert!(matches!(result, Err(SaveError::Missing)));
        assert!(names(&dir).is_empty());
        save(&path, "b\n", f.eol, f.bom, None).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"b\n");
    }

    #[test]
    fn a_leftover_temporary_file_is_replaced() {
        let (dir, path) = file(b"a\n");
        fs::write(dir.path().join(".a.txt.trlui-tmp"), "old").unwrap();
        edit(&path, |_| "b\n".into());
        assert_eq!(fs::read(&path).unwrap(), b"b\n");
        assert_eq!(names(&dir), ["a.txt"]);
    }

    #[cfg(unix)]
    #[test]
    fn permissions_are_kept() {
        use std::os::unix::fs::PermissionsExt;
        let (_dir, path) = file(b"a\n");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o751)).unwrap();
        edit(&path, |_| "b\n".into());
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o751
        );
    }

    #[test]
    // On Unix this lets anyone write, which a temporary file can bear.
    #[allow(clippy::permissions_set_readonly_false)]
    fn a_read_only_file_is_not_overwritten() {
        let (dir, path) = file(b"a\n");
        let mut permissions = fs::metadata(&path).unwrap().permissions();
        permissions.set_readonly(true);
        fs::set_permissions(&path, permissions.clone()).unwrap();
        let f = load(&path).unwrap();
        let result = save(&path, "b\n", f.eol, f.bom, Some(&f.stamp));
        assert!(matches!(result, Err(SaveError::Io(_))), "{result:?}");
        assert_eq!(fs::read(&path).unwrap(), b"a\n");
        assert_eq!(names(&dir), ["a.txt"]);
        permissions.set_readonly(false);
        fs::set_permissions(&path, permissions).unwrap();
    }

    /// Keep `path` open, sharing only what `share` names.
    #[cfg(windows)]
    fn hold(path: &Path, share: u32) -> fs::File {
        use std::os::windows::fs::OpenOptionsExt;
        fs::OpenOptions::new()
            .read(true)
            .share_mode(share)
            .open(path)
            .unwrap()
    }

    #[cfg(windows)]
    #[test]
    fn a_file_held_by_another_program_is_written_in_place() {
        const READ: u32 = 1;
        const WRITE: u32 = 2;
        let (dir, path) = file(b"a\n");
        let held = hold(&path, READ | WRITE);
        edit(&path, |_| "b\n".into());
        drop(held);
        assert_eq!(fs::read(&path).unwrap(), b"b\n");
        assert_eq!(names(&dir), ["a.txt"]);

        // Nothing may be written at all: an error, and no temporary file.
        let f = load(&path).unwrap();
        let held = hold(&path, READ);
        let result = save(&path, "c\n", f.eol, f.bom, Some(&f.stamp));
        drop(held);
        assert!(matches!(result, Err(SaveError::Io(_))), "{result:?}");
        assert_eq!(fs::read(&path).unwrap(), b"b\n");
        assert_eq!(names(&dir), ["a.txt"]);
    }

    #[test]
    fn a_write_in_place_keeps_a_whole_copy_that_no_later_save_removes() {
        let (dir, path) = file(b"a\n");
        let tmp = dir.path().join(".a.txt.trlui-tmp");
        fs::write(&tmp, "whole text\n").unwrap();
        let mut during = Vec::new();
        // As if the process ended while the file was being written.
        let written = in_place(&path, &tmp, |_| {
            during = names(&dir);
            Err(io::Error::other("ended"))
        });
        assert!(written.is_err());
        assert_eq!(during, [".a.txt.trlui-recovered", "a.txt"]);
        edit(&path, |_| "b\n".into());
        let kept = dir.path().join(".a.txt.trlui-recovered");
        assert_eq!(fs::read_to_string(kept).unwrap(), "whole text\n");
    }

    #[test]
    fn saves_of_one_file_at_once_do_not_disturb_each_other() {
        let (dir, path) = file(b"start\n");
        let texts: Vec<String> = (0..8).map(|n| format!("{n}").repeat(200_000)).collect();
        std::thread::scope(|scope| {
            for text in &texts {
                let path = &path;
                scope.spawn(move || {
                    for _ in 0..5 {
                        save(path, text, Eol::Lf, false, None).unwrap();
                    }
                });
            }
        });
        let written = fs::read_to_string(&path).unwrap();
        assert!(
            texts.contains(&written),
            "mixed or cut: {} bytes",
            written.len()
        );
        assert_eq!(names(&dir), ["a.txt"]);
    }

    #[cfg(windows)]
    #[test]
    fn the_text_is_kept_when_writing_in_place_fails() {
        let (dir, path) = file(b"a\n");
        // Renaming over it is refused, and the lock makes writing into it fail.
        let held = hold(&path, 1 | 2);
        held.lock().unwrap();
        let result = save(&path, "precious\n", Eol::Lf, false, None);
        drop(held);
        let Err(SaveError::Io(e)) = result else {
            panic!("{result:?}");
        };
        let kept = dir.path().join(".a.txt.trlui-recovered");
        assert!(e.to_string().contains(".a.txt.trlui-recovered"), "{e}");
        assert_eq!(fs::read(&kept).unwrap(), b"precious\n");
        assert_eq!(names(&dir), [".a.txt.trlui-recovered", "a.txt"]);
        // A later save leaves it alone.
        save(&path, "b\n", Eol::Lf, false, None).unwrap();
        assert_eq!(fs::read(&kept).unwrap(), b"precious\n");
    }

    #[test]
    fn a_symlink_stays_a_symlink() {
        let (dir, path) = file(b"a\n");
        let link = dir.path().join("link.txt");
        #[cfg(unix)]
        let linked = std::os::unix::fs::symlink("a.txt", &link).is_ok();
        #[cfg(windows)]
        let linked = std::os::windows::fs::symlink_file("a.txt", &link).is_ok();
        if !linked {
            eprintln!("skipping: cannot create symlinks");
            return;
        }
        edit(&link, |_| "b\n".into());
        assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
        assert_eq!(fs::read(&path).unwrap(), b"b\n");
        assert_eq!(names(&dir), ["a.txt", "link.txt"]);
    }
}
