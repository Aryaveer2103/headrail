//! Cleaning up commits that nobody else has yet: another order, two in one,
//! another message, one split in two.
//!
//! The new commits are built on the side. The branch moves in one step at the
//! very end, and only if the files are exactly the same as before. So the
//! working files and the index never change, and a crash leaves all as it was.

use crate::diff::{TextDiff, with_selected};
use crate::error::{Error, Kind, Result};
use crate::git::Cancel;
use crate::history::{Commit, CommitFile, FileKind};
use crate::path::RepoPath;
use crate::repo::Repo;
use crate::snapshot::{IdCache, Point, crash_point, temp_index};
use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;

/// More than this at once is no cleaning up.
const MOST: usize = 500;

/// One commit of the new history.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Group {
    /// The old commits whose changes it holds, oldest first.
    pub commits: Vec<String>,
    /// `None` keeps the message, or joins the messages of several.
    pub message: Option<String>,
}

impl Group {
    pub fn same(id: &str) -> Self {
        Self { commits: vec![id.to_owned()], message: None }
    }
}

/// A file of a commit for the first half of a split.
pub struct Part<'a> {
    pub file: &'a CommitFile,
    /// `None` takes the whole file.
    pub lines: Option<(&'a TextDiff, &'a [bool])>,
}

#[derive(Clone, Debug)]
pub struct Rewritten {
    pub branch: String,
    pub before: String,
    pub after: String,
    /// The new commit that came from the one the user acted on.
    pub commit: String,
    pub point: Point,
}

/// A commit exactly as git stores it.
pub(crate) struct Raw {
    pub(crate) id: String,
    pub(crate) tree: String,
    pub(crate) parents: Vec<String>,
    pub(crate) author: Vec<u8>,
    pub(crate) committed: Vec<u8>,
    pub(crate) encoding: Option<Vec<u8>>,
    pub(crate) signed: bool,
    pub(crate) message: Vec<u8>,
}

impl Raw {
    fn parse(id: &str, data: &[u8]) -> Option<Self> {
        let end = data.windows(2).position(|w| w == b"\n\n")?;
        let mut r = Self {
            id: id.to_owned(),
            tree: String::new(),
            parents: Vec::new(),
            author: Vec::new(),
            committed: Vec::new(),
            encoding: None,
            signed: false,
            message: data[end + 2..].to_vec(),
        };
        for line in data[..end].split(|b| *b == b'\n') {
            let Some(at) = line.iter().position(|b| *b == b' ') else { continue };
            let value = &line[at + 1..];
            match &line[..at] {
                b"tree" => r.tree = String::from_utf8_lossy(value).into_owned(),
                b"parent" => r.parents.push(String::from_utf8_lossy(value).into_owned()),
                b"author" => r.author = value.to_vec(),
                b"committer" => r.committed = value.to_vec(),
                b"encoding" => r.encoding = Some(value.to_vec()),
                b"gpgsig" | b"gpgsig-sha256" => r.signed = true,
                _ => {}
            }
        }
        (!r.tree.is_empty()).then_some(r)
    }

    pub(crate) fn subject(&self) -> String {
        let text = String::from_utf8_lossy(&self.message);
        text.lines().next().filter(|l| !l.trim().is_empty()).unwrap_or("(no message)").trim().to_owned()
    }
}

/// Name, email and date of "Name <email> 123 +0100".
fn person(line: &[u8]) -> Option<[Vec<u8>; 3]> {
    let open = line.iter().rposition(|b| *b == b'<')?;
    let close = line.iter().rposition(|b| *b == b'>').filter(|c| *c > open)?;
    let date = [b"@", line[close + 1..].trim_ascii()].concat();
    Some([line[..open].trim_ascii().to_vec(), line[open + 1..close].to_vec(), date])
}

pub(crate) fn changed_meanwhile() -> Error {
    Error::new(
        Kind::ChangedMeanwhile,
        "The branch changed while Headrail was working, so Headrail changed nothing. Please try again.",
    )
}

impl Repo {
    pub(crate) fn raw_commit(&self, id: &str) -> Result<Raw> {
        let o = self.git().quiet(["cat-file", "commit", id]).env("GIT_NO_REPLACE_OBJECTS", "1").checked()?;
        Raw::parse(id, &o.stdout)
            .ok_or_else(|| Error::unsupported("A commit has a form that Headrail does not understand."))
    }

    /// The commits from `oldest` to the tip of the current branch, oldest
    /// first. Refuses if one of them must not change, and says why.
    pub(crate) fn movable(&self, oldest: &str, cancel: &Cancel) -> Result<(String, Vec<Raw>)> {
        if self.operation().is_some() {
            return Err(Error::unsupported("Finish or stop the merge first."));
        }
        let o = self.git().quiet(["symbolic-ref", "--quiet", "HEAD"]).output()?;
        if !o.ok() {
            return Err(Error::unsupported("You are not on a branch, so there is no branch to change."));
        }
        let branch = o.text();
        let head = self.head()?.ok_or_else(|| Error::new(Kind::Invalid, "There are no commits yet."))?;
        let mut list = Vec::new();
        let mut at = head;
        loop {
            cancel.check()?;
            let c = self.raw_commit(&at)?;
            if c.parents.len() > 1 {
                return Err(Error::unsupported(format!(
                    "\u{201c}{}\u{201d} joins two branches (a merge). Headrail does not change such commits or older ones.",
                    c.subject()
                )));
            }
            let parent = c.parents.first().cloned();
            let last = c.id == oldest;
            list.push(c);
            match parent {
                _ if last => break,
                Some(p) if list.len() < MOST => at = p,
                Some(_) => return Err(Error::unsupported("This commit is too far back to be cleaned up.")),
                None => return Err(Error::unsupported("This commit is not on the current branch.")),
            }
        }
        // Everything newer than a commit that others have is ours alone, so
        // only the oldest one has to be asked about.
        if self.is_pushed(oldest)? {
            return Err(Error::unsupported(
                "This commit is on the server already. Others may have built on it, and changing it now would leave them with two versions of the same work. Undo it with a new commit instead (revert).",
            ));
        }
        let ids: Vec<&str> = list.iter().map(|c| c.id.as_str()).collect();
        let tags = self
            .git()
            .quiet(["for-each-ref", "--format=%(objectname) %(*objectname) %(refname:short)", "refs/tags/"])
            .checked()?
            .text();
        for l in tags.lines() {
            let mut w = l.splitn(3, ' ');
            let (a, b, name) = (w.next().unwrap_or(""), w.next().unwrap_or(""), w.next().unwrap_or(""));
            if ids.contains(&a) || ids.contains(&b) {
                return Err(Error::unsupported(format!(
                    "The tag \u{201c}{name}\u{201d} belongs to one of these commits and would stay on the old version. Delete the tag first if you do not need it."
                )));
            }
        }
        list.reverse();
        Ok((branch, list))
    }

    /// Says why this commit cannot be cleaned up, if so.
    pub fn check_clean_up(&self, commit: &str, cancel: &Cancel) -> Result<()> {
        self.movable(commit, cancel).map(|_| ())
    }

    /// Adds what `c` changed to the files in `tree`. Writes only new objects.
    pub(crate) fn add_changes(
        &self,
        tree: &str,
        c: &Raw,
        cancel: &Cancel,
    ) -> Result<std::result::Result<String, Vec<RepoPath>>> {
        let old = match c.parents.first() {
            Some(p) => self.raw_commit(p)?.tree,
            None => self.git().quiet(["mktree"]).stdin(Vec::new()).checked()?.text(),
        };
        if old == tree {
            return Ok(Ok(c.tree.clone()));
        }
        let wrap = |t: &str| self.commit_tree(t, &[], "Made by Headrail");
        let o = self
            .git()
            .quiet(["merge-tree", "--write-tree", "--no-messages", "--name-only", "-z"])
            .arg(format!("--merge-base={}", wrap(&old)?))
            .args([wrap(tree)?, wrap(&c.tree)?])
            .cancel(cancel)
            .output()?;
        if o.code > 1 {
            return Err(Error::from_git("git merge-tree", &o.stderr, ""));
        }
        let mut parts = o.stdout.split(|b| *b == 0).filter(|p| !p.is_empty());
        let result = String::from_utf8_lossy(parts.next().unwrap_or_default()).trim().to_owned();
        Ok(if o.code == 1 { Err(parts.map(RepoPath::new).collect()) } else { Ok(result) })
    }

    /// A commit like `like`, with the same author, dates, and signed if that was.
    pub(crate) fn commit_like(
        &self,
        like: &Raw,
        tree: &str,
        parent: Option<&str>,
        message: &[u8],
        sign: bool,
    ) -> Result<String> {
        let strange =
            || Error::unsupported("A commit has an author that Headrail cannot keep, so Headrail changed nothing.");
        let [name, email, date] = person(&like.author).ok_or_else(strange)?;
        let [_, _, committed] = person(&like.committed).ok_or_else(strange)?;
        if name.is_empty() {
            return Err(strange());
        }
        // Signing starts the user's own program, just like a normal commit.
        let mut r = if sign || like.signed {
            self.git().user(["-c", "log.showSignature=false"])
        } else {
            self.git().quiet::<&str>([])
        };
        if let Some(e) = &like.encoding {
            r = r.arg("-c").arg(OsString::from_vec([b"i18n.commitEncoding=", e.as_slice()].concat()));
        }
        r = r.args(["commit-tree", tree]);
        if let Some(p) = parent {
            r = r.args(["-p", p]);
        }
        r = if sign || like.signed { r.arg("-S") } else { r.arg("--no-gpg-sign") };
        let made = r
            .args(["-F", "-"])
            .env("GIT_AUTHOR_NAME", OsString::from_vec(name.clone()))
            .env("GIT_AUTHOR_EMAIL", OsString::from_vec(email.clone()))
            .env("GIT_AUTHOR_DATE", OsString::from_vec(date.clone()))
            .env("GIT_COMMITTER_DATE", OsString::from_vec(committed))
            .stdin(message)
            .checked()?
            .text();
        // Git tidies odd names. Then the author would not be the same.
        if self.raw_commit(&made)?.author != like.author {
            return Err(strange());
        }
        Ok(made)
    }

    pub(crate) fn signs_commits(&self) -> bool {
        self.git().quiet(["config", "--type=bool", "commit.gpgSign"]).output().is_ok_and(|o| o.text() == "true")
    }

    /// Gives the newest commits of the current branch this form. The groups
    /// must hold every commit from the oldest one in them to the newest.
    /// `focus` is the old commit that the user acted on.
    pub fn arrange(&self, order: &[Group], focus: &str, cache: &IdCache, cancel: &Cancel) -> Result<Rewritten> {
        let head = self.head()?.unwrap_or_default();
        let mut wanted: Vec<&str> = order.iter().flat_map(|g| g.commits.iter().map(String::as_str)).collect();
        // The oldest is the one that has all others above it.
        let log = self
            .git()
            .quiet(["rev-list", "--first-parent", &format!("--max-count={MOST}"), &head, "--"])
            .checked()?
            .text();
        let ids: Vec<&str> = log.lines().take(wanted.len()).collect();
        let oldest = ids.last().copied().unwrap_or_default().to_owned();
        let mut have = ids;
        have.sort_unstable();
        wanted.sort_unstable();
        if wanted.is_empty() || wanted != have || order.iter().any(|g| g.commits.is_empty()) {
            return Err(changed_meanwhile());
        }
        let (branch, old) = self.movable(&oldest, cancel)?;
        let get = |id: &str| old.iter().find(|c| c.id == id).ok_or_else(changed_meanwhile);
        let sign = self.signs_commits();
        let mut parent = old[0].parents.first().cloned();
        let mut tree = match &parent {
            Some(p) => self.raw_commit(p)?.tree,
            None => self.git().quiet(["mktree"]).stdin(Vec::new()).checked()?.text(),
        };
        let mut result = String::new();
        for (i, g) in order.iter().enumerate() {
            cancel.check()?;
            let first = get(&g.commits[0])?;
            // Nothing below it changed: it stays the very same commit.
            if g.commits.len() == 1 && g.message.is_none() && first.parents.first() == parent.as_ref() {
                (parent, tree) = (Some(first.id.clone()), first.tree.clone());
            } else {
                for id in &g.commits {
                    let c = get(id)?;
                    tree = match self.add_changes(&tree, c, cancel)? {
                        Ok(t) => t,
                        Err(files) => return Err(does_not_fit(c, &old, order, i, &files)),
                    };
                }
                let message = match &g.message {
                    Some(m) => m.trim().as_bytes().to_vec(),
                    None => joined(&g.commits.iter().map(|id| get(id)).collect::<Result<Vec<_>>>()?),
                };
                if message.trim_ascii().is_empty() {
                    return Err(Error::new(Kind::Invalid, "Write a short summary of the change first."));
                }
                parent = Some(self.commit_like(first, &tree, parent.as_deref(), &message, sign)?);
            }
            if g.commits.iter().any(|c| c == focus) {
                result = parent.clone().unwrap_or_default();
            }
        }
        self.finish_rewrite(
            branch,
            &old,
            parent.unwrap_or_default(),
            result,
            "Before cleaning up commits",
            cache,
            cancel,
        )
    }

    /// Makes two commits of one. The first gets `parts`, the second the rest.
    pub fn split_commit(
        &self,
        commit: &str,
        parts: &[Part<'_>],
        messages: [&str; 2],
        cache: &IdCache,
        cancel: &Cancel,
    ) -> Result<Rewritten> {
        if messages.iter().any(|m| m.trim().is_empty()) {
            return Err(Error::new(Kind::Invalid, "Both commits need a short summary."));
        }
        let (branch, old) = self.movable(commit, cancel)?;
        let c = &old[0];
        let before = match c.parents.first() {
            Some(p) => self.raw_commit(p)?.tree,
            None => self.git().quiet(["mktree"]).stdin(Vec::new()).checked()?.text(),
        };
        let half = self.tree_with(&before, &c.tree, parts)?;
        if half == before || half == c.tree {
            return Err(Error::new(Kind::Invalid, "Each of the two commits needs at least one change."));
        }
        let sign = self.signs_commits();
        let first =
            self.commit_like(c, &half, c.parents.first().map(String::as_str), messages[0].trim().as_bytes(), sign)?;
        let mut parent = self.commit_like(c, &c.tree, Some(&first), messages[1].trim().as_bytes(), sign)?;
        for c in &old[1..] {
            cancel.check()?;
            parent = self.commit_like(c, &c.tree, Some(&parent), &c.message, sign)?;
        }
        self.finish_rewrite(branch, &old, parent, first, "Before splitting a commit", cache, cancel)
    }

    /// `before` with only these parts of the step to `after`.
    fn tree_with(&self, before: &str, after: &str, parts: &[Part<'_>]) -> Result<String> {
        let (old, new) = (self.entries_of(before)?, self.entries_of(after)?);
        let (_dir, index) = temp_index()?;
        self.git().quiet(["read-tree", before]).index(&index).checked()?;
        let null = self.null_oid();
        let (mut gone, mut list) = (Vec::new(), Vec::new());
        let line = |to: &mut Vec<u8>, mode: u32, oid: &str, p: &RepoPath| {
            to.extend_from_slice(format!("{mode:o} {oid} 0\t").as_bytes());
            to.extend_from_slice(p.as_bytes());
            to.push(0);
        };
        for p in parts {
            let path = &p.file.path;
            for old in p.file.old_path.iter().chain([path]) {
                line(&mut gone, 0, &null, old);
            }
            let Some((d, on)) = p.lines else {
                if let Some(e) = new.get(path) {
                    line(&mut list, e.mode, &e.oid, path);
                }
                continue;
            };
            if on.len() != d.lines.len() || matches!(p.file.kind, FileKind::Renamed | FileKind::TypeChanged) {
                return Err(Error::unsupported(format!(
                    "Single lines of \u{201c}{path}\u{201d} cannot be chosen. Pick the whole file."
                )));
            }
            let from = old.get(path);
            let base = from.map_or(Ok(Vec::new()), |e| self.blob(&e.oid, crate::diff::HUGE))?;
            let text = with_selected(&base, d, |i| on[i])?;
            let mode = from.or(new.get(path)).map_or(0o100_644, |e| e.mode);
            line(&mut list, mode, &self.write_blob(&text)?, path);
        }
        gone.extend(list);
        self.git().quiet(["update-index", "-z", "--index-info"]).index(&index).stdin(gone).checked()?;
        Ok(self.git().quiet(["write-tree"]).index(&index).checked()?.text())
    }

    /// Checks that the files are the same, saves a way back, moves the branch.
    #[allow(clippy::too_many_arguments)]
    fn finish_rewrite(
        &self,
        branch: String,
        old: &[Raw],
        after: String,
        commit: String,
        title: &str,
        cache: &IdCache,
        cancel: &Cancel,
    ) -> Result<Rewritten> {
        let tip = &old[old.len() - 1];
        if after == tip.id {
            return Err(Error::new(Kind::Invalid, "This changes nothing."));
        }
        if self.raw_commit(&after)?.tree != tip.tree {
            return Err(Error::new(
                Kind::Conflict,
                "The files would not be the same as before, so Headrail changed nothing. Your commits are as they were.",
            ));
        }
        crash_point();
        // It holds on to the old commits too, as the newest one is its parent.
        let (point, _) = self.save_recovery(title, &[], cache, cancel)?;
        if point.meta.head.as_ref() != Some(&tip.id) {
            return Err(changed_meanwhile());
        }
        crash_point();
        self.move_branch(&branch, &after, &tip.id, "headrail: change commits")?;
        crash_point();
        Ok(Rewritten { branch, before: tip.id.clone(), after, commit, point })
    }

    /// Only if the branch is still current and still where we saw it.
    pub(crate) fn move_branch(&self, branch: &str, to: &str, from: &str, why: &str) -> Result<()> {
        if self.git().quiet(["symbolic-ref", "--quiet", "HEAD"]).output()?.text() != branch {
            return Err(changed_meanwhile());
        }
        match self.git().user(["update-ref", "-m", why, "--", branch, to, from]).checked() {
            Ok(_) => Ok(()),
            Err(e) if e.kind == Kind::Git && self.head()?.as_deref() != Some(from) => Err(changed_meanwhile()),
            Err(e) => Err(e),
        }
    }

    /// Brings the old commits back. Files stay as they are now.
    pub fn undo_rewrite(&self, r: &Rewritten) -> Result<()> {
        if self.operation().is_some() {
            return Err(Error::unsupported("Finish or stop the merge first."));
        }
        if self.head()?.as_ref() != Some(&r.after) {
            return Err(Error::unsupported(
                "There are new commits since then, so Headrail cannot simply go back. Nothing was changed.",
            ));
        }
        self.not_sent_since(&r.before, &r.after)?;
        self.move_branch(&r.branch, &r.before, &r.after, "headrail: undo changed commits")
    }

    /// Going back from `after` to `before` must not leave the server with
    /// another version of the same work.
    pub(crate) fn not_sent_since(&self, before: &str, after: &str) -> Result<()> {
        let inside = |a: &str, b: &str| -> Result<bool> {
            Ok(self.git().quiet(["merge-base", "--is-ancestor", a, b]).output()?.ok())
        };
        if self.is_pushed(after)? && !inside(after, before)? && !inside(before, after)? {
            return Err(Error::unsupported(
                "You pushed this already, so going back would leave you and the server with two versions. Nothing was changed.",
            ));
        }
        Ok(())
    }

    /// The newest commits that may be cleaned up, newest first: on no server,
    /// not a merge, and nothing like that above them.
    pub fn own_commits(&self, cancel: &Cancel) -> Result<Vec<Commit>> {
        let Some(head) = self.head()? else { return Ok(Vec::new()) };
        let ours = self.unpushed(&head, MOST, cancel)?;
        let mut next = Some(head.clone());
        let mut list = Vec::new();
        for c in self.log(&head, 0, ours.len(), cancel)? {
            if next.as_ref() != Some(&c.id) || c.is_merge() || !ours.contains(&c.id) {
                break;
            }
            next = c.parents.first().cloned();
            list.push(c);
        }
        Ok(list)
    }
}

/// The messages of several commits, as they were. Other authors get credit.
fn joined(list: &[&Raw]) -> Vec<u8> {
    if let [one] = list {
        return one.message.clone();
    }
    let mut text: Vec<u8> = Vec::new();
    for c in list {
        if !text.is_empty() {
            text.extend_from_slice(b"\n\n");
        }
        text.extend_from_slice(c.message.trim_ascii());
    }
    text
}

/// "Also by" lines for a commit made from the work of several people.
pub fn credits(list: &[Commit]) -> String {
    let mut seen: Vec<&str> = list.first().map(|c| c.email.as_str()).into_iter().collect();
    let mut out = String::new();
    for c in list.iter().skip(1) {
        if !seen.contains(&c.email.as_str()) {
            seen.push(&c.email);
            out.push_str(&format!("\nCo-authored-by: {} <{}>", c.author, c.email));
        }
    }
    out
}

/// Names the commit it needs, if that can be told.
fn does_not_fit(c: &Raw, old: &[Raw], order: &[Group], at: usize, files: &[RepoPath]) -> Error {
    let place = |id: &str| old.iter().position(|o| o.id == id);
    let done: Vec<&String> = order[..=at].iter().flat_map(|g| &g.commits).collect();
    // Older ones that would now come after it.
    let needs = old[..place(&c.id).unwrap_or(0)].iter().rev().find(|o| !done.contains(&&o.id));
    let why = match needs {
        Some(n) => format!("\u{201c}{}\u{201d} builds on \u{201c}{}\u{201d}", c.subject(), n.subject()),
        None => format!("\u{201c}{}\u{201d} changes the same lines as another commit that it would pass", c.subject()),
    };
    let names: Vec<String> = files.iter().take(3).map(|f| format!("\u{201c}{f}\u{201d}")).collect();
    let more = if files.len() > 3 { " and others" } else { "" };
    let place = if names.is_empty() { String::new() } else { format!(" in {}{more}", names.join(", ")) };
    Error::new(
        Kind::Conflict,
        format!("{why}{place}, so this order does not work. Nothing has changed, and your commits are as they were."),
    )
}
