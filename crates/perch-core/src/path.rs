//! File names inside a repo. Git allows any bytes except NUL, so these are
//! bytes and not text.

use std::ffi::OsStr;
use std::fmt;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RepoPath(Box<[u8]>);

impl RepoPath {
    pub fn new(bytes: &[u8]) -> Self {
        Self(bytes.into())
    }
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
    pub fn as_os_str(&self) -> &OsStr {
        OsStr::from_bytes(&self.0)
    }
    pub fn on_disk(&self, root: &Path) -> PathBuf {
        root.join(self.as_os_str())
    }
    /// The file name without its folder, safe to show.
    pub fn file_name(&self) -> String {
        show(self.0.rsplit(|b| *b == b'/').next().unwrap_or(&self.0))
    }
    /// The folder without a trailing slash, or an empty string.
    pub fn folder(&self) -> String {
        match self.0.iter().rposition(|b| *b == b'/') {
            Some(i) => show(&self.0[..i]),
            None => String::new(),
        }
    }
    pub fn extension(&self) -> Option<&str> {
        self.as_path().extension().and_then(OsStr::to_str)
    }
    pub fn as_path(&self) -> &Path {
        Path::new(self.as_os_str())
    }
    /// True when joining this to a folder cannot lead outside of it.
    pub fn is_safe(&self) -> bool {
        !self.0.is_empty()
            && !self.0.contains(&0)
            && self.0.split(|b| *b == b'/').all(|part| {
                !part.is_empty()
                    && part != b"."
                    && part != b".."
                    && !part.eq_ignore_ascii_case(b".git")
            })
    }
}

/// Makes bytes safe to show: control characters become visible symbols, and
/// characters that reorder text are escaped so a name cannot pretend to be
/// something else.
fn show(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len());
    for c in String::from_utf8_lossy(bytes).chars() {
        match c {
            '\0'..='\x1f' => out.push(char::from_u32(0x2400 + c as u32).unwrap_or('?')),
            '\x7f' => out.push('\u{2421}'),
            '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' => {
                out.push_str(&format!("<U+{:04X}>", c as u32))
            }
            _ => out.push(c),
        }
    }
    out
}

impl fmt::Display for RepoPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&show(&self.0))
    }
}

impl fmt::Debug for RepoPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}", String::from_utf8_lossy(&self.0))
    }
}

impl From<&str> for RepoPath {
    fn from(s: &str) -> Self {
        Self::new(s.as_bytes())
    }
}

/// Joins paths for commands that read a NUL separated list.
pub fn nul_list<'a>(paths: impl IntoIterator<Item = &'a RepoPath>) -> Vec<u8> {
    let mut v = Vec::new();
    for p in paths {
        v.extend_from_slice(p.as_bytes());
        v.push(0);
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_that_could_mislead_are_made_visible() {
        assert_eq!(RepoPath::from("a\nb").to_string(), "a\u{240a}b");
        assert_eq!(
            RepoPath::from("cod\u{202e}exe.txt").to_string(),
            "cod<U+202E>exe.txt"
        );
        assert_eq!(RepoPath::new(b"x/\xff").file_name(), "\u{fffd}");
        assert_eq!(RepoPath::from("a/b/c.rs").folder(), "a/b");
    }

    #[test]
    fn paths_cannot_leave_the_repo() {
        for bad in [
            "",
            "/etc/passwd",
            "../x",
            "a/../../x",
            "a//b",
            ".git/config",
            "a/.GIT/x",
            "./a",
        ] {
            assert!(!RepoPath::from(bad).is_safe(), "{bad}");
        }
        for good in ["a", "-rf", "a/..b", ".gitignore", " ", "a\nb"] {
            assert!(RepoPath::from(good).is_safe(), "{good}");
        }
    }
}
