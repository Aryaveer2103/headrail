//! Throwing changes away. A recovery point always comes first.

use crate::diff::{TextDiff, without_selected};
use crate::error::{Error, Kind, Result};
use crate::files::{self, Replacement};
use crate::git::Cancel;
use crate::path::{RepoPath, nul_list};
use crate::repo::Repo;
use crate::snapshot::{IdCache, Point, Scan, crash_point};
use crate::status::{Change, FileChange};
use std::collections::BTreeSet;
use std::io::Read;
use std::os::unix::ffi::OsStrExt;

const FOLDER: &str = "headrail-old-versions-";
/// The same from when the app was called Perch.
const OLD_FOLDER: &str = "perch-old-versions-";

/// Folders that stayed because Headrail was killed.
fn forget_old_folders(git_dir: &std::path::Path) {
    let day = std::time::Duration::from_secs(24 * 3600);
    for e in std::fs::read_dir(git_dir).into_iter().flatten().flatten() {
        let age = e.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok());
        let name = e.file_name();
        let ours = [FOLDER, OLD_FOLDER].iter().any(|f| name.as_bytes().starts_with(f.as_bytes()));
        if ours && age.is_some_and(|a| a > day) {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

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
                        "\u{201c}{}\u{201d} is a submodule. Headrail does not change submodules, so nothing was discarded.",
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
        for f in chosen {
            files::expect_unchanged(self.root(), &f.path, scan.stats.get(&f.path))?;
        }
        // The index first. If another git has locked it, no file was touched yet.
        let tracked: Vec<&RepoPath> = new.iter().filter(|f| !f.untracked).map(|f| &f.path).collect();
        if !tracked.is_empty() {
            self.git().quiet(["update-index", "--force-remove", "-z", "--stdin"]).stdin(nul_list(tracked)).checked()?;
        }
        if !old.is_empty() {
            self.git()
                .quiet(["restore", "--source=HEAD", "--staged", "--no-recurse-submodules"])
                .args(["--pathspec-from-file=-", "--pathspec-file-nul"])
                .stdin(nul_list(old.iter().map(|f| &f.path)))
                .checked()?;
        }
        // New files first, so that a folder can take a file's place.
        for f in &new {
            files::remove(self.root(), &f.path, scan.stats.get(&f.path))?;
            crash_point();
        }
        if !old.is_empty() {
            self.put_committed(&old, scan)?;
            // Now git knows that these files are clean and need not be read again. Its
            // answer is about all the other files.
            let _ = self.git().quiet(["update-index", "-q", "--refresh"]).output();
        }
        Ok(())
    }

    /// Writes the versions of the last commit. Git would do that without looking at the
    /// files again, and what another program writes meanwhile would be lost. So git writes
    /// them into a folder of its own, and from there each one goes to its place.
    fn put_committed(&self, old: &[&FileChange], scan: &Scan) -> Result<()> {
        let no_temp = |e| Error::io("A temporary folder could not be made", &e);
        forget_old_folders(self.git_dir());
        let dir = tempfile::Builder::new().prefix(FOLDER).tempdir_in(self.git_dir()).map_err(no_temp)?;
        let (index, files) = (dir.path().join("index"), dir.path().join("files"));
        std::fs::create_dir(&files).map_err(no_temp)?;
        // The rules for line endings and filters are those of the index, or else of the folder.
        match std::fs::copy(self.git_dir().join("index"), &index) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(no_temp(e)),
            _ => {}
        }
        let mut folders = BTreeSet::new();
        for f in old {
            folders.extend(f.path.as_path().ancestors().skip(1));
        }
        for d in folders {
            let rules = d.join(".gitattributes");
            if let Ok(mut from) = files::open_file(self.root(), &RepoPath::new(rules.as_os_str().as_bytes())) {
                std::fs::create_dir_all(files.join(d)).map_err(no_temp)?;
                let mut to = std::fs::File::create(files.join(&rules)).map_err(no_temp)?;
                std::io::copy(&mut from, &mut to).map_err(no_temp)?;
            }
        }
        self.git()
            .quiet(["restore", "--source=HEAD", "--worktree", "--no-recurse-submodules"])
            .args(["--pathspec-from-file=-", "--pathspec-file-nul"])
            .index(&index)
            .env("GIT_DIR", self.git_dir())
            .env("GIT_WORK_TREE", &files)
            .stdin(nul_list(old.iter().map(|f| &f.path)))
            .checked()?;
        for f in old {
            let (from, saved) = (f.path.on_disk(&files), scan.stats.get(&f.path));
            let lost = |e| Error::io(&format!("The old version of \u{201c}{}\u{201d} could not be read", f.path), &e);
            let mut r = Replacement::new(self.root(), &f.path, f.head_mode)?;
            if f.head_mode == 0o120000 {
                r.finish_symlink(std::fs::read_link(from).map_err(lost)?.as_os_str().as_bytes(), saved)?;
            } else {
                let mut from = files::open_file(&files, &f.path).map_err(lost)?;
                let mut b = vec![0; 128 * 1024];
                loop {
                    match from.read(&mut b).map_err(lost)? {
                        0 => break,
                        n => r.write(&b[..n])?,
                    }
                }
                r.finish_committed(saved)?;
            }
            crash_point();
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
