//! Errors in plain words, with the raw git output kept for people who want it.

use std::fmt;

pub type Result<T> = std::result::Result<T, Error>;

/// What went wrong, in a form the interface can act on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// The user pressed cancel.
    Cancelled,
    /// The installed git program is missing.
    GitMissing,
    /// The folder is not a git repo.
    NotARepo,
    /// The repo's own settings can start programs and the user has not agreed.
    Untrusted,
    /// Git refused because the folder belongs to another user.
    OtherOwner,
    /// No name and email are set.
    IdentityMissing,
    /// The server refused the login, or none was available.
    Auth,
    /// The SSH server is not known yet, or its key changed.
    HostKey,
    /// The server could not be reached.
    Network,
    /// The repo or branch does not exist on the server.
    RemoteNotFound,
    /// The server has commits that we do not have.
    PushRejected,
    /// Local and remote both have new commits.
    Diverged,
    /// The action stopped with conflicts to resolve.
    Conflict,
    /// Local changes would be overwritten.
    WouldOverwrite,
    /// Another git program is using the repo.
    Locked,
    /// A hook refused the action.
    HookFailed,
    /// The files changed while the action was running.
    ChangedMeanwhile,
    /// A recovery point could not be saved, so nothing was done.
    RecoveryFailed,
    /// Perch does not support this and did nothing.
    Unsupported,
    /// The disk is full.
    DiskFull,
    /// Something in the request was not valid, such as a branch name.
    Invalid,
    /// A file could not be read or written.
    Io,
    /// Git failed for a reason we do not recognise.
    Git,
}

#[derive(Debug, Clone)]
pub struct Error {
    pub kind: Kind,
    /// One or two plain sentences.
    pub message: String,
    /// The raw git output. Empty when git was not involved.
    pub details: String,
}

impl Error {
    pub fn new(kind: Kind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            details: String::new(),
        }
    }

    pub fn with_details(mut self, details: impl Into<String>) -> Self {
        self.details = redact(&details.into());
        self
    }

    pub fn cancelled() -> Self {
        Self::new(Kind::Cancelled, "Cancelled.")
    }

    pub fn unsupported(message: impl Into<String>) -> Self {
        Self::new(Kind::Unsupported, message)
    }

    pub fn io(what: &str, err: &std::io::Error) -> Self {
        let kind = if err.raw_os_error() == Some(libc::ENOSPC) {
            Kind::DiskFull
        } else {
            Kind::Io
        };
        Self::new(kind, format!("{what}: {err}"))
    }

    /// Turns a failed git command into something a beginner can act on.
    pub fn from_git(command: &str, stderr: &str, stdout: &str) -> Self {
        let mut raw = stderr.trim_end().to_owned();
        if !stdout.trim().is_empty() {
            if !raw.is_empty() {
                raw.push('\n');
            }
            raw.push_str(stdout.trim_end());
        }
        let (kind, message) = explain(command, &raw);
        Self::new(kind, message).with_details(raw)
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Error {}

fn explain(command: &str, raw: &str) -> (Kind, String) {
    let has = |needle: &str| raw.contains(needle);
    let table: &[(&[&str], Kind, &str)] = &[
        (
            &["No space left on device", "Disk quota exceeded"],
            Kind::DiskFull,
            "The disk is full. Free some space and try again.",
        ),
        (
            &["detected dubious ownership"],
            Kind::OtherOwner,
            "This folder belongs to another user, so git will not open it.",
        ),
        (
            &["not a git repository"],
            Kind::NotARepo,
            "This folder is not a git repo.",
        ),
        (
            &[
                "Please tell me who you are",
                "empty ident name",
                "unable to auto-detect email",
                "no email was given",
                "no name was given",
            ],
            Kind::IdentityMissing,
            "Git needs your name and email before it can make a commit.",
        ),
        (
            &[
                "REMOTE HOST IDENTIFICATION HAS CHANGED",
                "Host key verification failed",
            ],
            Kind::HostKey,
            "Your computer does not recognise this SSH server, or its key has changed. Connect to it once with ssh in a terminal and check the key.",
        ),
        (
            &[
                "Permission denied (publickey",
                "Authentication failed",
                "could not read Username",
                "could not read Password",
                "terminal prompts disabled",
                "Invalid username or",
                "HTTP Basic: Access denied",
                "The requested URL returned error: 401",
                "The requested URL returned error: 403",
            ],
            Kind::Auth,
            "The server did not accept your login. For GitHub, run \u{201c}gh auth login\u{201d} and then \u{201c}gh auth setup-git\u{201d} in a terminal.",
        ),
        (
            &[
                "Could not resolve host",
                "Could not resolve hostname",
                "Connection refused",
                "Connection timed out",
                "Network is unreachable",
                "Failed to connect to",
                "Operation timed out",
                "early EOF",
                "the remote end hung up unexpectedly",
            ],
            Kind::Network,
            "The server could not be reached. Check your internet connection and try again.",
        ),
        (
            &[
                "Repository not found",
                "does not appear to be a git repository",
                "The requested URL returned error: 404",
                "couldn't find remote ref",
                "no such ref was fetched",
            ],
            Kind::RemoteNotFound,
            "The server has no repo or branch with that name, or you do not have access to it.",
        ),
        (
            // Only for a folder on this computer. git puts the path between.
            &["' does not exist"],
            Kind::RemoteNotFound,
            "There is no repo at this address. Check it for typing mistakes.",
        ),
        (
            &["stale info"],
            Kind::PushRejected,
            "Someone else has pushed since you last fetched, so nothing was overwritten. Fetch and look at their commits first.",
        ),
        (
            &["[rejected]", "(fetch first)", "(non-fast-forward)"],
            Kind::PushRejected,
            "The server has commits that you do not have yet. Pull them first, then push again.",
        ),
        (
            &["[remote rejected]", "pre-receive hook declined"],
            Kind::PushRejected,
            "The server refused the push. The branch may be protected.",
        ),
        (
            &[
                "Not possible to fast-forward",
                "Need to specify how to reconcile divergent branches",
                "have divergent branches",
            ],
            Kind::Diverged,
            "You and the server both have new commits, so they need to be merged.",
        ),
        (
            &[
                "would be overwritten by",
                "Your local changes to the following files",
                "contains modified or untracked files",
            ],
            Kind::WouldOverwrite,
            "This would overwrite changes that you have not committed. Commit or stash them first.",
        ),
        (
            &[
                "Automatic merge failed",
                "CONFLICT (",
                "after resolving the conflicts",
                "needs merge",
                "unmerged files",
            ],
            Kind::Conflict,
            "Some files were changed in both places. Choose which version to keep for each one.",
        ),
        (
            &[
                "index.lock",
                "Another git process seems to be running",
                "cannot lock ref",
                "could not lock config file",
            ],
            Kind::Locked,
            "Another git program is using this repo. Wait for it to finish and try again.",
        ),
        (
            &["hook declined", "hook failed", "hook exited"],
            Kind::HookFailed,
            "One of this repo's hooks stopped the action.",
        ),
    ];
    for (needles, kind, message) in table {
        if needles.iter().any(|n| has(n)) {
            return (*kind, (*message).to_owned());
        }
    }
    (
        Kind::Git,
        format!("Git could not finish \u{201c}{command}\u{201d}."),
    )
}

/// Removes logins from anything that may be shown, copied or logged.
///
/// Handles `scheme://user:password@host` and the token shapes used by GitHub
/// and GitLab.
pub fn redact(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find("://") {
        let (before, after) = rest.split_at(at + 3);
        out.push_str(before);
        let end = after
            .find(|c: char| c.is_whitespace() || matches!(c, '/' | '\'' | '"' | '?' | '#'))
            .unwrap_or(after.len());
        match after[..end].rfind('@') {
            Some(i) => {
                out.push_str("***");
                rest = &after[i..];
            }
            None => rest = after,
        }
    }
    out.push_str(rest);
    for prefix in [
        "ghp_",
        "gho_",
        "ghu_",
        "ghs_",
        "ghr_",
        "github_pat_",
        "glpat-",
    ] {
        let mut from = 0;
        while let Some(i) = out[from..].find(prefix) {
            let start = from + i + prefix.len();
            let len = out[start..]
                .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-'))
                .unwrap_or(out.len() - start);
            out.replace_range(start..start + len, "***");
            from = start + 3;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logins_never_reach_error_details() {
        let e = Error::from_git(
            "push",
            "fatal: unable to access 'https://me:hunter2@example.com/a.git/': The requested URL returned error: 403",
            "",
        );
        assert_eq!(e.kind, Kind::Auth);
        assert!(!e.details.contains("hunter2"), "{}", e.details);
        assert!(e.details.contains("https://***@example.com/a.git/"));
        assert_eq!(redact("token ghp_abc123XYZ end"), "token ghp_*** end");
        assert_eq!(
            redact("https://tok@h/x https://b@h"),
            "https://***@h/x https://***@h"
        );
        assert_eq!(redact("https://example.com/a@b"), "https://example.com/a@b");
    }

    #[test]
    fn password_with_an_at_sign_is_fully_removed() {
        assert_eq!(redact("https://me:p@ss@host/x"), "https://***@host/x");
    }

    #[test]
    fn common_failures_get_plain_words() {
        let k = |s: &str| Error::from_git("x", s, "").kind;
        assert_eq!(
            k("fatal: not a git repository (or any parent)"),
            Kind::NotARepo
        );
        assert_eq!(
            k("ssh: Could not resolve hostname github.com"),
            Kind::Network
        );
        assert_eq!(
            k(" ! [rejected] main -> main (fetch first)"),
            Kind::PushRejected
        );
        assert_eq!(
            k("fatal: Unable to create '/x/.git/index.lock': File exists."),
            Kind::Locked
        );
        assert_eq!(k("something new"), Kind::Git);
    }
}
