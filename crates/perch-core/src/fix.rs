//! The fixes of Recover, and the way back from each of them.
//!
//! Every fix saves a recovery point before it changes anything, moves branches
//! only from the commit it expects, and does nothing if it is not sure.

use crate::branch::{Branch, Changes, Merged};
use crate::commit::{IndexState, Pick};
use crate::error::{Error, Kind, Result};
use crate::files::{self, Replacement};
use crate::git::{Cancel, OnLine};
use crate::history::Commit;
use crate::path::RepoPath;
use crate::repo::{Operation, Repo};
use crate::snapshot::{Entry, IdCache, Point, crash_point, temp_index};
use crate::status::{Change, FileChange, Head};
use crate::trouble::{Gone, name_of, not_any_more};
use std::collections::{BTreeMap, BTreeSet};

/// A branch that should get something.
pub enum Target<'a> {
    New(&'a str),
    Existing(&'a Branch),
}

#[derive(Debug)]
pub struct Fixed {
    /// What happened, in one sentence.
    pub done: String,
    /// `None` if there is nothing to go back to.
    pub undo: Option<Undo>,
    /// Files have conflicts now, and the user has to settle them.
    pub conflicts: bool,
    /// Messages of commits that were taken back, newest first.
    pub messages: Vec<String>,
}

impl Fixed {
    fn new(done: impl Into<String>, undo: Undo) -> Self {
        Self { done: done.into(), undo: Some(undo), conflicts: false, messages: Vec::new() }
    }
}

/// How to get back to exactly before a fix.
#[derive(Debug, Clone)]
pub enum Undo {
    /// The branch moved and the files stayed.
    Moved {
        branch: String,
        before: String,
        after: String,
        index: IndexState,
        files: Option<(Point, Vec<RepoPath>)>,
    },
    /// The branch moved and the files with it.
    Went {
        branch: String,
        before: String,
        after: String,
    },
    /// Commits went from one branch to another.
    Carried {
        from: String,
        from_before: String,
        from_after: String,
        to: String,
        to_before: Option<String>,
        to_after: String,
    },
    Files {
        point: Point,
        paths: Vec<RepoPath>,
    },
    /// A branch was made or brought back, without switching to it.
    Made {
        name: String,
        commit: String,
    },
    /// We were on no branch before.
    WasLoose {
        commit: String,
        made: Option<String>,
        on: String,
    },
    Stopped(Box<Stopped>),
}

/// An operation that was stopped halfway, with everything to start it again.
#[derive(Debug, Clone)]
pub struct Stopped {
    operation: Operation,
    /// The current branch, or the one that a rebase works on.
    branch: Option<String>,
    head: String,
    /// The commit that is merged, copied, reverted or being replayed.
    other: String,
    /// For a rebase: where the branch was before.
    tip: Option<String>,
    message: String,
    point: Point,
    index: IndexState,
}

fn full(name: &str) -> String {
    format!("refs/heads/{name}")
}

fn short(branch: &str) -> &str {
    branch.strip_prefix("refs/heads/").unwrap_or(branch)
}

fn commits(n: usize) -> String {
    if n == 1 { "1 commit".into() } else { format!("{n} commits") }
}

impl Repo {
    fn on_branch(&self) -> Result<String> {
        if let Some(op) = self.operation() {
            return Err(Error::unsupported(format!("Finish or stop the {} first.", name_of(op))));
        }
        Ok(full(&self.branch_or_error()?))
    }

    fn here(&self) -> Result<String> {
        self.head()?.ok_or_else(|| Error::new(Kind::Invalid, "There are no commits yet."))
    }

    fn tip_of(&self, branch: &str) -> Result<Option<String>> {
        let o = self.git().quiet(["rev-parse", "--verify", "--quiet", branch]).output()?;
        Ok(o.ok().then(|| o.text()))
    }

    /// Moves a branch only if it is where we expect it. `None` means that it
    /// does not exist, before or after.
    fn set_ref(&self, name: &str, to: Option<&str>, from: Option<&str>) -> Result<()> {
        let null = self.null_oid();
        let why = "perch: recover";
        let r = match to {
            Some(to) => self.git().user(["update-ref", "-m", why, "--", name, to, from.unwrap_or(&null)]),
            None => self.git().user(["update-ref", "-m", why, "-d", "--", name, from.unwrap_or(&null)]),
        };
        match r.checked() {
            Ok(_) => Ok(()),
            Err(e) if e.kind == Kind::Git && self.tip_of(name)?.as_deref() != from => Err(not_any_more()),
            Err(e) => Err(e),
        }
    }

    /// Switches without touching anything that is not committed. Git refuses
    /// if a file with changes would have to change.
    fn go_to(&self, args: &[&str]) -> Result<()> {
        let base = ["switch", "--no-overwrite-ignore", "--no-recurse-submodules", "--no-guess", "--quiet"];
        self.git().user(base).args(args).checked().map(|_| ())
    }

    // ------------------------------------------------------- wrong branch

    /// Takes the newest `n` commits off the current branch and puts them on
    /// another one, which becomes the current branch. Changes that are not
    /// committed come along.
    pub fn move_commits(&self, n: usize, to: &Target<'_>, cache: &IdCache, cancel: &Cancel) -> Result<Fixed> {
        let from = self.on_branch()?;
        let own = self.own_commits(cancel)?;
        let base = own.get(n.wrapping_sub(1)).and_then(|c| c.parents.first()).cloned();
        let Some(base) = base else {
            return Err(Error::unsupported(
                "Only commits that are not pushed yet can be moved, and not the very first one of a repo.",
            ));
        };
        let (_, list) = self.movable(&own[n - 1].id, cancel)?;
        let before = own[0].id.clone();
        let done = |name: &str| format!("{} moved to \u{201c}{name}\u{201d}. You are on that branch now.", commits(n));
        match to {
            Target::New(name) => {
                self.check_branch_name(name)?;
                let to = full(name);
                self.save_recovery(&format!("Before moving commits to {name}"), &[], cache, cancel)?;
                crash_point();
                // The same commit, so no file changes.
                self.git()
                    .user(["switch", "--quiet", "--no-track", "--no-recurse-submodules", "-c", name])
                    .checked()?;
                crash_point();
                if let Err(e) = self.set_ref(&from, Some(&base), Some(&before)) {
                    self.go_to(&[short(&from)])?;
                    self.set_ref(&to, None, Some(&before))?;
                    return Err(e);
                }
                let undo = Undo::Carried {
                    from,
                    from_before: before.clone(),
                    from_after: base,
                    to,
                    to_before: None,
                    to_after: before,
                };
                Ok(Fixed::new(done(name), undo))
            }
            Target::Existing(b) => {
                if b.remote.is_some() || b.elsewhere || b.current || b.name.starts_with('-') {
                    return Err(Error::unsupported(
                        "Choose another branch of your own that is not open in another folder.",
                    ));
                }
                let to = full(&b.name);
                let old = self.tip_of(&to)?.filter(|t| *t == b.commit).ok_or_else(not_any_more)?;
                let sign = self.signs_commits();
                let mut tip = old.clone();
                let mut tree = self.raw_commit(&old)?.tree;
                for c in &list {
                    cancel.check()?;
                    if c.parents.first() == Some(&tip) {
                        (tip, tree) = (c.id.clone(), c.tree.clone());
                        continue;
                    }
                    let next = match self.add_changes(&tree, c, cancel)? {
                        Ok(t) => t,
                        Err(files) => {
                            let file = files.first().map(|f| format!(" in \u{201c}{f}\u{201d}")).unwrap_or_default();
                            return Err(Error::new(
                                Kind::Conflict,
                                format!(
                                    "\u{201c}{}\u{201d} does not fit onto \u{201c}{}\u{201d}, because both change the same lines{file}. Nothing has changed. You can move the commits to a new branch and merge there.",
                                    c.subject(),
                                    b.name
                                ),
                            ));
                        }
                    };
                    if next == tree {
                        return Err(Error::unsupported(format!(
                            "\u{201c}{}\u{201d} already has the changes of \u{201c}{}\u{201d}. Perch is not sure what you want, so nothing has changed.",
                            b.name,
                            c.subject()
                        )));
                    }
                    tip = self.commit_like(c, &next, Some(&tip), &c.message, sign)?;
                    tree = next;
                }
                self.save_recovery(&format!("Before moving commits to {}", b.name), &[], cache, cancel)?;
                crash_point();
                self.set_ref(&to, Some(&tip), Some(&old))?;
                crash_point();
                // Until the last step the commits are on both branches.
                if let Err(e) = self.go_to(&[&b.name]) {
                    self.set_ref(&to, Some(&old), Some(&tip))?;
                    return Err(e);
                }
                crash_point();
                self.set_ref(&from, Some(&base), Some(&before))?;
                let undo = Undo::Carried {
                    from,
                    from_before: before,
                    from_after: base,
                    to,
                    to_before: Some(old),
                    to_after: tip,
                };
                Ok(Fixed::new(done(&b.name), undo))
            }
        }
    }

    // -------------------------------------------------------- last commits

    /// Adds files to the last commit, or gives it another message.
    pub fn change_last(
        &self,
        picks: &[Pick<'_>],
        message: &str,
        cache: &IdCache,
        cancel: &Cancel,
        on_line: OnLine<'_>,
    ) -> Result<Fixed> {
        let branch = self.on_branch()?;
        let own = self.own_commits(cancel)?;
        let Some(c) = own.first() else {
            return Err(Error::unsupported("The last commit is on the server already or is a merge, so it stays."));
        };
        let old = if c.body.is_empty() { c.subject.clone() } else { format!("{}\n\n{}", c.subject, c.body) };
        if picks.is_empty() && message.trim() == old {
            return Err(Error::new(Kind::Invalid, "Choose a file or change the message first."));
        }
        let paths: BTreeSet<&RepoPath> = picks.iter().map(|p| &p.file.path).collect();
        let index = self.index_state(&paths)?;
        // It keeps the old commit, which nothing else holds afterwards.
        self.save_recovery("Before changing the last commit", &[], cache, cancel)?;
        let after = self.commit(picks, message, true, cache, cancel, on_line)?.commit;
        let undo = Undo::Moved { branch, before: c.id.clone(), after, index, files: None };
        Ok(Fixed::new("The last commit was changed", undo))
    }

    /// Takes the newest `n` commits back. What they did stays in the files.
    pub fn take_back(&self, n: usize, cache: &IdCache, cancel: &Cancel) -> Result<Fixed> {
        let branch = self.on_branch()?;
        let own = self.own_commits(cancel)?;
        let Some(base) = own.get(n.wrapping_sub(1)).and_then(|c| c.parents.first()).cloned() else {
            return Err(Error::unsupported(
                "Only commits that are not pushed yet can be taken back, and not the very first one of a repo.",
            ));
        };
        let before = own[0].id.clone();
        self.save_recovery(&format!("Before taking back {}", commits(n)), &[], cache, cancel)?;
        crash_point();
        self.set_ref(&branch, Some(&base), Some(&before))?;
        let undo = Undo::Moved { branch, before, after: base, index: IndexState::new(), files: None };
        let mut f = Fixed::new(format!("{} taken back. The changes are here again.", commits(n)), undo);
        f.messages = own[..n]
            .iter()
            .map(|c| if c.body.is_empty() { c.subject.clone() } else { format!("{}\n\n{}", c.subject, c.body) })
            .collect();
        Ok(f)
    }

    // ----------------------------------------------------------- lost work

    /// Files that are missing in the folder come back as they were committed.
    pub fn bring_back_files(&self, files: &[FileChange], cache: &IdCache, cancel: &Cancel) -> Result<Fixed> {
        if files.is_empty() || files.iter().any(|f| f.change != Change::Deleted) {
            return Err(not_any_more());
        }
        let point = self.discard_files(files, cache, cancel)?;
        let paths: Vec<RepoPath> = files.iter().map(|f| f.path.clone()).collect();
        let n = paths.len();
        Ok(Fixed::new(
            if n == 1 { "The file is back".into() } else { format!("{n} files are back") },
            Undo::Files { point, paths },
        ))
    }

    /// Puts these files back to a saved state. Other files stay.
    pub fn bring_back_saved(
        &self,
        point: &Point,
        paths: &[RepoPath],
        cache: &IdCache,
        cancel: &Cancel,
    ) -> Result<Fixed> {
        if paths.is_empty() {
            return Err(Error::new(Kind::Invalid, "Choose at least one file."));
        }
        let r = self.restore(point, Some(paths), cache, cancel)?;
        let n = r.written;
        let mut done = if n == 1 { "1 file is back".to_owned() } else { format!("{n} files are back") };
        if let Some((p, why)) = r.skipped.first() {
            done.push_str(&format!(". \u{201c}{p}\u{201d} is not: {why}"));
        }
        Ok(Fixed::new(done, Undo::Files { point: r.recovery, paths: paths.to_vec() }))
    }

    /// Gives a commit that no branch has a branch of its own.
    pub fn bring_back_commit(&self, commit: &str, name: &str) -> Result<Fixed> {
        self.check_branch_name(name)?;
        self.set_ref(&full(name), Some(commit), None)?;
        let undo = Undo::Made { name: name.to_owned(), commit: commit.to_owned() };
        Ok(Fixed::new(format!("The commits are on the new branch \u{201c}{name}\u{201d}"), undo))
    }

    pub fn bring_back_gone(&self, g: &Gone) -> Result<Fixed> {
        match &g.kept {
            Some(d) => self.bring_back_branch(d)?,
            None => {
                self.check_branch_name(&g.name)?;
                self.set_ref(&full(&g.name), Some(&g.commit), None)?;
            }
        }
        let undo = Undo::Made { name: g.name.clone(), commit: g.commit.clone() };
        Ok(Fixed::new(format!("\u{201c}{}\u{201d} is back", g.name), undo))
    }

    // -------------------------------------------------------------- server

    /// Gets what is new on the server and combines it with our commits. Does
    /// not push.
    pub fn combine_with_server(&self, cache: &IdCache, cancel: &Cancel, on_line: OnLine<'_>) -> Result<Fixed> {
        let branch = self.on_branch()?;
        let before = self.here()?;
        let t = self
            .tracking(short(&branch))?
            .ok_or_else(|| Error::new(Kind::RemoteNotFound, "This branch is not on a server yet."))?;
        self.fetch(cancel, on_line)?;
        let up = t.local_copy.strip_prefix("refs/remotes/").unwrap_or(&t.local_copy);
        if self.tip_of(&t.local_copy)?.is_none() {
            return Err(Error::new(
                Kind::RemoteNotFound,
                "This branch was deleted on the server. Your copy is still here.",
            ));
        }
        if self.git().quiet(["merge-base", "--is-ancestor", &t.local_copy, "HEAD"]).output()?.ok() {
            return Err(Error::unsupported(
                "The server has nothing that you do not have, so it said no for another reason. The branch may be protected, or a rule on the server may forbid something in your commits. Push again and read its message. Nothing has changed.",
            ));
        }
        if let Some(why) = self.server_has_our_old_work(up, cancel)? {
            return Err(Error::unsupported(why));
        }
        // Holds the commits as they are now, also if all files are committed.
        self.save_recovery("Before combining with the server", &[], cache, cancel)?;
        crash_point();
        let (r, _) = self.pull(cache, cancel, on_line)?;
        let after = self.here()?;
        if r == Merged::Conflicts {
            return Ok(Fixed {
                done: "The server\u{2019}s commits and yours change the same lines. Choose what to keep.".into(),
                undo: None,
                conflicts: true,
                messages: Vec::new(),
            });
        }
        Ok(Fixed::new(
            "You have the server\u{2019}s commits now. Push again to send yours.",
            Undo::Went { branch, before, after },
        ))
    }

    /// Takes the changes of a pushed commit back with a new commit.
    pub fn revert_sent(&self, c: &Commit, cache: &IdCache, cancel: &Cancel, on_line: OnLine<'_>) -> Result<Fixed> {
        let branch = self.on_branch()?;
        let before = self.here()?;
        let (r, _) = self.revert(c, cache, cancel, on_line)?;
        let after = self.here()?;
        if r == Merged::Conflicts {
            return Ok(Fixed {
                done: "Newer commits change the same lines. Choose what to keep.".into(),
                undo: None,
                conflicts: true,
                messages: Vec::new(),
            });
        }
        Ok(Fixed::new(
            "A new commit takes it back. Push it to send it to the server.",
            Undo::Went { branch, before, after },
        ))
    }

    // --------------------------------------------------------- not for git

    /// Takes files out of all commits that are not pushed yet, as if they had
    /// never been committed there. The files in the folder stay.
    pub fn take_out(&self, paths: &[RepoPath], ignore: bool, cache: &IdCache, cancel: &Cancel) -> Result<Fixed> {
        self.on_branch()?;
        let own = self.own_commits(cancel)?;
        let mut oldest = None;
        for c in &own {
            if self
                .commit_files(c, cancel)?
                .iter()
                .any(|f| paths.contains(&f.path) || f.old_path.as_ref().is_some_and(|o| paths.contains(o)))
            {
                oldest = Some(c.id.clone());
            }
        }
        let oldest = oldest.ok_or_else(not_any_more)?;
        let (branch, list) = self.movable(&oldest, cancel)?;
        let start = list[0].parents.first().cloned();
        let base = match &start {
            Some(p) => self.entries_of(p)?,
            None => Default::default(),
        };
        let clean: IndexState = paths
            .iter()
            .map(|p| (p.clone(), base.get(p).map(|e| (e.mode, e.oid.clone(), 0)).into_iter().collect()))
            .collect();
        let sign = self.signs_commits();
        let (_dir, index) = temp_index()?;
        let (mut parent, mut old_tree) = (start.clone(), None);
        let mut tree = match &start {
            Some(p) => self.raw_commit(p)?.tree,
            None => self.git().quiet(["mktree"]).stdin(Vec::new()).checked()?.text(),
        };
        for c in &list {
            cancel.check()?;
            self.git().quiet(["read-tree", &c.tree]).index(&index).checked()?;
            self.set_index(&index, &clean)?;
            let new = self.git().quiet(["write-tree"]).index(&index).checked()?.text();
            // It held nothing else. A commit that was empty on purpose stays.
            let was_empty = old_tree.as_ref() == Some(&c.tree);
            old_tree = Some(c.tree.clone());
            if new == tree && !was_empty {
                continue;
            }
            parent = Some(self.commit_like(c, &new, parent.as_deref(), &c.message, sign)?);
            tree = new;
        }
        let Some(after) = parent else {
            return Err(Error::unsupported(
                "The very first commit holds nothing else, so nothing would be left of it. Perch changed nothing. Take that file out and make a new repo instead.",
            ));
        };
        let before = list[list.len() - 1].id.clone();
        self.only_these_differ(&before, &after, paths)?;
        let new_files: Vec<&RepoPath> = paths.iter().filter(|p| !base.contains_key(*p)).collect();
        let done = if paths.len() == 1 { "The file is" } else { "The files are" };
        self.leave_out(
            branch,
            before,
            after,
            clean,
            if ignore { &new_files } else { &[] },
            "Before taking files out of commits",
            cache,
            cancel,
        )
        .map(|undo| Fixed::new(format!("{done} out of your commits. In your folder nothing was deleted."), undo))
    }

    fn only_these_differ(&self, a: &str, b: &str, paths: &[RepoPath]) -> Result<()> {
        let out = self.git().quiet(["diff-tree", "-r", "-z", "--name-only", "--no-renames", a, b]).checked()?.stdout;
        if out.split(|b| *b == 0).filter(|p| !p.is_empty()).any(|p| !paths.contains(&RepoPath::new(p))) {
            return Err(Error::unsupported("Other files would change too, so Perch changed nothing."));
        }
        Ok(())
    }

    /// The last step for files that leave git and stay in the folder.
    #[allow(clippy::too_many_arguments)]
    fn leave_out(
        &self,
        branch: String,
        before: String,
        after: String,
        clean: IndexState,
        ignore: &[&RepoPath],
        title: &str,
        cache: &IdCache,
        cancel: &Cancel,
    ) -> Result<Undo> {
        let index = self.index_state(&clean.keys().collect())?;
        let rules = RepoPath::from(".gitignore");
        let on_disk: Vec<RepoPath> =
            clean.keys().filter(|p| files::stat(self.root(), p).is_ok_and(|s| s.is_some())).cloned().collect();
        let (point, scan) = self.save_recovery(title, &on_disk, cache, cancel)?;
        if point.meta.head.as_ref() != Some(&before) {
            return Err(not_any_more());
        }
        crash_point();
        // The branch first. If Perch stops here, the files only look staged.
        self.set_ref(&branch, Some(&after), Some(&before))?;
        crash_point();
        self.set_index(&self.git_dir().join("index"), &clean)?;
        crash_point();
        let ignored: BTreeSet<RepoPath> = self.ignored(&on_disk)?.into_iter().collect();
        let add: Vec<&RepoPath> =
            ignore.iter().copied().filter(|p| on_disk.contains(p) && !ignored.contains(*p)).collect();
        let mut files = None;
        if !add.is_empty() && self.add_rules(&rules, &add, scan.stats.get(&rules)).is_ok() {
            files = Some((point, vec![rules]));
        }
        Ok(Undo::Moved { branch, before, after, index, files })
    }

    fn add_rules(&self, rules: &RepoPath, paths: &[&RepoPath], saved: Option<&files::Stat>) -> Result<()> {
        if saved.is_some_and(|s| !s.is_file()) {
            return Err(Error::unsupported("The file .gitignore is a link, so Perch does not change it."));
        }
        let mut text = match saved {
            Some(_) => {
                std::fs::read(rules.on_disk(self.root())).map_err(|e| Error::io(".gitignore could not be read", &e))?
            }
            None => Vec::new(),
        };
        let end: &[u8] = if text.windows(2).any(|w| w == b"\r\n") { b"\r\n" } else { b"\n" };
        if !text.is_empty() && !text.ends_with(b"\n") {
            text.extend_from_slice(end);
        }
        for p in paths {
            if p.as_bytes().iter().any(|b| matches!(b, b'\n' | b'\r')) {
                continue;
            }
            text.push(b'/');
            for b in p.as_bytes() {
                if matches!(b, b'*' | b'?' | b'[' | b']' | b'\\' | b' ') {
                    text.push(b'\\');
                }
                text.push(*b);
            }
            text.extend_from_slice(end);
        }
        let mut f = Replacement::new(self.root(), rules, 0o100_644)?;
        f.write(&text)?;
        f.finish(saved)
    }

    /// Makes a commit that takes files out of git from now on. They stay in
    /// the folder, and in the old commits.
    pub fn stop_tracking(
        &self,
        paths: &[RepoPath],
        cache: &IdCache,
        cancel: &Cancel,
        on_line: OnLine<'_>,
    ) -> Result<Fixed> {
        let branch = self.on_branch()?;
        let before = self.here()?;
        let tip: BTreeMap<RepoPath, Entry> = self.entries_of(&before)?;
        if paths.is_empty() || paths.iter().any(|p| !tip.contains_key(p)) {
            return Err(not_any_more());
        }
        let (_dir, index) = temp_index()?;
        self.git().quiet(["read-tree", &before]).index(&index).checked()?;
        let clean: IndexState = paths.iter().map(|p| (p.clone(), Vec::new())).collect();
        self.set_index(&index, &clean)?;
        let what = if let [one] = paths { one.to_string() } else { format!("{} files", paths.len()) };
        self.save_recovery("Before taking files out of git", paths, cache, cancel)?;
        let message = format!("Stop tracking {what}");
        // Made on the branch by git itself, with hooks and signing.
        self.git()
            .user(["commit", "--quiet", "--file=-"])
            .index(&index)
            .stdin(message)
            .cancel(cancel)
            .with_progress(on_line)?;
        crash_point();
        let after = self.here()?;
        let was = self.index_state(&clean.keys().collect())?;
        self.set_index(&self.git_dir().join("index"), &clean)?;
        // From here on it is the same as for commits that were not pushed.
        let on_disk: Vec<RepoPath> =
            paths.iter().filter(|p| files::stat(self.root(), p).is_ok_and(|s| s.is_some())).cloned().collect();
        let rules = RepoPath::from(".gitignore");
        let ignored: BTreeSet<RepoPath> = self.ignored(&on_disk)?.into_iter().collect();
        let add: Vec<&RepoPath> = on_disk.iter().filter(|p| !ignored.contains(*p)).collect();
        let mut files = None;
        if !add.is_empty() {
            let (point, scan) = self.save_recovery("Before changing .gitignore", &[], cache, cancel)?;
            if self.add_rules(&rules, &add, scan.stats.get(&rules)).is_ok() {
                files = Some((point, vec![rules]));
            }
        }
        let undo = Undo::Moved { branch, before, after, index: was, files };
        Ok(Fixed::new("Git stops tracking it from now on. Push to send that to the server.", undo))
    }

    // --------------------------------------------------------------- stuck

    /// Stops a merge or rebase. What was settled so far is saved.
    pub fn get_unstuck(&self, cache: &IdCache, cancel: &Cancel) -> Result<Fixed> {
        let op = self.operation().ok_or_else(not_any_more)?;
        let saved = self.can_start_again(op)?;
        let index = if saved.is_some() { self.whole_index()? } else { IndexState::new() };
        let point = self.abort_operation(cache, cancel)?;
        let undo = saved.map(|s| Undo::Stopped(Box::new(Stopped { point, index, ..s })));
        Ok(Fixed {
            done: format!("The {} was stopped. Everything is as it was before it.", name_of(op)),
            undo,
            conflicts: false,
            messages: Vec::new(),
        })
    }

    fn whole_index(&self) -> Result<IndexState> {
        let mut m = IndexState::new();
        for e in self.index_entries()? {
            m.entry(e.path).or_default().push((e.mode, e.oid, e.stage));
        }
        Ok(m)
    }

    /// Reads what is needed to start the same operation again. `None` if it is
    /// more than one simple step, which could not be repeated for sure.
    pub(crate) fn can_start_again(&self, op: Operation) -> Result<Option<Stopped>> {
        let read = |n: &str| std::fs::read_to_string(self.git_dir().join(n)).ok().map(|s| s.trim_end().to_owned());
        let one = |n: &str| read(n).filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_hexdigit()));
        let head = self.here()?;
        let o = self.git().quiet(["symbolic-ref", "--quiet", "HEAD"]).output()?;
        let branch = o.ok().then(|| o.text());
        let blank = Point {
            reference: String::new(),
            commit: String::new(),
            tree: String::new(),
            title: String::new(),
            meta: crate::snapshot::Meta::blank(),
        };
        let (other, tip, branch) = match op {
            Operation::Merge => (one("MERGE_HEAD"), None, branch),
            Operation::CherryPick => (one("CHERRY_PICK_HEAD"), None, branch),
            Operation::Revert => (one("REVERT_HEAD"), None, branch),
            Operation::Rebase => {
                let plain = |n: &str| {
                    read(n).is_some_and(|t| {
                        t.lines().all(|l| l.trim().is_empty() || l.starts_with('#') || l.starts_with("pick "))
                    })
                };
                let simple = plain("rebase-merge/done")
                    && plain("rebase-merge/git-rebase-todo")
                    && read("rebase-merge/autostash").is_none();
                if !simple {
                    return Ok(None);
                }
                let name = read("rebase-merge/head-name").filter(|n| n.starts_with("refs/heads/"));
                (one("REBASE_HEAD"), one("rebase-merge/orig-head"), name)
            }
            Operation::Bisect => return Ok(None),
        };
        let Some(other) = other else { return Ok(None) };
        if op != Operation::Rebase && self.git_dir().join("sequencer").exists()
            || op == Operation::Rebase && (tip.is_none() || branch.is_none())
        {
            return Ok(None);
        }
        if op != Operation::Merge && self.raw_commit(&other)?.parents.len() != 1 {
            return Ok(None);
        }
        let message = read("MERGE_MSG").unwrap_or_default();
        Ok(Some(Stopped { operation: op, branch, head, other, tip, message, point: blank, index: IndexState::new() }))
    }

    /// Starts a stopped operation again and puts all files back to how far the
    /// user had come.
    fn start_again(&self, s: &Stopped, cache: &IdCache, cancel: &Cancel) -> Result<()> {
        if self.operation().is_some() {
            return Err(not_any_more());
        }
        let o = self.git().quiet(["symbolic-ref", "--quiet", "HEAD"]).output()?;
        let at = o.ok().then(|| o.text());
        let expected = s.tip.as_ref().unwrap_or(&s.head);
        if at != s.branch || self.here()? != *expected {
            return Err(not_any_more());
        }
        self.recovery_if_changed("Before starting again", cache, cancel)?;
        let message: Vec<&str> = s.message.lines().take_while(|l| !l.starts_with("# Conflicts")).collect();
        let run = match s.operation {
            Operation::Merge => self
                .git()
                .user(["merge", "--no-commit", "--no-ff", "--no-autostash", "--no-overwrite-ignore", "-m"])
                .args([message.join("\n").trim(), &s.other]),
            Operation::CherryPick => self.git().user(["cherry-pick", &s.other]),
            Operation::Revert => self.git().user(["revert", "--no-edit", &s.other]),
            Operation::Rebase => {
                let from = format!("{}^", s.other);
                self.git().user(["rebase", "--no-autostash", "--onto", &s.head, &from])
            }
            Operation::Bisect => return Err(not_any_more()),
        };
        let r = run.output()?;
        let same = self.operation() == Some(s.operation) && self.here()? == s.head;
        if !same {
            // Back out of whatever came of it.
            if self.operation().is_some() {
                self.abort_operation(cache, cancel)?;
            } else if self.here()? != *expected {
                self.git().user(["reset", "--keep", expected]).checked()?;
            }
            return Err(Error::unsupported(format!(
                "Perch could not get the {} back to where it was, so it left everything as it is now. What you had settled is saved under \u{201c}Checkpoints and recovery points\u{201d}.",
                name_of(s.operation)
            ))
            .with_details(r.stderr));
        }
        // Everything that git tracks now or tracked then, and all saved files.
        let now = self.whole_index()?;
        let mut paths: BTreeSet<RepoPath> = now.keys().chain(s.index.keys()).cloned().collect();
        paths.extend(self.entries_of(&s.point.tree)?.into_keys());
        let paths: Vec<RepoPath> = paths.into_iter().collect();
        self.restore(&s.point, Some(&paths), cache, cancel)?;
        let wrong: IndexState = paths
            .iter()
            .filter(|p| now.get(*p) != s.index.get(*p))
            .map(|p| (p.clone(), s.index.get(p).cloned().unwrap_or_default()))
            .collect();
        self.set_index(&self.git_dir().join("index"), &wrong)
    }

    // ----------------------------------------------------------- no branch

    /// Leaves "detached HEAD": to a new branch with all commits made here, or
    /// back to a branch if there are none.
    pub fn leave_detached(
        &self,
        to: &Target<'_>,
        cache: &IdCache,
        cancel: &Cancel,
        on_line: OnLine<'_>,
    ) -> Result<Fixed> {
        if self.operation().is_some() || self.status(cancel)?.head != Head::Detached {
            return Err(not_any_more());
        }
        let commit = self.here()?;
        match to {
            Target::New(name) => {
                self.create_branch(name, None, cache, cancel)?;
                let undo = Undo::WasLoose { commit, made: Some((*name).to_owned()), on: full(name) };
                Ok(Fixed::new(format!("You are on the new branch \u{201c}{name}\u{201d}"), undo))
            }
            Target::Existing(b) => {
                let loose = ["rev-list", "--max-count=1", "HEAD", "--not", "--branches", "--remotes", "--tags"];
                if !self.git().quiet(loose).checked()?.stdout.is_empty() {
                    return Err(Error::unsupported(
                        "You made commits here that no branch has. Give them a branch first, or they get lost.",
                    ));
                }
                self.switch(b, Changes::Bring, cache, cancel, on_line)?;
                let on = full(&self.branch_or_error()?);
                let done = format!("You are on the branch \u{201c}{}\u{201d}", short(&on));
                Ok(Fixed::new(done, Undo::WasLoose { commit, made: None, on }))
            }
        }
    }

    // ---------------------------------------------------------------- undo

    /// Goes back to exactly before a fix, or does nothing if something else
    /// happened since then.
    pub fn undo_fix(&self, u: &Undo, cache: &IdCache, cancel: &Cancel) -> Result<()> {
        let expect = |branch: &str, commit: &str| -> Result<()> {
            if self.on_branch()? == branch && self.here()? == commit { Ok(()) } else { Err(not_any_more()) }
        };
        match u {
            Undo::Moved { branch, before, after, index, files } => {
                expect(branch, after)?;
                self.not_sent_since(before, after)?;
                self.save_recovery("Before undoing a fix", &[], cache, cancel)?;
                self.set_ref(branch, Some(before), Some(after))?;
                self.set_index(&self.git_dir().join("index"), index)?;
                if let Some((point, paths)) = files {
                    self.restore(point, Some(paths), cache, cancel)?;
                }
                Ok(())
            }
            Undo::Went { branch, before, after } => {
                expect(branch, after)?;
                self.not_sent_since(before, after)?;
                self.save_recovery("Before undoing a fix", &[], cache, cancel)?;
                // Keeps what is not committed, or does nothing.
                self.git().user(["reset", "--quiet", "--keep", before]).checked().map(|_| ())
            }
            Undo::Carried { from, from_before, from_after, to, to_before, to_after } => {
                expect(to, to_after)?;
                if self.is_pushed(to_after)? && to_before.as_ref() != Some(to_after) {
                    return Err(Error::unsupported(
                        "You pushed these commits already, so they stay where they are. Nothing was changed.",
                    ));
                }
                self.save_recovery("Before undoing a fix", &[], cache, cancel)?;
                self.set_ref(from, Some(from_before), Some(from_after))?;
                if let Err(e) = self.go_to(&[short(from)]) {
                    self.set_ref(from, Some(from_after), Some(from_before))?;
                    return Err(e);
                }
                self.set_ref(to, to_before.as_deref(), Some(to_after))
            }
            Undo::Files { point, paths } => self.restore(point, Some(paths), cache, cancel).map(|_| ()),
            Undo::Made { name, commit } => {
                let b = self.branches()?.into_iter().find(|b| b.remote.is_none() && b.name == *name);
                let b = b.filter(|b| b.commit == *commit).ok_or_else(not_any_more)?;
                self.delete_branch(&b)
            }
            Undo::WasLoose { commit, made, on } => {
                if self.on_branch()? != *on || made.is_some() && self.here()? != *commit {
                    return Err(not_any_more());
                }
                self.recovery_if_changed("Before undoing a fix", cache, cancel)?;
                self.go_to(&["--detach", commit])?;
                match made {
                    Some(_) => self.set_ref(on, None, Some(commit)),
                    None => Ok(()),
                }
            }
            Undo::Stopped(s) => self.start_again(s, cache, cancel),
        }
    }
}
