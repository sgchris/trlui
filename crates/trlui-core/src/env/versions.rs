//! Tool version parsing and minimum-version checks.

use std::fmt;

pub const MIN_GIT: Version = Version::new(2, 36, 0);
pub const MIN_CLAUDE: Version = Version::new(2, 1, 352);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Version {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
}

impl Version {
    pub const fn new(major: u32, minor: u32, patch: u32) -> Self {
        Self {
            major,
            minor,
            patch,
        }
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// Find the first `X.Y` or `X.Y.Z` run of digits in `s` (missing patch = 0).
pub fn first_semver(s: &str) -> Option<Version> {
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_digit()
            && (i == 0 || !bytes[i - 1].is_ascii_alphanumeric() || matches!(bytes[i - 1], b'v' | b'V'))
        {
            let mut parts: Vec<u32> = Vec::new();
            let mut j = i;
            loop {
                let start = j;
                while j < bytes.len() && bytes[j].is_ascii_digit() {
                    j += 1;
                }
                if start == j {
                    break;
                }
                match s[start..j].parse::<u32>() {
                    Ok(n) => parts.push(n),
                    Err(_) => break,
                }
                if parts.len() == 3 || !(j + 1 < bytes.len() && bytes[j] == b'.') {
                    break;
                }
                j += 1;
            }
            if parts.len() >= 2 {
                return Some(Version::new(parts[0], parts[1], parts.get(2).copied().unwrap_or(0)));
            }
            i = j.max(i + 1);
        } else if bytes[i].is_ascii_digit() {
            // Digits glued to letters (e.g. `abc1.2.3`): skip the whole run.
            while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'.') {
                i += 1;
            }
        } else {
            i += 1;
        }
    }
    None
}

/// Parse `git version X.Y.Z[...]`.
pub fn parse_git_version(output: &str) -> Option<Version> {
    let rest = output.trim().strip_prefix("git version")?;
    first_semver(rest)
}

/// Parse the first semver-like `X.Y.Z` in `claude --version` output.
pub fn parse_claude_version(output: &str) -> Option<Version> {
    first_semver(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn git_parsing() {
        assert_eq!(
            parse_git_version("git version 2.43.0\n"),
            Some(Version::new(2, 43, 0))
        );
        assert_eq!(
            parse_git_version("git version 2.45.1.windows.1"),
            Some(Version::new(2, 45, 1))
        );
        assert_eq!(
            parse_git_version("git version 2.39.5 (Apple Git-154)"),
            Some(Version::new(2, 39, 5))
        );
        assert_eq!(parse_git_version("hello 2.40.0"), None);
    }

    #[test]
    fn claude_parsing() {
        assert_eq!(
            parse_claude_version("2.1.352 (Claude Code)"),
            Some(Version::new(2, 1, 352))
        );
        assert_eq!(
            parse_claude_version("Claude Code v2.1.400"),
            Some(Version::new(2, 1, 400))
        );
        assert_eq!(parse_claude_version("no version"), None);
    }

    #[test]
    fn boundaries() {
        assert!(Version::new(2, 35, 9) < MIN_GIT);
        assert!(Version::new(2, 36, 0) >= MIN_GIT);
        assert!(Version::new(2, 1, 351) < MIN_CLAUDE);
        assert!(Version::new(2, 1, 352) >= MIN_CLAUDE);
        assert!(Version::new(3, 0, 0) > MIN_CLAUDE);
    }
}
