//! Putting changes aside, all of them or only chosen ones, and bringing them
//! back.
//!
//! They become ordinary git stashes, so other tools see them too. Bringing one
//! back is worked out completely before the first file changes: either
//! everything fits, or nothing happens.

use crate::commit::Pick;
use crate::diff::Diff;
use crate::error::{Error, Kind, Result};
use crate::files::{self, Replacement};
use crate::git::Cancel;
use crate::history::{Commit, CommitFile, FileKind};
use crate::path::{RepoPath, nul_list};
use crate::repo::Repo;
use crate::snapshot::{Entries, Entry, IdCache, Point, Scan, crash_point, temp_index};
use crate::status::{Change, FileChange};
use std::collections::{BTreeSet, HashMap};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stash {
    pub commit: String,
    pub title: String,
    /// The branch it was made on, if git knows.
    pub branch: Option<String>,
    pub when: i64,
}

/// One file inside a stash.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StashFile {
    pub file: CommitFile,
    /// The commit that holds it. New files are in a commit of their own.
    holder: Commit,
}

#[derive(Debug)]
pub enum Brought {
    /// The state from before, to undo this.
    Done(Point),
    /// Git left conflicts to settle. The stash is still there.
    Conflicts(Point),
}

/// Git writes "On main: message", or "WIP on main: 1a2b3c message" by itself.
fn parse_title(raw: &str) -> (Option<String>, String) {
    let (start, title) = match raw.split_once(": ") {
        Some(p) => p,
        None => return (None, raw.to_owned()),
    };
    match start.strip_prefix("On ").or_else(|| start.strip_prefix("WIP on ")) {
        Some(b) => ((b != "(no branch)").then(|| b.to_owned()), title.to_owned()),
        None => (None, raw.to_owned()),
    }
}

/// One line, because git lists stashes line by line.
fn tidy(name: &str) -> String {
    name.split(char::is_control).map(str::trim).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ")
}

impl Repo {
    fn stash_title(&self, name: &str) -> Result<String> {
        let branch = self.git().quiet(["symbolic-ref", "--quiet", "--short", "HEAD"]).output()?.text();
        let name = tidy(name);
        Ok(match (name.is_empty(), branch.is_empty()) {
            (false, _) => name,
            (true, true) => "Changes on a single commit".into(),
            (true, false) => format!("Changes on {branch}"),
        })
    }

    fn newest_stash(&self) -> Result<Option<String>> {
        let o = self.git().quiet(["rev-parse", "--verify", "--quiet", "refs/stash"]).output()?;
        Ok(o.ok().then(|| o.text()))
    }

    /// Git deletes the files without looking at them again. If another program writes
    /// meanwhile, that is lost. So Headrail does it, except for the few things it cannot do.
    fn can_stash_itself(&self, cancel: &Cancel) -> Result<Option<Vec<FileChange>>> {
        let files = self.status(cancel)?.files;
        let plain =
            |f: &FileChange| f.unsupported.is_none() && !matches!(f.change, Change::Submodule | Change::Conflicted(_));
        Ok((self.head()?.is_some() && !files.is_empty() && files.iter().all(plain)).then_some(files))
    }

    fn stash_all(&self, files: &[FileChange], name: &str, cache: &IdCache, cancel: &Cancel) -> Result<Point> {
        let picks: Vec<Pick<'_>> = files.iter().map(|file| Pick { file, lines: None }).collect();
        self.stash_some(&picks, name, cache, cancel)
    }

    /// Puts all changes aside, including new files. `None` if there were none.
    pub(crate) fn stash_changes(&self, name: &str, cache: &IdCache, cancel: &Cancel) -> Result<Option<String>> {
        if let Some(files) = self.can_stash_itself(cancel)? {
            self.stash_all(&files, name, cache, cancel)?;
            return self.newest_stash();
        }
        let title = self.stash_title(name)?;
        let before = self.newest_stash()?;
        self.git().user(["stash", "push", "--include-untracked", "--message", &title]).checked()?;
        Ok(self.newest_stash()?.filter(|a| Some(a) != before.as_ref()))
    }

    pub fn stash(&self, name: &str, cache: &IdCache, cancel: &Cancel) -> Result<Option<Point>> {
        if let Some(files) = self.can_stash_itself(cancel)? {
            return self.stash_all(&files, name, cache, cancel).map(Some);
        }
        let point = self.recovery_if_changed("Before stashing", cache, cancel)?;
        if point.is_some() {
            self.stash_changes(name, cache, cancel)?;
        }
        Ok(point)
    }

    /// Puts only these files or lines aside. Everything else stays as it is.
    pub fn stash_some(&self, picks: &[Pick<'_>], name: &str, cache: &IdCache, cancel: &Cancel) -> Result<Point> {
        let Some(head) = self.head()? else {
            return Err(Error::unsupported("Make a first commit before you stash."));
        };
        if self.operation().is_some() {
            return Err(Error::unsupported("Finish or stop the merge before you stash."));
        }
        for p in picks {
            let path = &p.file.path;
            if let Some(why) = p.file.unsupported {
                return Err(Error::unsupported(format!("\u{201c}{path}\u{201d}: {why}")));
            }
            match p.file.change {
                Change::Submodule => {
                    return Err(Error::unsupported(format!(
                        "\u{201c}{path}\u{201d} is a submodule, and git cannot stash those. Nothing was changed."
                    )));
                }
                Change::Conflicted(_) => {
                    return Err(Error::unsupported("Settle the conflicts before you stash."));
                }
                Change::Modified => {}
                _ if p.is_whole() => {}
                _ => {
                    return Err(Error::unsupported(format!(
                        "\u{201c}{path}\u{201d} can only be stashed as a whole. Choose all of its lines, or none."
                    )));
                }
            }
        }
        let picks: Vec<&Pick<'_>> = picks.iter().filter(|p| p.has_any()).collect();
        if picks.is_empty() {
            return Err(Error::new(Kind::Invalid, "Nothing is chosen."));
        }
        let all: Vec<RepoPath> = picks.iter().map(|p| p.file.path.clone()).collect();
        let (whole, part): (Vec<&Pick<'_>>, Vec<&Pick<'_>>) = picks.iter().partition(|p| p.is_whole());
        let whole: Vec<_> = whole.into_iter().map(|p| p.file.clone()).collect();
        self.expect_old_versions(&whole)?;
        let (point, scan) = self.save_recovery("Before stashing", &all, cache, cancel)?;

        // The changes to known files, on top of the last commit.
        let head_tree = self.head_tree()?;
        let (_dir, index) = temp_index()?;
        self.git().quiet(["read-tree", &head_tree]).index(&index).checked()?;
        let (new, old): (Vec<&Pick<'_>>, Vec<&Pick<'_>>) = picks.iter().partition(|p| p.file.head_mode == 0);
        self.put_into_index(&index, &old, cancel)?;
        let work = self.git().quiet(["write-tree"]).index(&index).checked()?.text();
        let title = self.stash_title(name)?;
        let base = self.commit_tree(&head_tree, &[&head], &format!("index on {title}"))?;
        let mut parents = vec![head, base];
        if !new.is_empty() {
            let (_dir, index) = temp_index()?;
            self.put_into_index(&index, &new, cancel)?;
            let tree = self.git().quiet(["write-tree"]).index(&index).checked()?.text();
            parents.push(self.commit_tree(&tree, &[], &format!("untracked files on {title}"))?);
        }
        let branch = self.git().quiet(["symbolic-ref", "--quiet", "--short", "HEAD"]).output()?.text();
        let on = if branch.is_empty() { "(no branch)" } else { &branch };
        let message = format!("On {on}: {title}");
        let parents: Vec<&str> = parents.iter().map(String::as_str).collect();
        let commit = self.commit_tree(&work, &parents, &message)?;
        // What was read must be what the recovery point has.
        for p in &all {
            files::expect_unchanged(self.root(), p, scan.stats.get(p))?;
        }
        cancel.check()?;
        self.git().quiet(["stash", "store", "--quiet", "--message", &message, &commit]).checked()?;
        crash_point();

        // From here on every change is in the stash and in the recovery point.
        let safe = |mut e: Error| {
            e.message.push_str(" What you chose is safe: it is in the list of stashes.");
            e
        };
        self.discard_scanned(&whole, &scan).map_err(safe)?;
        for p in part {
            let Some((d, on)) = p.lines else { continue };
            self.discard_lines_scanned(p.file, d, |i| on[i], &scan).map_err(safe)?;
        }
        Ok(point)
    }

    pub fn stashes(&self) -> Result<Vec<Stash>> {
        let o = self.git().quiet(["log", "-g", "-z", "--format=%H%x1f%ct%x1f%gs", "refs/stash", "--"]).output()?;
        if !o.ok() {
            return Ok(Vec::new());
        }
        Ok(o.stdout
            .split(|b| *b == 0)
            .filter_map(|r| {
                let s = String::from_utf8_lossy(r);
                let mut p = s.trim_start().splitn(3, '\x1f');
                let (commit, when, raw) = (p.next()?, p.next()?, p.next()?);
                let (branch, title) = parse_title(raw);
                Some(Stash { commit: commit.to_owned(), when: when.parse().ok()?, title, branch })
            })
            .collect())
    }

    /// The number changes when stashes are added, so look it up at the last moment.
    fn stash_name(&self, commit: &str) -> Result<String> {
        let i = self.stashes()?.iter().position(|s| s.commit == commit);
        i.map(|i| format!("stash@{{{i}}}")).ok_or_else(|| Error::new(Kind::Invalid, "This stash no longer exists."))
    }

    fn stash_parts(&self, commit: &str) -> Result<(Commit, Option<Commit>)> {
        let c = self.log(commit, 0, 1, &Cancel::new())?.pop();
        let c = c.ok_or_else(|| Error::new(Kind::Invalid, "This stash no longer exists."))?;
        let new = match c.parents.get(2) {
            Some(u) => self.log(u, 0, 1, &Cancel::new())?.pop(),
            None => None,
        };
        Ok((c, new))
    }

    /// What is inside, without touching anything.
    pub fn stash_files(&self, s: &Stash, cancel: &Cancel) -> Result<Vec<StashFile>> {
        let (work, new) = self.stash_parts(&s.commit)?;
        let mut v = Vec::new();
        for holder in std::iter::once(work).chain(new) {
            let files = self.commit_files(&holder, cancel)?;
            v.extend(files.into_iter().map(|file| StashFile { file, holder: holder.clone() }));
        }
        v.sort_by(|a, b| a.file.path.cmp(&b.file.path));
        Ok(v)
    }

    /// Added and deleted lines of the files of one stash. Not of files that are no text.
    pub fn stash_counts(&self, files: &[StashFile], cancel: &Cancel) -> Result<HashMap<RepoPath, (usize, usize)>> {
        let mut all = HashMap::new();
        let mut seen: Vec<&str> = Vec::new();
        for f in files {
            if !seen.contains(&f.holder.id.as_str()) {
                seen.push(&f.holder.id);
                all.extend(self.commit_counts(&f.holder, cancel)?);
            }
        }
        Ok(all)
    }

    pub fn stash_diff(&self, f: &StashFile, limit: usize, cancel: &Cancel) -> Result<Diff> {
        self.commit_diff(&f.holder, &f.file, limit, cancel)
    }

    /// Takes a fresh stash back after something else failed.
    pub(crate) fn pop_stash_quietly(&self, commit: &str) -> Result<()> {
        let name = self.stash_name(commit)?;
        self.git().user(["stash", "pop", "--quiet", &name]).checked().map(|_| ())
    }

    /// Brings the changes of a stash into the working files, on any branch and
    /// next to other changes. With `keep` the stash stays in the list.
    pub fn bring_back(&self, s: &Stash, keep: bool, cache: &IdCache, cancel: &Cancel) -> Result<Brought> {
        if self.operation().is_some() {
            return Err(Error::unsupported("Finish or stop the merge first."));
        }
        self.stash_name(&s.commit)?;
        let (work, new) = self.stash_parts(&s.commit)?;
        let Some(base) = work.parents.first().cloned() else {
            return Err(Error::unsupported("This is not a stash that Headrail understands."));
        };
        let mut paths: BTreeSet<RepoPath> = BTreeSet::new();
        for f in self.stash_files(s, cancel)? {
            paths.insert(f.file.path);
            paths.extend(f.file.old_path);
        }
        let list: Vec<RepoPath> = paths.iter().cloned().collect();
        let (point, scan) = self.save_recovery("Before bringing changes back", &list, cache, cancel)?;

        let only = |e: Entries| -> Entries { e.into_iter().filter(|(p, _)| paths.contains(p)).collect() };
        let base = only(self.entries_of(&base)?);
        let mut theirs = only(self.entries_of(&work.id)?);
        if let Some(n) = &new {
            theirs.extend(self.entries_of(&n.id)?);
        }
        if base.values().chain(theirs.values()).any(|e| e.mode == 0o160000) {
            return Err(Error::unsupported("This stash holds a submodule. Bring it back with git itself."));
        }
        let merged = match self.merge_into_files(&base, &theirs, &list, &scan, cancel)? {
            Ok(m) => m,
            Err(clash) => {
                let dirty = self.status(cancel)?.files;
                if new.is_none() && !dirty.iter().any(|f| paths.contains(&f.path)) {
                    // Nothing of yours is in the way, so git can show both sides.
                    let name = self.stash_name(&s.commit)?;
                    self.git().user(["stash", "apply", "--quiet", &name]).cancel(cancel).output()?;
                    if self.status(cancel)?.conflicts() > 0 {
                        return Ok(Brought::Conflicts(point));
                    }
                }
                let mut names: Vec<String> = clash.iter().take(3).map(|p| format!("\u{201c}{p}\u{201d}")).collect();
                if clash.len() > 3 {
                    names.push(format!("{} more", clash.len() - 3));
                }
                return Err(Error::new(
                    Kind::WouldOverwrite,
                    format!(
                        "The same places were changed here since then: {}. Nothing was applied. Commit or stash your changes first, and try again.",
                        names.join(", ")
                    ),
                ));
            }
        };
        self.write_or_go_back(&merged, &scan, &point, cache, cancel)?;
        if !keep {
            let name = self.stash_name(&s.commit)?;
            self.git().user(["stash", "drop", "--quiet", &name]).checked()?;
        }
        Ok(Brought::Done(point))
    }

    /// Puts files back after `bring_back`, and the stash into the list.
    pub fn undo_bring_back(&self, s: &Stash, before: &Point, cache: &IdCache, cancel: &Cancel) -> Result<Point> {
        let paths: Vec<RepoPath> = self.stash_files(s, cancel)?.into_iter().map(|f| f.file.path).collect();
        // First the stash, so that the changes are never only in memory.
        self.keep_stash(s)?;
        Ok(self.restore(before, Some(&paths), cache, cancel)?.recovery)
    }

    /// Puts a stash that was used or deleted into the list again.
    pub fn keep_stash(&self, s: &Stash) -> Result<()> {
        if self.stashes()?.iter().any(|x| x.commit == s.commit) {
            return Ok(());
        }
        let message = format!("On {}: {}", s.branch.as_deref().unwrap_or("(no branch)"), s.title);
        self.git().quiet(["stash", "store", "--quiet", "--message", &message, &s.commit]).checked().map(|_| ())
    }

    /// Deletes a stash, and keeps it as a deleted item that can come back.
    pub fn drop_stash(&self, s: &Stash) -> Result<()> {
        let name = self.stash_name(&s.commit)?;
        self.keep_commit("stash", &s.commit)?;
        self.git().user(["stash", "drop", "--quiet", &name]).checked().map(|_| ())
    }

    /// Works out what `list` becomes when the step from `base` to `theirs` is
    /// added to the working files. Writes nothing. The inner error lists the
    /// files that do not fit. `None` means that a file goes away.
    #[allow(clippy::type_complexity)]
    pub(crate) fn merge_into_files(
        &self,
        base: &Entries,
        theirs: &Entries,
        list: &[RepoPath],
        scan: &Scan,
        cancel: &Cancel,
    ) -> Result<std::result::Result<Vec<(RepoPath, Option<Entry>)>, Vec<RepoPath>>> {
        // The working files as git would store them, with the same line endings.
        let (_dir, index) = temp_index()?;
        let here: Vec<&RepoPath> = list.iter().filter(|p| scan.entries.contains_key(*p)).collect();
        if !here.is_empty() {
            self.git()
                .quiet(["update-index", "--add", "-z", "--stdin"])
                .index(&index)
                .stdin(nul_list(here))
                .cancel(cancel)
                .checked()?;
        }
        let ours: Entries = self
            .index_entries_of(Some(&index))?
            .into_iter()
            .map(|e| (e.path, Entry { mode: e.mode, oid: e.oid }))
            .collect();
        for p in list {
            files::expect_unchanged(self.root(), p, scan.stats.get(p))?;
        }
        let tree = |e: &Entries| -> Result<String> {
            let t = self.write_tree(e.iter().map(|(p, e)| (e.mode, e.oid.as_str(), p.as_bytes().to_vec())))?;
            self.commit_tree(&t, &[], "Merged by Headrail")
        };
        let o = self
            .git()
            .user(["-c", "merge.renames=false", "merge-tree", "--write-tree", "--no-messages", "--name-only", "-z"])
            .arg(format!("--merge-base={}", tree(base)?))
            .args([tree(&ours)?, tree(theirs)?])
            .cancel(cancel)
            .output()?;
        if o.code > 1 {
            return Err(Error::from_git("git merge-tree", &o.stderr, ""));
        }
        let mut parts = o.stdout.split(|b| *b == 0).filter(|p| !p.is_empty());
        let result = String::from_utf8_lossy(parts.next().unwrap_or_default()).trim().to_owned();
        if o.code == 1 {
            return Ok(Err(parts.map(RepoPath::new).collect()));
        }
        let result = self.entries_of(&result)?;
        let mut all: BTreeSet<&RepoPath> = result.keys().collect();
        all.extend(ours.keys());
        Ok(Ok(all
            .into_iter()
            .filter(|p| result.get(*p) != ours.get(*p))
            .map(|p| (p.clone(), result.get(p).cloned()))
            .collect()))
    }

    /// Writes the outcome of `merge_into_files`, all of it or nothing. If it
    /// cannot go on, the files go back to how they were at `before`.
    pub(crate) fn write_or_go_back(
        &self,
        merged: &[(RepoPath, Option<Entry>)],
        scan: &Scan,
        before: &Point,
        cache: &IdCache,
        cancel: &Cancel,
    ) -> Result<()> {
        let mut touched = Vec::new();
        let Err(e) = self.write_merged(merged, scan, &mut touched, cancel) else { return Ok(()) };
        // Only the files that were written here. If somebody else changed
        // another one meanwhile, that stays.
        let left = !touched.is_empty() && self.restore(before, Some(&touched), cache, &Cancel::new()).is_err();
        let end = if left {
            format!(
                " Some files are changed already. \u{201c}{}\u{201d} under Checkpoints and recovery has them as they were.",
                before.title
            )
        } else {
            " Your files are as they were before.".into()
        };
        Err(Error { message: format!("{}{end}", e.message), ..e })
    }

    /// The content of a blob as git would write it to this path.
    pub(crate) fn write_filtered(&self, r: &mut Replacement, p: &RepoPath, oid: &str) -> Result<()> {
        let mut problem = None;
        let mut path = std::ffi::OsString::from("--path=");
        path.push(p.as_os_str());
        let done = self
            .git()
            .user(["cat-file", "--filters"])
            .arg(path)
            .arg(oid)
            .stream(&mut |b| r.write(b).map_err(|e| problem = Some(e)).is_ok());
        match problem {
            Some(e) => Err(e),
            None => done.map(|_| ()),
        }
    }

    /// Writes the outcome of `merge_into_files`.
    fn write_merged(
        &self,
        merged: &[(RepoPath, Option<Entry>)],
        scan: &Scan,
        touched: &mut Vec<RepoPath>,
        cancel: &Cancel,
    ) -> Result<()> {
        // All contents first, so that a missing one stops before any change.
        let missing: Vec<&str> = merged.iter().filter_map(|(_, e)| Some(e.as_ref()?.oid.as_str())).collect();
        if !missing.is_empty() {
            let list = missing.join("\n");
            let out = self.git().quiet(["cat-file", "--batch-check=%(objecttype)"]).stdin(list).checked()?.text();
            if out.lines().any(|l| l != "blob") {
                return Err(Error::new(
                    Kind::Git,
                    "A part of these changes is missing from the repo. Nothing was changed.",
                ));
            }
        }
        for (p, _) in merged {
            files::expect_unchanged(self.root(), p, scan.stats.get(p))?;
        }
        // Deleted files first, so that a folder can take a file's place.
        for (p, _) in merged.iter().filter(|(_, e)| e.is_none()) {
            files::remove(self.root(), p, scan.stats.get(p))?;
            touched.push(p.clone());
            crash_point();
        }
        for (p, e) in merged {
            let Some(e) = e else { continue };
            cancel.check()?;
            let saved = scan.stats.get(p);
            let mut r = Replacement::new(self.root(), p, e.mode)?;
            if e.mode == 0o120000 {
                let target = self.git().quiet(["cat-file", "blob", &e.oid]).checked()?.stdout;
                r.finish_symlink(&target, saved)?;
            } else {
                self.write_filtered(&mut r, p, &e.oid)?;
                r.finish(saved)?;
            }
            touched.push(p.clone());
            crash_point();
        }
        Ok(())
    }
}

impl StashFile {
    pub fn is_new(&self) -> bool {
        self.file.kind == FileKind::Added
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles() {
        let t = |s: &str| {
            let (b, t) = parse_title(s);
            (b.unwrap_or_default(), t)
        };
        assert_eq!(t("On main: Try: a new cart"), ("main".into(), "Try: a new cart".into()));
        assert_eq!(t("WIP on a/b: 1234567 Start"), ("a/b".into(), "1234567 Start".into()));
        assert_eq!(t("On (no branch): x"), (String::new(), "x".into()));
        assert_eq!(t("anything: else"), (String::new(), "anything: else".into()));
        assert_eq!(tidy(" a\n\nb\tc "), "a b c");
    }
}
