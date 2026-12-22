//! Files that were changed on both sides of a merge.

use crate::error::{Error, Kind, Result};
use crate::files;
use crate::git::{Cancel, OnLine};
use crate::path::{RepoPath, nul_list};
use crate::repo::{Operation, Repo};
use crate::snapshot::{IdCache, Point};
use crate::status::{Change, Conflict, FileChange};
use std::io::Read;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    /// What git calls "ours".
    First,
    /// What git calls "theirs".
    Second,
}

/// Names for both sides that need no git knowledge.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sides {
    pub first: String,
    pub second: String,
}

impl Side {
    /// Does choosing this side mean that the file is deleted?
    pub fn deletes(self, c: Conflict) -> bool {
        use Conflict::*;
        match self {
            Side::First => matches!(c, DeletedByUs | AddedByThem | BothDeleted),
            Side::Second => matches!(c, DeletedByThem | AddedByUs | BothDeleted),
        }
    }
}

impl Repo {
    pub fn sides(&self) -> Sides {
        let read = |n: &str| std::fs::read_to_string(self.git_dir().join(n)).ok().map(|s| s.trim().to_owned());
        let name = |id: Option<String>| -> Option<String> {
            let id = id?;
            let o = self
                .git()
                .quiet([
                    "for-each-ref",
                    "--count=1",
                    "--format=%(refname:short)",
                    "--points-at",
                    id.lines().next()?,
                    "refs/heads/",
                    "refs/remotes/",
                ])
                .output()
                .ok()?;
            Some(o.text()).filter(|s| !s.is_empty())
        };
        let here = {
            let o = self.git().quiet(["symbolic-ref", "--quiet", "--short", "HEAD"]).output().ok();
            o.filter(|o| o.ok()).map_or_else(|| "your version".to_owned(), |o| format!("{} (yours)", o.text()))
        };
        match self.operation() {
            // While rebasing, git swaps the two sides.
            Some(Operation::Rebase) => Sides {
                first: name(read("rebase-merge/onto").or_else(|| read("rebase-apply/onto")))
                    .map_or("the server's version".into(), |n| format!("{n} (theirs)")),
                second: "your commit (yours)".into(),
            },
            Some(Operation::Merge) => Sides {
                first: here,
                second: name(read("MERGE_HEAD"))
                    .map_or("the other branch (theirs)".into(), |n| format!("{n} (theirs)")),
            },
            Some(Operation::CherryPick) => Sides { first: here, second: "the copied commit".into() },
            Some(Operation::Revert) => Sides { first: here, second: "the version before that commit".into() },
            _ => Sides { first: here, second: "the stashed version".into() },
        }
    }

    /// Takes one side for a whole file and marks the conflict as solved.
    pub fn choose_side(&self, f: &FileChange, side: Side, cache: &IdCache, cancel: &Cancel) -> Result<Point> {
        let Change::Conflicted(c) = f.change else {
            return Err(Error::new(Kind::ChangedMeanwhile, "This file has no conflict any more."));
        };
        let (point, scan) = self.save_recovery(
            &format!("Before choosing a version of {}", f.path.file_name()),
            std::slice::from_ref(&f.path),
            cache,
            cancel,
        )?;
        if side.deletes(c) {
            files::remove(self.root(), &f.path, scan.stats.get(&f.path))?;
        } else {
            files::expect_unchanged(self.root(), &f.path, scan.stats.get(&f.path))?;
            let stage = if side == Side::First { "--stage=2" } else { "--stage=3" };
            self.git()
                .quiet(["checkout-index", "--force", stage, "-z", "--stdin"])
                .stdin(nul_list([&f.path]))
                .checked()?;
        }
        self.mark_solved(f)?;
        Ok(point)
    }

    /// Undoes [`Repo::choose_side`]: the file and its conflict are back.
    pub fn reopen_conflict(&self, path: &RepoPath, before: &Point, cache: &IdCache, cancel: &Cancel) -> Result<Point> {
        // Git remembers the versions of a conflict until the merge is over.
        self.git().user(["update-index", "--unresolve", "--"]).arg(path.as_os_str()).checked()?;
        let open =
            self.status(cancel)?.files.iter().any(|f| f.path == *path && matches!(f.change, Change::Conflicted(_)));
        if !open {
            return Err(Error::new(Kind::ChangedMeanwhile, "This conflict cannot be opened again."));
        }
        let r = self.restore(before, Some(std::slice::from_ref(path)), cache, cancel)?;
        match r.skipped.into_iter().next() {
            Some((_, why)) => Err(Error::new(Kind::Io, why)),
            None => Ok(r.recovery),
        }
    }

    /// Does the file still have the marks that git puts around conflicts?
    pub fn has_conflict_marks(&self, f: &FileChange) -> Result<bool> {
        let Ok(mut h) = files::open_file(self.root(), &f.path) else {
            return Ok(false);
        };
        let mut b = Vec::new();
        h.by_ref()
            .take(crate::diff::HUGE as u64)
            .read_to_end(&mut b)
            .map_err(|e| Error::io("The file could not be read", &e))?;
        let mut open = false;
        for l in b.split(|c| *c == b'\n') {
            open |= l.starts_with(b"<<<<<<< ");
            if open && l.starts_with(b">>>>>>> ") {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Accepts the file as it is on disk now.
    pub fn mark_solved(&self, f: &FileChange) -> Result<()> {
        self.git()
            .quiet(["update-index", "--add", "--remove", "-z", "--stdin"])
            .stdin(nul_list([&f.path]))
            .checked()
            .map(|_| ())
    }

    /// Finishes a merge, rebase, cherry-pick or revert after all conflicts are
    /// solved. Returns false when a rebase stopped at the next conflict.
    pub fn continue_operation(&self, cancel: &Cancel, on_line: OnLine<'_>) -> Result<bool> {
        let s = self.status(cancel)?;
        if s.conflicts() > 0 {
            return Err(Error::new(Kind::Conflict, "Some files still have conflicts."));
        }
        // Edits made while solving belong to the result.
        let edited: Vec<_> = s
            .files
            .iter()
            .filter(|f| !f.untracked && f.unsupported.is_none() && f.change != Change::Submodule)
            .map(|f| &f.path)
            .collect();
        if !edited.is_empty() {
            self.git()
                .quiet(["update-index", "--add", "--remove", "-z", "--stdin"])
                .stdin(nul_list(edited))
                .checked()?;
        }
        let args: &[&str] = match s.operation {
            Some(Operation::Merge) => &["commit", "--no-edit"],
            Some(Operation::Rebase) => &["rebase", "--continue"],
            Some(Operation::CherryPick) => &["cherry-pick", "--continue"],
            Some(Operation::Revert) => &["revert", "--continue"],
            _ => return Ok(true),
        };
        match self.git().user(args).cancel(cancel).with_progress(on_line) {
            Ok(_) => Ok(true),
            Err(e)
                if e.kind != Kind::Cancelled
                    && self.operation() == Some(Operation::Rebase)
                    && self.status(cancel)?.conflicts() > 0 =>
            {
                Ok(false)
            }
            Err(e) => Err(e),
        }
    }

    /// Stops the operation and goes back to before it started.
    pub fn abort_operation(&self, cache: &IdCache, cancel: &Cancel) -> Result<Point> {
        let name = match self.operation() {
            Some(Operation::Merge) => "merge",
            Some(Operation::Rebase) => "rebase",
            Some(Operation::CherryPick) => "cherry-pick",
            Some(Operation::Revert) => "revert",
            Some(Operation::Bisect) | None => {
                return Err(Error::unsupported("There is no merge to stop."));
            }
        };
        let (point, _) = self.save_recovery(&format!("Before stopping the {name}"), &[], cache, cancel)?;
        self.git().user([name, "--abort"]).checked()?;
        Ok(point)
    }
}
