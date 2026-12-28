//! Opening a repo without running anything that lives in it.

use crate::error::{Error, Kind, Result};
use crate::git::Git;
use sha2::{Digest, Sha256};
use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub struct Repo {
    git: Git,
    root: PathBuf,
    git_dir: PathBuf,
    common_dir: PathBuf,
    sha256: bool,
    /// The risky settings that the user agreed to when it was opened.
    agreed: Option<String>,
}

/// A setting stored in the repo itself that makes git start a program.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RiskySetting {
    pub key: String,
    pub value: String,
}

/// The programs a repo's own settings would start, for the user to agree to.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TrustRequest {
    pub settings: Vec<RiskySetting>,
}

impl TrustRequest {
    /// Changes whenever the settings change, so an old yes does not cover them.
    pub fn fingerprint(&self) -> String {
        let mut h = Sha256::new();
        for s in &self.settings {
            for part in [&s.key, &s.value] {
                h.update((part.len() as u64).to_le_bytes());
                h.update(part.as_bytes());
            }
        }
        hex(&h.finalize())
    }
}

#[derive(Debug)]
pub enum Opened {
    Ready(Repo),
    /// Nothing has run yet. Ask, then call [`Repo::open`] with the fingerprint.
    NeedsTrust(TrustRequest),
}

/// What git was in the middle of doing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operation {
    Merge,
    Rebase,
    CherryPick,
    Revert,
    Bisect,
}

impl Repo {
    /// Finds the repo that contains `path`.
    pub fn open(path: &Path, trusted: Option<&str>) -> Result<Opened> {
        if !path.is_dir() {
            return Err(Error::new(Kind::NotARepo, "This folder does not exist."));
        }
        let here = Git::at(path);
        let git_dir = one_path(&here, "--absolute-git-dir").map_err(|e| {
            // Headrail tells git not to use a bare repo that it finds by chance,
            // and git before 2.45 means the inside of a .git folder by that too.
            if !e.details.contains("cannot use bare repository") {
                e
            } else if is_inside_git_folder(path) {
                inside_git_folder()
            } else {
                bare_repo()
            }
        })?;
        let bare = here.quiet(["rev-parse", "--is-bare-repository"]).checked()?.text();
        if bare == "true" {
            return Err(if is_inside_git_folder(path) { inside_git_folder() } else { bare_repo() });
        }
        let root = one_path(&here, "--show-toplevel").map_err(|_| inside_git_folder())?;
        // The setting core.worktree can name any folder, for example the user's
        // home. Submodules use it too, but there the folder points back.
        let points_back = root.join(".git").canonicalize().is_ok_and(|d| d == git_dir)
            || one_path(&Git::at(&root), "--absolute-git-dir").is_ok_and(|d| d == git_dir);
        if !points_back {
            return Err(Error::unsupported(format!(
                "This repo says that its files are in another folder, \u{201c}{}\u{201d}. Headrail does not open such repos, because discarding changes would delete files there.",
                root.display()
            )));
        }
        let common_dir = one_path(&here, "--git-common-dir")?;
        let common_dir =
            path.join(common_dir).canonicalize().map_err(|e| Error::io("The repo could not be opened", &e))?;
        let git = Git::at(&root);
        let request = risky_settings(&git)?;
        if !request.settings.is_empty() && trusted != Some(request.fingerprint().as_str()) {
            return Ok(Opened::NeedsTrust(request));
        }
        let agreed = (!request.settings.is_empty()).then(|| request.fingerprint());
        let format = git.quiet(["rev-parse", "--show-object-format"]).checked()?.text();
        Ok(Opened::Ready(Self { git, root, git_dir, common_dir, sha256: format == "sha256", agreed }))
    }

    /// For callers that have already handled trust.
    pub fn open_ready(path: &Path) -> Result<Self> {
        match Self::open(path, None)? {
            Opened::Ready(r) => Ok(r),
            Opened::NeedsTrust(_) => Err(Error::new(Kind::Untrusted, "This repo's own settings can start programs.")),
        }
    }

    pub(crate) fn agreed(&self) -> Option<&str> {
        self.agreed.as_deref()
    }

    pub fn git(&self) -> &Git {
        &self.git
    }
    pub fn root(&self) -> &Path {
        &self.root
    }
    pub fn git_dir(&self) -> &Path {
        &self.git_dir
    }
    /// The folder shared by all worktrees of this repo.
    pub fn common_dir(&self) -> &Path {
        &self.common_dir
    }
    pub fn is_sha256(&self) -> bool {
        self.sha256
    }
    pub fn name(&self) -> String {
        self.root.file_name().unwrap_or(self.root.as_os_str()).to_string_lossy().into_owned()
    }

    /// A short name for this working folder, for Headrail's own files.
    pub fn id(&self) -> String {
        use std::os::unix::ffi::OsStrExt;
        hex(&Sha256::digest(self.root.as_os_str().as_bytes()))[..16].to_owned()
    }

    pub fn operation(&self) -> Option<Operation> {
        let has = |n: &str| self.git_dir.join(n).exists();
        if has("rebase-merge") || has("rebase-apply") {
            Some(Operation::Rebase)
        } else if has("MERGE_HEAD") {
            Some(Operation::Merge)
        } else if has("CHERRY_PICK_HEAD") {
            Some(Operation::CherryPick)
        } else if has("REVERT_HEAD") {
            Some(Operation::Revert)
        } else if has("BISECT_LOG") {
            Some(Operation::Bisect)
        } else {
            None
        }
    }

    /// The current commit, or `None` in a repo without commits.
    pub fn head(&self) -> Result<Option<String>> {
        let o = self.git.quiet(["rev-parse", "--verify", "--quiet", "HEAD^{commit}"]).output()?;
        Ok(o.ok().then(|| o.text()))
    }

    /// The tree to compare with: the current commit's, or an empty one.
    pub fn head_tree(&self) -> Result<String> {
        let o = self.git.quiet(["rev-parse", "--verify", "--quiet", "HEAD^{tree}"]).output()?;
        if o.ok() { Ok(o.text()) } else { Ok(self.empty_tree()) }
    }

    pub fn empty_tree(&self) -> String {
        crate::object::id(self.sha256, "tree", b"")
    }

    pub fn null_oid(&self) -> String {
        "0".repeat(if self.sha256 { 64 } else { 40 })
    }
}

fn inside_git_folder() -> Error {
    Error::new(Kind::NotARepo, "This is the inside of a .git folder. Open the folder above it.")
}

fn bare_repo() -> Error {
    Error::unsupported("This is a bare repo. It has no working files, so there is nothing for Headrail to show.")
}

fn is_inside_git_folder(path: &Path) -> bool {
    path.canonicalize().is_ok_and(|p| p.components().any(|c| c.as_os_str() == ".git"))
}

fn one_path(git: &Git, what: &str) -> Result<PathBuf> {
    let mut out = git.quiet(["rev-parse", what]).checked()?.stdout;
    if out.last() == Some(&b'\n') {
        out.pop();
    }
    if out.is_empty() {
        return Err(Error::new(Kind::NotARepo, "This folder is not a git repo."));
    }
    Ok(PathBuf::from(OsString::from_vec(out)))
}

/// Reads the settings stored in the repo and keeps those that start programs.
/// Reading settings does not run anything.
fn risky_settings(git: &Git) -> Result<TrustRequest> {
    let out = git.quiet(["config", "--list", "--includes", "--show-scope", "-z"]).checked()?.stdout;
    let mut parts = out.split(|b| *b == 0);
    let mut settings = Vec::new();
    while let (Some(scope), Some(entry)) = (parts.next(), parts.next()) {
        if scope != b"local" && scope != b"worktree" {
            continue;
        }
        let entry = String::from_utf8_lossy(entry);
        let (key, value) = entry.split_once('\n').unwrap_or((&entry, "true"));
        if is_risky(key, value) {
            settings.push(RiskySetting { key: key.to_owned(), value: value.to_owned() });
        }
    }
    Ok(TrustRequest { settings })
}

fn is_risky(key: &str, value: &str) -> bool {
    let (section, rest) = key.split_once('.').unwrap_or((key, ""));
    let (sub, name) = rest.rsplit_once('.').map_or(("", rest), |(s, n)| (s, n));
    let set = !value.trim().is_empty();
    let is_bool =
        matches!(value.to_ascii_lowercase().as_str(), "true" | "false" | "yes" | "no" | "on" | "off" | "1" | "0" | "");
    match (section, name) {
        ("core", "fsmonitor") => !is_bool,
        ("core", "sshcommand" | "gitproxy" | "askpass" | "alternaterefscommand") => set,
        ("filter", "clean" | "smudge" | "process") => {
            // Exactly what `git lfs install --local` writes.
            let lfs = ["git-lfs clean -- %f", "git-lfs smudge -- %f", "git-lfs filter-process"];
            set && !(sub == "lfs" && lfs.contains(&value))
        }
        ("diff", "external" | "command" | "textconv") | ("merge", "driver") => set,
        ("credential", "helper") | ("gpg", "program" | "defaultkeycommand") => set,
        ("remote", "uploadpack" | "receivepack" | "vcs") => set,
        ("protocol", "allow") => value != "never",
        ("submodule", "update") => value.starts_with('!'),
        ("lfs", "path") => sub.starts_with("customtransfer.") && set,
        ("lfs", "clean" | "smudge") => sub.starts_with("extension.") && set,
        ("lfs", "standalonetransferagent") => set,
        ("hook", "command") => set,
        _ => false,
    }
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Tells folders with the same name apart.
pub(crate) fn short_hash(p: &Path) -> String {
    use std::os::unix::ffi::OsStrExt;
    hex(&Sha256::digest(p.as_os_str().as_bytes()))[..6].to_owned()
}
