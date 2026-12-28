//! A name being typed into a row of the tree, and what is wrong with it.

use std::path::PathBuf;

use gpui::{Entity, SharedString, Subscription};
use gpui_component::input::InputState;
use trlui_code::fs_ops::check_name;
use trlui_code::tree::Entry;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    New { parent: PathBuf, folder: bool },
    Rename { path: PathBuf, folder: bool },
}

pub struct NameInput {
    pub target: Target,
    pub input: Entity<InputState>,
    pub problem: Option<SharedString>,
    /// The change is being made on disk.
    pub busy: bool,
    pub _subscription: Subscription,
}

/// Where `name` would put the item; `None` when that changes nothing.
/// `siblings` is what the folder holds, as far as it is listed.
pub fn destination(
    target: &Target,
    name: &str,
    siblings: Option<&[Entry]>,
) -> Result<Option<PathBuf>, SharedString> {
    if name.is_empty() {
        return Err("Enter a name".into());
    }
    match target {
        Target::New { parent, .. } => {
            // `a/b/c.rs` makes the folders on the way.
            let parts: Vec<&str> = name.split('/').collect();
            for part in &parts {
                check_name(part)?;
            }
            if let [only] = parts[..]
                && taken(siblings, only, None)
            {
                return Err(EXISTS.into());
            }
            let mut path = parent.clone();
            path.extend(parts);
            Ok(Some(path))
        }
        Target::Rename { path, .. } => {
            let old = path.file_name().map(|n| n.to_string_lossy());
            if old.as_deref() == Some(name) {
                return Ok(None);
            }
            check_name(name)?;
            if taken(siblings, name, old.as_deref()) {
                return Err(EXISTS.into());
            }
            Ok(Some(path.with_file_name(name)))
        }
    }
}

const EXISTS: &str = "A file or folder with this name already exists";

/// Whether an item other than `renamed` has this name.
fn taken(siblings: Option<&[Entry]>, name: &str, renamed: Option<&str>) -> bool {
    // As the usual disk of each system compares them.
    let same = |other: &str| {
        if cfg!(target_os = "linux") {
            other == name
        } else {
            other.to_lowercase() == name.to_lowercase()
        }
    };
    siblings
        .into_iter()
        .flatten()
        .any(|e| Some(e.name.as_str()) != renamed && same(&e.name))
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    fn entry(name: &str, is_dir: bool) -> Entry {
        Entry {
            name: name.into(),
            is_dir,
            is_symlink: false,
        }
    }

    fn there() -> Vec<Entry> {
        vec![entry("src", true), entry("a.rs", false)]
    }

    fn new_in_r() -> Target {
        Target::New {
            parent: "/r".into(),
            folder: false,
        }
    }

    fn rename_a() -> Target {
        Target::Rename {
            path: Path::new("/r").join("a.rs"),
            folder: false,
        }
    }

    fn to(target: Target, name: &str) -> Result<Option<PathBuf>, SharedString> {
        destination(&target, name, Some(&there()))
    }

    #[test]
    fn a_new_name_may_name_folders_on_the_way() {
        let at = |below: &str| Ok(Some(Path::new("/r").join(below)));
        assert_eq!(to(new_in_r(), "b.rs"), at("b.rs"));
        assert_eq!(to(new_in_r(), "a/b/c.rs"), at("a/b/c.rs"));
        // Into a folder that is there.
        assert_eq!(to(new_in_r(), "src/b.rs"), at("src/b.rs"));
    }

    #[test]
    fn a_bad_new_name_says_why() {
        for name in ["", ".", "..", "a//b", "/a", "a/", "x/../y", "a.rs", "src"] {
            assert!(to(new_in_r(), name).is_err(), "{name:?}");
        }
    }

    #[test]
    fn renaming_to_the_same_name_changes_nothing() {
        assert_eq!(to(rename_a(), "a.rs"), Ok(None));
        assert_eq!(
            to(rename_a(), "b.rs"),
            Ok(Some(Path::new("/r").join("b.rs")))
        );
        for name in ["", "x/y.rs", "src", ".."] {
            assert!(to(rename_a(), name).is_err(), "{name:?}");
        }
    }

    #[test]
    fn only_the_case_of_a_name_can_be_changed() {
        assert_eq!(
            to(rename_a(), "A.rs"),
            Ok(Some(Path::new("/r").join("A.rs")))
        );
        // Another item is taken without regard to case where the disk does that.
        assert_eq!(
            to(rename_a(), "SRC").is_err(),
            cfg!(not(target_os = "linux"))
        );
    }
}
