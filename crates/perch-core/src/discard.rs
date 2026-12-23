//! Throwing changes away. A recovery point always comes first.

use crate::diff::{TextDiff, without_selected};
use crate::error::{Error, Kind, Result};
use crate::files::{self, Replacement};
use crate::git::Cancel;
use crate::path::{RepoPath, nul_list};
use crate::repo::Repo;
use crate::snapshot::{IdCache, Point, Scan, crash_point};
use crate::status::{Change, FileChange};
use std::io::Read;

impl Repo {
    /// Takes whole files back to the last commit. New files are deleted.
    pub fn discard_files(&self, chosen: &[FileChange], cache: &IdCache, cancel: &Cancel) -> Result<Point> {
        for f in chosen {
            if let Some(why) = f.unsupported {
                return Err(Error::unsupported(format!("\u{201c}{}\u{201d}: {why}", f.path)));
            }
            match f.change {
                Change::Submodule => {
                    return Err(Error::unsupported(format!(
                        "\u{201c}{}\u{201d} is a submodule. Perch does not change submodules, so nothing was discarded.",
                        f.path
                    )));
                }
                Change::Conflicted(_) => {
                    return Err(Error::unsupported(
                        "Resolve the conflicts or stop the merge instead of discarding. Nothing was discarded.",
                    ));
                }
                _ => {}
            }
        }
        let all: Vec<RepoPath> = chosen.iter().map(|f| f.path.clone()).collect();
        let title = match chosen {
            [one] => format!("Before discarding {}", one.path.file_name()),
            _ => format!("Before discarding {} files", chosen.len()),
        };
        self.expect_old_versions(chosen)?;
        let (point, scan) = self.save_recovery(&title, &all, cache, cancel)?;
        self.discard_scanned(chosen, &scan)?;
        Ok(point)
    }

    /// The part after the recovery point. `scan` is what that point holds.
    pub(crate) fn discard_scanned(&self, chosen: &[FileChange], scan: &Scan) -> Result<()> {
        let (new, old): (Vec<_>, Vec<_>) = chosen.iter().partition(|f| f.head_mode == 0);
        for f in &new {
            files::remove(self.root(), &f.path, scan.stats.get(&f.path))?;
            crash_point();
        }
        let tracked: Vec<&RepoPath> = new.iter().filter(|f| !f.untracked).map(|f| &f.path).collect();
        if !tracked.is_empty() {
            self.git().quiet(["update-index", "--force-remove", "-z", "--stdin"]).stdin(nul_list(tracked)).checked()?;
        }
        if !old.is_empty() {
            for f in &old {
                files::expect_unchanged(self.root(), &f.path, scan.stats.get(&f.path))?;
            }
            self.git()
                .quiet([
                    "restore",
                    "--source=HEAD",
                    "--staged",
                    "--worktree",
                    "--no-recurse-submodules",
                    "--pathspec-from-file=-",
                    "--pathspec-file-nul",
                ])
                .stdin(nul_list(old.iter().map(|f| &f.path)))
                .checked()?;
        }
        Ok(())
    }

    /// `git restore` deletes a file before it finds out that the old version is
    /// missing, for example after a disk error. So look first.
    pub(crate) fn expect_old_versions(&self, chosen: &[FileChange]) -> Result<()> {
        let old: Vec<&FileChange> = chosen.iter().filter(|f| f.head_mode != 0).collect();
        if old.is_empty() {
            return Ok(());
        }
        let list: String = old.iter().map(|f| format!("{}\n", f.head_oid)).collect();
        let out = self.git().quiet(["cat-file", "--batch-check=%(objecttype)"]).stdin(list).checked()?.text();
        let mut found = out.lines();
        for f in old {
            if found.next() != Some("blob") {
                return Err(Error::new(
                    Kind::Git,
                    format!(
                        "The last committed version of \u{201c}{}\u{201d} is missing from this repo, so nothing was discarded. The repo is damaged.",
                        f.path
                    ),
                ));
            }
        }
        Ok(())
    }

    /// Takes chosen lines of one file back to the last commit.
    pub fn discard_lines(
        &self,
        f: &FileChange,
        d: &TextDiff,
        chosen: impl Fn(usize) -> bool,
        cache: &IdCache,
        cancel: &Cancel,
    ) -> Result<Point> {
        if f.change != Change::Modified && f.change != Change::New {
            return Err(Error::unsupported(
                "Single lines can only be discarded in a changed text file. Discard the whole file instead.",
            ));
        }
        let title = format!("Before discarding lines in {}", f.path.file_name());
        let (point, scan) = self.save_recovery(&title, std::slice::from_ref(&f.path), cache, cancel)?;
        self.discard_lines_scanned(f, d, chosen, &scan)?;
        Ok(point)
    }

    pub(crate) fn discard_lines_scanned(
        &self,
        f: &FileChange,
        d: &TextDiff,
        chosen: impl Fn(usize) -> bool,
        scan: &Scan,
    ) -> Result<()> {
        let stat =
            *scan.stats.get(&f.path).filter(|s| s.is_file()).ok_or_else(|| {
                Error::new(Kind::ChangedMeanwhile, "The file is no longer there, so nothing was done.")
            })?;
        let mut work = Vec::new();
        files::open_file(self.root(), &f.path)
            .and_then(|mut h| h.read_to_end(&mut work))
            .map_err(|e| Error::io("The file could not be read", &e))?;
        let result = without_selected(&work, d, chosen)?;
        let mut r = Replacement::new(self.root(), &f.path, stat.git_mode())?;
        r.write(&result)?;
        r.finish(Some(&stat))?;
        crash_point();
        Ok(())
    }
}
