//! Looking at commits, and acting on them.

use crate::branch::Merged;
use crate::diff::{Diff, parse_patch};
use crate::error::{Error, Kind, Result};
use crate::git::{Cancel, OnLine, Run};
use crate::path::RepoPath;
use crate::repo::Repo;
use crate::snapshot::{IdCache, Point};
use std::collections::{HashMap, HashSet};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Commit {
    pub id: String,
    pub parents: Vec<String>,
    pub author: String,
    pub email: String,
    /// Seconds since 1970.
    pub when: i64,
    pub tags: Vec<String>,
    pub subject: String,
    pub body: String,
}

impl Commit {
    /// All of it, as it was written.
    pub fn message(&self) -> String {
        if self.body.is_empty() { self.subject.clone() } else { format!("{}\n\n{}", self.subject, self.body) }
    }

    pub fn short(&self) -> &str {
        &self.id[..self.id.len().min(7)]
    }
    pub fn is_merge(&self) -> bool {
        self.parents.len() > 1
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileKind {
    Added,
    Modified,
    Deleted,
    Renamed,
    TypeChanged,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommitFile {
    pub path: RepoPath,
    pub old_path: Option<RepoPath>,
    pub kind: FileKind,
}

const FORMAT: &str = "--format=%H%x1f%P%x1f%an%x1f%ae%x1f%at%x1f%D%x1f%s%x1f%b";

fn parse(record: &[u8]) -> Option<Commit> {
    let s = String::from_utf8_lossy(record);
    let f: Vec<&str> = s.trim_start_matches('\n').splitn(8, '\x1f').collect();
    let [id, parents, author, email, when, refs, subject, body] = f[..] else {
        return None;
    };
    Some(Commit {
        id: id.to_owned(),
        parents: parents.split_whitespace().map(str::to_owned).collect(),
        author: author.to_owned(),
        email: email.to_owned(),
        when: when.parse().unwrap_or(0),
        tags: refs.split(", ").filter_map(|r| r.strip_prefix("tag: ")).map(str::to_owned).collect(),
        subject: subject.to_owned(),
        body: body.trim_end().to_owned(),
    })
}

/// Where a list of commits starts.
#[derive(Clone, Copy)]
pub enum Start<'a> {
    One(&'a str),
    /// Many commits at once, by their ids.
    All(&'a [String]),
}

impl<'g> Start<'_> {
    fn add_to(self, run: Run<'g>) -> Run<'g> {
        match self {
            Self::One(from) => run.args(["--end-of-options", from, "--"]),
            // There can be more of them than fit on a command line.
            Self::All(ids) => run.arg("--stdin").stdin(ids.join("\n") + "\n"),
        }
    }
}

impl Repo {
    /// One page of history, newest first.
    pub fn log(&self, from: &str, skip: usize, count: usize, cancel: &Cancel) -> Result<Vec<Commit>> {
        if self.head()?.is_none() && from == "HEAD" {
            return Ok(Vec::new());
        }
        self.log_from(Start::One(from), skip, count, cancel)
    }

    pub(crate) fn log_from(&self, from: Start<'_>, skip: usize, count: usize, cancel: &Cancel) -> Result<Vec<Commit>> {
        let run = self.git().quiet([
            "log",
            "-z",
            "--decorate=short",
            "--date-order",
            FORMAT,
            &format!("--skip={skip}"),
            &format!("--max-count={count}"),
        ]);
        let out = from.add_to(run).cancel(cancel).checked()?.stdout;
        Ok(out.split(|b| *b == 0).filter_map(parse).collect())
    }

    /// The commits that changed a file with this text in its path. Git has to
    /// look at the files of every commit, so this is slow in a large repo.
    pub fn search_files(&self, from: Start<'_>, text: &str, max: usize, cancel: &Cancel) -> Result<HashSet<String>> {
        let text = text.trim();
        // Two letters are in almost every path.
        if text.chars().count() < 3 {
            return Ok(HashSet::new());
        }
        // Only the stars around it stand for something.
        let plain: String =
            text.chars().flat_map(|c| "\\*?[".contains(c).then_some('\\').into_iter().chain([c])).collect();
        let path = format!(":(top,icase)*{plain}*");
        let run = self.git().quiet(["log", "--format=%H", &format!("--max-count={max}")]).without_literal_paths();
        let run = match from {
            Start::One(_) => from.add_to(run).arg(path),
            Start::All(_) => from.add_to(run).args(["--", &path]),
        };
        let out = run.cancel(cancel).checked()?;
        Ok(out.text().lines().map(str::to_owned).collect())
    }

    /// Finds commits by message, author, email or id, and those in `also`.
    /// Stops after `max`.
    pub fn search_log(
        &self,
        from: Start<'_>,
        text: &str,
        also: &HashSet<String>,
        max: usize,
        cancel: &Cancel,
    ) -> Result<Vec<Commit>> {
        let words: Vec<String> = text.split_whitespace().map(str::to_lowercase).collect();
        let mut found = Vec::new();
        let mut rest: Vec<u8> = Vec::new();
        let check = |r: &[u8], found: &mut Vec<Commit>| {
            if let Some(c) = parse(r) {
                let hay = format!("{}\n{}\n{}\n{}\n{}", c.subject, c.body, c.author, c.email, c.tags.join("\n"))
                    .to_lowercase();
                if also.contains(&c.id) || words.iter().all(|w| hay.contains(w) || c.id.starts_with(w.as_str())) {
                    found.push(c);
                }
            }
        };
        from.add_to(self.git().quiet(["log", "-z", "--decorate=short", FORMAT])).cancel(cancel).stream(&mut |b| {
            rest.extend_from_slice(b);
            let mut start = 0;
            while let Some(i) = rest[start..].iter().position(|b| *b == 0) {
                check(&rest[start..start + i], &mut found);
                start += i + 1;
            }
            rest.drain(..start);
            found.len() < max
        })?;
        check(&rest, &mut found);
        found.truncate(max);
        Ok(found)
    }

    /// The tree a commit is compared with: its first parent, or nothing.
    fn before(&self, c: &Commit) -> String {
        c.parents.first().cloned().unwrap_or_else(|| self.empty_tree())
    }

    pub fn commit_files(&self, c: &Commit, cancel: &Cancel) -> Result<Vec<CommitFile>> {
        let out = self
            .git()
            .quiet(["diff-tree", "-r", "-z", "-M", "--name-status", "--no-ext-diff", &self.before(c), &c.id])
            .cancel(cancel)
            .checked()?
            .stdout;
        let mut parts = out.split(|b| *b == 0).filter(|p| !p.is_empty());
        let mut v = Vec::new();
        while let (Some(k), Some(p)) = (parts.next(), parts.next()) {
            let kind = match k[0] {
                b'A' => FileKind::Added,
                b'D' => FileKind::Deleted,
                b'T' => FileKind::TypeChanged,
                b'R' => FileKind::Renamed,
                _ => FileKind::Modified,
            };
            let (path, old_path) =
                if kind == FileKind::Renamed { (parts.next().unwrap_or(p), Some(RepoPath::new(p))) } else { (p, None) };
            v.push(CommitFile { path: RepoPath::new(path), old_path, kind });
        }
        Ok(v)
    }

    /// Added and deleted lines of each file. Not of files that are no text.
    pub fn commit_counts(&self, c: &Commit, cancel: &Cancel) -> Result<HashMap<RepoPath, (usize, usize)>> {
        let out = self
            .git()
            .quiet([
                "diff-tree",
                "-r",
                "-z",
                "-M",
                "--numstat",
                "--no-ext-diff",
                "--no-textconv",
                &self.before(c),
                &c.id,
            ])
            .cancel(cancel)
            .checked()?
            .stdout;
        let mut parts = out.split(|b| *b == 0);
        let mut all = HashMap::new();
        while let Some(p) = parts.next() {
            let mut f = p.splitn(3, |b| *b == b'\t');
            let (Some(add), Some(del), Some(path)) = (f.next(), f.next(), f.next()) else { continue };
            // A renamed file has both names after it, the old one first.
            let path = if path.is_empty() { parts.nth(1).unwrap_or_default() } else { path };
            let n = |b: &[u8]| std::str::from_utf8(b).ok()?.parse().ok();
            if let (Some(add), Some(del)) = (n(add), n(del)) {
                all.insert(RepoPath::new(path), (add, del));
            }
        }
        Ok(all)
    }

    pub fn commit_diff(&self, c: &Commit, f: &CommitFile, limit: usize, cancel: &Cancel) -> Result<Diff> {
        let mut run = self
            .git()
            .quiet([
                "diff-tree",
                "-r",
                "-M",
                "--patch",
                "--no-ext-diff",
                "--no-textconv",
                "--no-color",
                "--submodule=short",
                &self.before(c),
                &c.id,
                "--",
            ])
            .arg(f.path.as_os_str());
        if let Some(o) = &f.old_path {
            run = run.arg(o.as_os_str());
        }
        match run.limit(limit).cancel(cancel).checked() {
            Ok(o) => parse_patch(o.stdout),
            Err(e) if e.kind == Kind::Unsupported => {
                Ok(Diff { old_mode: 0, new_mode: 0, content: crate::diff::Content::TooLarge })
            }
            Err(e) => Err(e),
        }
    }

    /// Makes a new commit that undoes an old one.
    pub fn revert(
        &self,
        c: &Commit,
        cache: &IdCache,
        cancel: &Cancel,
        on_line: OnLine<'_>,
    ) -> Result<(Merged, Option<Point>)> {
        self.replay("revert", c, cache, cancel, on_line)
    }

    /// Copies a commit onto the current branch.
    pub fn cherry_pick(
        &self,
        c: &Commit,
        cache: &IdCache,
        cancel: &Cancel,
        on_line: OnLine<'_>,
    ) -> Result<(Merged, Option<Point>)> {
        self.replay("cherry-pick", c, cache, cancel, on_line)
    }

    fn replay(
        &self,
        how: &str,
        c: &Commit,
        cache: &IdCache,
        cancel: &Cancel,
        on_line: OnLine<'_>,
    ) -> Result<(Merged, Option<Point>)> {
        if self.operation().is_some() {
            return Err(Error::unsupported("Finish or stop the merge first."));
        }
        let point = self.recovery_if_changed(
            &format!("Before {} \u{201c}{}\u{201d}", if how == "revert" { "reverting" } else { "copying" }, c.subject),
            cache,
            cancel,
        )?;
        let mut run = self.git().user([how]);
        if how == "revert" {
            run = run.arg("--no-edit");
        }
        if c.is_merge() {
            run = run.args(["-m", "1"]);
        }
        let r = run.arg(&c.id).cancel(cancel).with_progress(on_line);
        match r {
            Ok(_) => Ok((Merged::Done, point)),
            Err(e) if e.kind == Kind::Cancelled => {
                if self.operation().is_some() {
                    let _ = self.git().user([how, "--abort"]).output();
                }
                Err(e)
            }
            Err(e) if self.operation().is_some() => {
                if self.status(cancel)?.conflicts() > 0 {
                    return Ok((Merged::Conflicts, point));
                }
                // The commit would be empty: its changes are already here.
                let _ = self.git().user([how, "--abort"]).output();
                Err(Error::new(Kind::Invalid, "These changes are already in this branch, so there was nothing to do.")
                    .with_details(e.details))
            }
            Err(e) => Err(e),
        }
    }

    pub fn check_tag_name(&self, name: &str) -> Result<()> {
        let full = format!("refs/tags/{name}");
        if name.starts_with('-') || !self.git().quiet(["check-ref-format", &full]).output()?.ok() {
            return Err(Error::new(
                Kind::Invalid,
                "A tag name cannot have spaces or special characters such as ~ ^ : ? *.",
            ));
        }
        if self.git().quiet(["show-ref", "--verify", "--quiet", &full]).output()?.ok() {
            return Err(Error::new(Kind::Invalid, "A tag with this name already exists."));
        }
        Ok(())
    }

    pub fn create_tag(&self, name: &str, commit: &str, message: &str) -> Result<()> {
        self.check_tag_name(name)?;
        let run = if message.trim().is_empty() {
            self.git().user(["tag", "--no-sign", "--", name, commit])
        } else {
            self.git().user(["tag", "--annotate", "--file=-", "--", name, commit]).stdin(message)
        };
        run.checked().map(|_| ())
    }

    pub fn delete_tag(&self, name: &str) -> Result<()> {
        self.git().user(["tag", "--delete", "--", name]).checked().map(|_| ())
    }

    pub fn push_tag(&self, name: &str, cancel: &Cancel, on_line: OnLine<'_>) -> Result<()> {
        let r = self
            .default_remote()?
            .ok_or_else(|| Error::new(Kind::RemoteNotFound, "This repo is not connected to a server yet."))?;
        self.git()
            .user(["push", "--progress", "--", &r, &format!("refs/tags/{name}")])
            .cancel(cancel)
            .with_progress(on_line)
            .map(|_| ())
    }

    /// The newest commits that are on no server yet, at most `max`.
    pub fn unpushed(&self, from: &str, max: usize, cancel: &Cancel) -> Result<HashSet<String>> {
        self.unpushed_from(Start::One(from), max, cancel)
    }

    pub fn unpushed_from(&self, from: Start<'_>, max: usize, cancel: &Cancel) -> Result<HashSet<String>> {
        let run = self.git().quiet(["rev-list", &format!("--max-count={max}"), "--not", "--remotes", "--not"]);
        let out = from.add_to(run).cancel(cancel).checked()?;
        Ok(out.text().lines().map(str::to_owned).collect())
    }

    pub fn is_on_this_branch(&self, commit: &str) -> Result<bool> {
        Ok(self.git().quiet(["merge-base", "--is-ancestor", commit, "HEAD"]).output()?.ok())
    }

    /// Is this commit already on the server?
    pub fn is_pushed(&self, commit: &str) -> Result<bool> {
        let out = self
            .git()
            .quiet(["for-each-ref", "--count=1", "--format=x", "--contains", commit, "refs/remotes/"])
            .checked()?;
        Ok(!out.stdout.is_empty())
    }
}
