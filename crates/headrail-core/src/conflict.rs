//! Files that were changed on both sides of a merge.

use crate::diff::{LineKind, TextDiff};
use crate::error::{Error, Kind, Result};
use crate::files::{self, Replacement};
use crate::git::{Cancel, OnLine};
use crate::path::{RepoPath, nul_list};
use crate::repo::{Operation, Repo};
use crate::snapshot::{IdCache, Point};
use crate::status::{Change, Conflict, FileChange};
use std::io::Read;
use std::ops::Range;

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

/// One place in a file that git could not combine, with the marks around it.
#[derive(Debug, PartialEq, Eq)]
struct Part {
    /// Counted from 1, like in a diff.
    lines: Range<u32>,
    whole: Range<usize>,
    ours: Range<usize>,
    theirs: Range<usize>,
}

/// Finds the conflicts in a file. One whose marks can be read in two ways,
/// because the text itself has a line of seven "=", is left out.
fn parts(text: &[u8]) -> Vec<Part> {
    struct Open {
        line: u32,
        at: usize,
        ours: usize,
        /// Where "ours" ends: at the old version, if git wrote that too.
        base: Option<usize>,
        middle: Option<Range<usize>>,
        clear: bool,
    }
    let mut found = Vec::new();
    let mut open: Option<Open> = None;
    let mut at = 0;
    for (i, raw) in text.split_inclusive(|c| *c == b'\n').enumerate() {
        let (from, number) = (at, i as u32 + 1);
        at += raw.len();
        let l = raw.strip_suffix(b"\n").unwrap_or(raw);
        let l = l.strip_suffix(b"\r").unwrap_or(l);
        let mark = |c: u8| l.len() >= 7 && l[..7].iter().all(|x| *x == c) && l.get(7).is_none_or(|x| *x == b' ');
        if mark(b'<') {
            let clear = open.is_none();
            open = Some(Open { line: number, at: from, ours: at, base: None, middle: None, clear });
        } else if let Some(o) = &mut open {
            if mark(b'|') && o.middle.is_none() {
                o.clear &= o.base.is_none();
                o.base = Some(from);
            } else if l == b"=======" {
                o.clear &= o.middle.is_none();
                o.middle = Some(from..at);
            } else if mark(b'>')
                && let Some(m) = o.middle.clone()
            {
                if o.clear {
                    found.push(Part {
                        lines: o.line..number + 1,
                        whole: o.at..at,
                        ours: o.ours..o.base.unwrap_or(m.start),
                        theirs: m.end..from,
                    });
                }
                open = None;
            }
        }
    }
    found
}

impl Repo {
    /// Takes one side for the conflicts in one block of the diff, and leaves
    /// the rest of the file as it is. Says how many conflicts are left.
    pub fn choose_side_in(
        &self,
        f: &FileChange,
        d: &TextDiff,
        block: usize,
        side: Side,
        cache: &IdCache,
        cancel: &Cancel,
    ) -> Result<(Point, usize)> {
        let changed = || Error::new(Kind::ChangedMeanwhile, "The file changed meanwhile. Look at it again first.");
        if !matches!(f.change, Change::Conflicted(_)) {
            return Err(Error::new(Kind::ChangedMeanwhile, "This file has no conflict any more."));
        }
        let h = d.hunks.get(block).ok_or_else(changed)?;
        let (point, scan) = self.save_recovery(
            &format!("Before choosing a version of {}", f.path.file_name()),
            std::slice::from_ref(&f.path),
            cache,
            cancel,
        )?;
        let stat = *scan.stats.get(&f.path).filter(|s| s.is_file()).ok_or_else(changed)?;
        let mut work = Vec::new();
        files::open_file(self.root(), &f.path)
            .and_then(|mut h| h.read_to_end(&mut work))
            .map_err(|e| Error::io("The file could not be read", &e))?;
        // It must still be what the user saw.
        let lines: Vec<&[u8]> = work.split(|c| *c == b'\n').collect();
        for i in h.lines.clone().filter(|i| d.lines[*i].kind != LineKind::Delete) {
            let now = lines.get(d.lines[i].new as usize - 1).ok_or_else(changed)?;
            if *now != d.bytes(i) && now.strip_suffix(b"\r") != Some(d.bytes(i)) {
                return Err(changed());
            }
        }
        let all = parts(&work);
        let here = h.new_start..h.new_start + h.new_count;
        let (take, left): (Vec<_>, Vec<_>) =
            all.into_iter().partition(|p| p.lines.start < here.end && here.start < p.lines.end);
        if take.is_empty() {
            return Err(Error::unsupported(
                "Headrail cannot tell the two versions apart here. Open the file in your editor.",
            ));
        }
        let mut r = Replacement::new(self.root(), &f.path, stat.git_mode())?;
        let mut at = 0;
        for p in take {
            r.write(&work[at..p.whole.start])?;
            r.write(&work[if side == Side::First { p.ours } else { p.theirs }])?;
            at = p.whole.end;
        }
        r.write(&work[at..])?;
        r.finish(Some(&stat))?;
        Ok((point, left.len()))
    }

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
            let stage = if side == Side::First { 2 } else { 3 };
            let list = self.index_entries_of(None)?;
            let e = list.iter().find(|e| e.path == f.path && e.stage == stage).ok_or_else(|| {
                Error::new(Kind::ChangedMeanwhile, "This version of the file is no longer there. Nothing was done.")
            })?;
            let mut r = Replacement::new(self.root(), &f.path, e.mode)?;
            let saved = scan.stats.get(&f.path);
            if e.mode == 0o120000 {
                r.finish_symlink(&self.git().quiet(["cat-file", "blob", &e.oid]).checked()?.stdout, saved)?;
            } else {
                self.write_filtered(&mut r, &f.path, &e.oid)?;
                r.finish(saved)?;
            }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conflicts_are_found_with_their_two_versions() {
        let text = b"a\n<<<<<<< HEAD\nours\n||||||| 123\nold\n=======\ntheirs\n>>>>>>> x\nb\r\n<<<<<<< HEAD\r\n=======\r\nt\r\n>>>>>>> x";
        let p = parts(text);
        let of = |r: &Range<usize>| std::str::from_utf8(&text[r.clone()]).unwrap();
        assert_eq!(p.len(), 2);
        assert_eq!((of(&p[0].ours), of(&p[0].theirs), p[0].lines.clone()), ("ours\n", "theirs\n", 2..9));
        assert_eq!((of(&p[1].ours), of(&p[1].theirs), p[1].lines.clone()), ("", "t\r\n", 10..14));
        // A heading underlined with seven "=" could be the middle as well.
        assert_eq!(parts(b"<<<<<<< a\nTitle\n=======\n=======\nx\n>>>>>>> b\n"), []);
        assert_eq!(parts(b"<<<<<<< a\nx\n=======\nno end\n"), []);
    }
}
