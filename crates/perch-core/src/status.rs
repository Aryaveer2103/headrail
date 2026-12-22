//! What is different between the last commit and the working files.
//!
//! As in GitHub Desktop there is no staging area to learn: files that were
//! staged elsewhere show up like any other change, and stay staged.

use crate::error::{Error, Result};
use crate::git::Cancel;
use crate::path::RepoPath;
use crate::repo::{Operation, Repo};
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Change {
    New,
    Modified,
    Deleted,
    /// For example a file that became a symlink.
    TypeChanged,
    Submodule,
    Conflicted(Conflict),
}

/// Who did what, from git's point of view: "we" are the current branch.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Conflict {
    BothModified,
    BothAdded,
    BothDeleted,
    AddedByUs,
    AddedByThem,
    DeletedByUs,
    DeletedByThem,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileChange {
    pub path: RepoPath,
    pub change: Change,
    /// Git does not follow this file yet.
    pub untracked: bool,
    /// The file is in the last commit but no longer in the index.
    pub removed_from_index: bool,
    pub head_mode: u32,
    pub head_oid: String,
    /// Zero when the file is gone.
    pub work_mode: u32,
    /// Why Perch leaves this one alone, in plain words.
    pub unsupported: Option<&'static str>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Head {
    Branch(String),
    /// A single commit is checked out and no branch.
    Detached,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Upstream {
    /// For example `origin/main`.
    pub name: String,
    pub ahead: u32,
    pub behind: u32,
    /// The branch was deleted on the server.
    pub gone: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Status {
    pub head: Head,
    /// `None` before the first commit.
    pub commit: Option<String>,
    pub upstream: Option<Upstream>,
    pub stashes: u32,
    pub files: Vec<FileChange>,
    pub operation: Option<Operation>,
}

impl Status {
    pub fn conflicts(&self) -> usize {
        self.files
            .iter()
            .filter(|f| matches!(f.change, Change::Conflicted(_)))
            .count()
    }
    pub fn branch(&self) -> Option<&str> {
        match &self.head {
            Head::Branch(b) => Some(b),
            Head::Detached => None,
        }
    }
}

const NESTED: &str = "This folder is a separate git repo. Open it on its own to see its changes.";

impl Repo {
    pub fn status(&self, cancel: &Cancel) -> Result<Status> {
        // Submodules are not entered: that would use their own settings.
        let out = self
            .git()
            .quiet([
                "status",
                "--porcelain=v2",
                "-z",
                "--branch",
                "--show-stash",
                "--untracked-files=all",
                "--ignore-submodules=dirty",
                "--no-renames",
                "--ahead-behind",
            ])
            .cancel(cancel)
            .checked()?
            .stdout;
        let mut s = parse(&out)?;
        s.operation = self.operation();
        self.drop_unchanged(&mut s)?;
        Ok(s)
    }

    /// A file can be staged and then changed back. It has two differences for
    /// git but none for the user.
    fn drop_unchanged(&self, s: &mut Status) -> Result<()> {
        let both: Vec<_> = s
            .files
            .iter()
            .filter(|f| {
                f.unsupported == Some(CHECK)
                    && f.head_mode == f.work_mode
                    && f.head_mode != 0o120000
            })
            .map(|f| f.path.clone())
            .collect();
        for f in &mut s.files {
            if f.unsupported == Some(CHECK) {
                f.unsupported = None;
            }
        }
        for p in both {
            let o = self
                .git()
                .quiet(["hash-object", "--"])
                .arg(p.as_os_str())
                .output()?;
            if o.ok() {
                let oid = o.text();
                s.files.retain(|f| f.path != p || f.head_oid != oid);
            }
        }
        Ok(())
    }

    /// The paths among `paths` that the ignore rules would hide right now.
    pub fn ignored(&self, paths: &[RepoPath]) -> Result<Vec<RepoPath>> {
        if paths.is_empty() {
            return Ok(Vec::new());
        }
        let list: Vec<u8> = paths
            .iter()
            .flat_map(|p| [b"./", p.as_bytes(), b"\0"].concat())
            .collect();
        let o = self
            .git()
            .quiet(["check-ignore", "-z", "--stdin"])
            .without_literal_paths()
            .stdin(list)
            .output()?;
        if o.code > 1 {
            return Err(Error::from_git("git check-ignore", &o.stderr, ""));
        }
        Ok(o.stdout
            .split(|b| *b == 0)
            .filter_map(|p| p.strip_prefix(b"./"))
            .map(RepoPath::new)
            .collect())
    }
}

/// Internal mark for files that need the check in `drop_unchanged`.
const CHECK: &str = "\0check";

fn mode(s: &[u8]) -> u32 {
    std::str::from_utf8(s)
        .ok()
        .and_then(|s| u32::from_str_radix(s, 8).ok())
        .unwrap_or(0)
}

fn parse(out: &[u8]) -> Result<Status> {
    let bad = || {
        Error::new(
            crate::error::Kind::Git,
            "Git gave an answer that Perch does not understand.",
        )
    };
    let mut s = Status {
        head: Head::Detached,
        commit: None,
        upstream: None,
        stashes: 0,
        files: Vec::new(),
        operation: None,
    };
    let mut by_path: HashMap<RepoPath, usize> = HashMap::new();
    let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
    for rec in out.split(|b| *b == 0).filter(|r| !r.is_empty()) {
        let file = match rec[0] {
            b'#' => {
                let line = text(rec);
                let (key, value) = line[2..].split_once(' ').ok_or_else(bad)?;
                match key {
                    "branch.oid" if value != "(initial)" => s.commit = Some(value.to_owned()),
                    "branch.head" if value != "(detached)" => {
                        s.head = Head::Branch(value.to_owned())
                    }
                    "branch.upstream" => {
                        s.upstream = Some(Upstream {
                            name: value.to_owned(),
                            ahead: 0,
                            behind: 0,
                            gone: true,
                        })
                    }
                    "branch.ab" => {
                        let (a, b) = value.split_once(' ').ok_or_else(bad)?;
                        if let Some(u) = &mut s.upstream {
                            u.gone = false;
                            u.ahead = a.trim_start_matches('+').parse().unwrap_or(0);
                            u.behind = b.trim_start_matches('-').parse().unwrap_or(0);
                        }
                    }
                    "stash" => s.stashes = value.parse().unwrap_or(0),
                    _ => {}
                }
                continue;
            }
            b'1' => {
                let f: Vec<&[u8]> = rec.splitn(9, |b| *b == b' ').collect();
                if f.len() != 9 {
                    return Err(bad());
                }
                let (head_mode, index_mode, work_mode) = (mode(f[3]), mode(f[4]), mode(f[5]));
                let (x, y) = (f[1][0], f[1][1]);
                // Staged as new and then deleted: the user sees no change.
                if head_mode == 0 && work_mode == 0 {
                    continue;
                }
                let change = if f[2][0] == b'S' || head_mode == 0o160000 || work_mode == 0o160000 {
                    Change::Submodule
                } else if head_mode == 0 {
                    Change::New
                } else if work_mode == 0 || y == b'D' || index_mode == 0 {
                    Change::Deleted
                } else if head_mode & 0o170000 != work_mode & 0o170000 {
                    Change::TypeChanged
                } else {
                    Change::Modified
                };
                FileChange {
                    path: RepoPath::new(f[8]),
                    change,
                    untracked: false,
                    removed_from_index: index_mode == 0,
                    head_mode,
                    head_oid: text(f[6]),
                    work_mode: if change == Change::Deleted {
                        0
                    } else {
                        work_mode
                    },
                    unsupported: (change == Change::Modified && x != b'.' && y != b'.')
                        .then_some(CHECK),
                }
            }
            b'u' => {
                let f: Vec<&[u8]> = rec.splitn(11, |b| *b == b' ').collect();
                if f.len() != 11 {
                    return Err(bad());
                }
                let c = match f[1] {
                    b"DD" => Conflict::BothDeleted,
                    b"AU" => Conflict::AddedByUs,
                    b"UD" => Conflict::DeletedByThem,
                    b"UA" => Conflict::AddedByThem,
                    b"DU" => Conflict::DeletedByUs,
                    b"AA" => Conflict::BothAdded,
                    _ => Conflict::BothModified,
                };
                FileChange {
                    path: RepoPath::new(f[10]),
                    change: Change::Conflicted(c),
                    untracked: false,
                    removed_from_index: false,
                    head_mode: mode(f[4]),
                    head_oid: text(f[8]),
                    work_mode: mode(f[6]),
                    unsupported: None,
                }
            }
            b'?' => {
                let mut p = &rec[2..];
                let nested = p.last() == Some(&b'/');
                if nested {
                    p = &p[..p.len() - 1];
                }
                FileChange {
                    path: RepoPath::new(p),
                    change: Change::New,
                    untracked: true,
                    removed_from_index: false,
                    head_mode: 0,
                    head_oid: String::new(),
                    work_mode: 0o100644,
                    unsupported: nested.then_some(NESTED),
                }
            }
            _ => continue,
        };
        // `git rm --cached` gives two records for one file. The file is still
        // on disk, so for the user it is at most modified.
        if let Some(&i) = by_path.get(&file.path) {
            let old: &mut FileChange = &mut s.files[i];
            if file.untracked && old.removed_from_index {
                old.change = Change::Modified;
                old.work_mode = old.head_mode;
                old.unsupported = Some(CHECK);
            }
            continue;
        }
        by_path.insert(file.path.clone(), s.files.len());
        s.files.push(file);
    }
    s.files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(s)
}
