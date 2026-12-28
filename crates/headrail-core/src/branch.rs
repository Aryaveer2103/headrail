//! Branches, stashes and switching between them.

use crate::error::{Error, Kind, Result};
use crate::git::{Cancel, OnLine};
use crate::repo::Repo;
use crate::snapshot::{IdCache, Point};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Branch {
    /// `main`, or `origin/main` for a branch on a server.
    pub name: String,
    pub remote: Option<String>,
    pub current: bool,
    pub commit: String,
    pub subject: String,
    /// Seconds since 1970.
    pub when: i64,
    pub upstream: Option<String>,
    /// Another folder has this branch checked out.
    pub elsewhere: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeletedBranch {
    pub reference: String,
    pub name: String,
    pub commit: String,
    /// Milliseconds since 1970.
    pub when: u64,
}

/// What to do with uncommitted changes when switching.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Changes {
    Bring,
    Stash,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Merged {
    AlreadyUpToDate,
    Done,
    Conflicts,
}

/// Turns what someone typed into a name git accepts, as far as possible.
pub fn tidy_branch_name(typed: &str) -> String {
    let mut s = String::new();
    for c in typed.trim().chars() {
        let c = if c.is_whitespace() || c.is_control() || "~^:?*[\\\"'<>|".contains(c) { '-' } else { c };
        if !(c == '-' && s.ends_with('-')) && !(c == '.' && s.ends_with('.')) && !(c == '/' && s.ends_with('/')) {
            s.push(c);
        }
    }
    s.trim_matches(|c| matches!(c, '-' | '/' | '.')).replace("@{", "-")
}

/// A branch in the short list beside the views.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Near {
    pub branch: Branch,
    /// Compared with its own branch on the server, if it has one.
    pub ahead: u32,
    pub behind: u32,
}

/// `ahead 2, behind 1`, as git writes it.
fn track(text: &str) -> (u32, u32) {
    let n = |word: &str| text.split(", ").find_map(|p| p.strip_prefix(word)?.trim().parse().ok()).unwrap_or(0);
    (n("ahead "), n("behind "))
}

fn local(name: &str) -> String {
    format!("refs/heads/{name}")
}

impl Repo {
    pub fn branches(&self) -> Result<Vec<Branch>> {
        let format = "--format=%(refname)%00%(objectname)%00%(HEAD)%00%(upstream:short)%00%(committerdate:unix)%00%(symref)%00%(worktreepath)%00%(contents:subject)%00";
        let out = self
            .git()
            .quiet(["for-each-ref", "--sort=-committerdate", format, "refs/heads/", "refs/remotes/"])
            .checked()?
            .stdout;
        let f: Vec<_> = out.split(|b| *b == 0).map(String::from_utf8_lossy).collect();
        Ok(f.as_chunks::<8>()
            .0
            .iter()
            .filter(|c| c[5].is_empty())
            .filter_map(|c| {
                let full = c[0].trim_start_matches('\n');
                let (name, remote) = match full.strip_prefix("refs/heads/") {
                    Some(n) => (n, None),
                    None => {
                        let n = full.strip_prefix("refs/remotes/")?;
                        (n, Some(n.split('/').next()?.to_owned()))
                    }
                };
                let current = c[2] == "*";
                Some(Branch {
                    name: name.to_owned(),
                    remote,
                    current,
                    commit: c[1].to_string(),
                    subject: c[7].to_string(),
                    when: c[4].parse().unwrap_or(0),
                    upstream: (!c[3].is_empty()).then(|| c[3].to_string()),
                    elsewhere: !current && !c[6].is_empty(),
                })
            })
            .collect())
    }

    /// The local branches that were used last, at most `most` of them, with how
    /// far each is from the server. Asking for all would be slow with thousands.
    pub fn recent_branches(&self, most: usize) -> Result<Vec<Near>> {
        let format = "--format=%(refname)%00%(objectname)%00%(HEAD)%00%(upstream:short)%00%(committerdate:unix)%00%(upstream:track,nobracket)%00%(worktreepath)%00%(contents:subject)%00";
        let out = self
            .git()
            .quiet(["for-each-ref", "--sort=-committerdate", &format!("--count={most}"), format, "refs/heads/"])
            .checked()?
            .stdout;
        let f: Vec<_> = out.split(|b| *b == 0).map(String::from_utf8_lossy).collect();
        Ok(f.as_chunks::<8>()
            .0
            .iter()
            .filter_map(|c| {
                let name = c[0].trim_start_matches('\n').strip_prefix("refs/heads/")?;
                let current = c[2] == "*";
                let (ahead, behind) = track(&c[5]);
                Some(Near {
                    branch: Branch {
                        name: name.to_owned(),
                        remote: None,
                        current,
                        commit: c[1].to_string(),
                        subject: c[7].to_string(),
                        when: c[4].parse().unwrap_or(0),
                        upstream: (!c[3].is_empty()).then(|| c[3].to_string()),
                        elsewhere: !current && !c[6].is_empty(),
                    },
                    ahead,
                    behind,
                })
            })
            .collect())
    }

    pub fn check_branch_name(&self, name: &str) -> Result<()> {
        let ok = !name.starts_with('-')
            && name != "HEAD"
            && self.git().quiet(["check-ref-format", &local(name)]).output()?.ok();
        if !ok {
            return Err(Error::new(Kind::Invalid, "This is not a valid branch name."));
        }
        if self.git().quiet(["show-ref", "--verify", "--quiet", &local(name)]).output()?.ok() {
            return Err(Error::new(Kind::Invalid, "A branch with this name already exists."));
        }
        Ok(())
    }

    /// Creates a branch at `from`, or at the current commit, and switches to it.
    /// Uncommitted changes come along.
    pub fn create_branch(
        &self,
        name: &str,
        from: Option<&str>,
        cache: &IdCache,
        cancel: &Cancel,
    ) -> Result<Option<Point>> {
        self.check_branch_name(name)?;
        if self.head()?.is_none() {
            // Nothing is committed yet, so only the name can change.
            self.git().user(["symbolic-ref", "HEAD", &local(name)]).checked()?;
            return Ok(None);
        }
        let point = self.recovery_if_changed(&format!("Before creating branch {name}"), cache, cancel)?;
        let mut run =
            self.git().user(["switch", "--no-overwrite-ignore", "--no-track", "--no-recurse-submodules", "-c", name]);
        if let Some(f) = from {
            run = run.arg(f);
        }
        run.cancel(cancel).checked()?;
        Ok(point)
    }

    pub(crate) fn recovery_if_changed(&self, title: &str, cache: &IdCache, cancel: &Cancel) -> Result<Option<Point>> {
        if self.status(cancel)?.files.is_empty() {
            return Ok(None);
        }
        Ok(Some(self.save_recovery(title, &[], cache, cancel)?.0))
    }

    /// Switches to a local branch, or to a server branch by making a local one.
    pub fn switch(
        &self,
        to: &Branch,
        changes: Changes,
        cache: &IdCache,
        cancel: &Cancel,
        on_line: OnLine<'_>,
    ) -> Result<Option<Point>> {
        if self.operation().is_some() {
            return Err(Error::unsupported("Finish or stop the merge before switching branches."));
        }
        if to.name.starts_with('-') {
            // Git has no way to say that this is a name and not an option.
            return Err(Error::unsupported(
                "The name of this branch starts with \u{201c}-\u{201d}, which git reads as an option. Rename the branch first.",
            ));
        }
        let point = self.recovery_if_changed(&format!("Before switching to {}", to.name), cache, cancel)?;
        let stashed =
            if changes == Changes::Stash && point.is_some() { self.stash_changes("", cache, cancel)? } else { None };
        let short = to.remote.as_ref().and_then(|r| to.name.strip_prefix(r.as_str())?.strip_prefix('/'));
        let base = ["switch", "--progress", "--no-overwrite-ignore", "--no-recurse-submodules", "--no-guess"];
        let run = self.git().user(base);
        let run = match short {
            None => run.arg(&to.name),
            Some(s) if self.git().quiet(["show-ref", "--verify", "--quiet", &local(s)]).output()?.ok() => run.arg(s),
            Some(s) => run.args(["-c", s, "--track"]).arg(format!("refs/remotes/{}", to.name)),
        };
        if let Err(mut e) = run.cancel(cancel).with_progress(on_line) {
            // Put the changes back so that nothing seems to be missing.
            if let Some(s) = stashed
                && self.pop_stash_quietly(&s).is_err()
            {
                e.message.push_str(" Your changes are safe in the stash.");
            }
            return Err(e);
        }
        Ok(point)
    }

    pub fn rename_branch(&self, old: &str, new: &str) -> Result<()> {
        self.check_branch_name(new)?;
        self.git().user(["branch", "-m", "--", old, new]).checked().map(|_| ())
    }

    /// Are all commits of this branch also somewhere else?
    pub fn is_merged(&self, name: &str) -> Result<bool> {
        let full = local(name);
        let out = self
            .git()
            .quiet(["rev-list", "--max-count=1", &full, "--not"])
            .arg(format!("--exclude={name}"))
            .args(["--branches", "--remotes", "--tags"])
            .checked()?;
        Ok(out.stdout.is_empty())
    }

    /// Deletes a local branch. Its last commit is kept so it can come back.
    pub fn delete_branch(&self, b: &Branch) -> Result<()> {
        if b.current || b.elsewhere {
            return Err(Error::new(Kind::Invalid, "This branch is in use. Switch to another branch first."));
        }
        self.keep_commit(&b.name, &b.commit)?;
        // The expected commit makes sure nobody added to it meanwhile.
        let now = self.git().quiet(["rev-parse", "--verify", &local(&b.name)]).checked()?.text();
        if now != b.commit {
            return Err(Error::new(Kind::ChangedMeanwhile, "This branch has new commits, so it was not deleted."));
        }
        self.git().user(["branch", "-D", "--", &b.name]).checked().map(|_| ())
    }

    pub(crate) fn keep_commit(&self, name: &str, commit: &str) -> Result<()> {
        let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis());
        self.git()
            .quiet(["update-ref", "--", &format!("refs/headrail-deleted/{ms}/{name}"), commit])
            .checked()
            .map(|_| ())
    }

    pub fn deleted_branches(&self) -> Result<Vec<DeletedBranch>> {
        let out = self
            .git()
            .quiet([
                "for-each-ref",
                "--format=%(refname)%00%(objectname)",
                "refs/headrail-deleted/",
                "refs/perch-deleted/",
            ])
            .checked()?;
        let mut v: Vec<DeletedBranch> = out
            .text()
            .lines()
            .filter_map(|l| {
                let (reference, commit) = l.split_once('\0')?;
                // Until 0.1.0-alpha the app was called Perch.
                let rest = reference.strip_prefix("refs/headrail-deleted/");
                let (when, name) = rest.or_else(|| reference.strip_prefix("refs/perch-deleted/"))?.split_once('/')?;
                Some(DeletedBranch {
                    reference: reference.to_owned(),
                    name: name.to_owned(),
                    commit: commit.to_owned(),
                    when: when.parse().ok()?,
                })
            })
            .collect();
        v.sort_by(|a, b| (b.when, &b.name).cmp(&(a.when, &a.name)));
        Ok(v)
    }

    /// Its message, if this is a stash and not a branch that has that name.
    fn as_stash(&self, b: &DeletedBranch) -> Result<Option<String>> {
        if b.name != "stash" {
            return Ok(None);
        }
        let of = |what: String| self.git().quiet(["show", "-s", "--format=%s", &what, "--"]).output();
        let index = of(format!("{}^2", b.commit))?;
        if index.ok() && index.text().starts_with("index on ") {
            Ok(Some(of(b.commit.clone())?.text()))
        } else {
            Ok(None)
        }
    }

    pub fn bring_back_branch(&self, b: &DeletedBranch) -> Result<()> {
        if let Some(message) = self.as_stash(b)? {
            self.git().quiet(["stash", "store", "--quiet", "--message", &message, &b.commit]).checked()?;
        } else {
            self.check_branch_name(&b.name)?;
            self.git().user(["branch", "--no-track", &b.name, &b.commit]).checked()?;
        }
        self.git().quiet(["update-ref", "-d", "--", &b.reference]).checked().map(|_| ())
    }

    /// Merges another branch into the current one.
    pub fn merge(
        &self,
        other: &Branch,
        cache: &IdCache,
        cancel: &Cancel,
        on_line: OnLine<'_>,
    ) -> Result<(Merged, Option<Point>)> {
        let full = if other.remote.is_some() { format!("refs/remotes/{}", other.name) } else { local(&other.name) };
        self.merge_ref(&full, &other.name, &[], cache, cancel, on_line)
    }

    pub(crate) fn merge_ref(
        &self,
        full: &str,
        name: &str,
        extra: &[&str],
        cache: &IdCache,
        cancel: &Cancel,
        on_line: OnLine<'_>,
    ) -> Result<(Merged, Option<Point>)> {
        if self.operation().is_some() {
            return Err(Error::unsupported("Another merge is still open. Finish or stop it first."));
        }
        let Some(head) = self.head()? else {
            return Err(Error::unsupported("Make a first commit before merging."));
        };
        if self.git().quiet(["merge-base", "--is-ancestor", full, "HEAD"]).output()?.ok() {
            return Ok((Merged::AlreadyUpToDate, None));
        }
        let point = self.recovery_if_changed(&format!("Before merging {name}"), cache, cancel)?;
        let into = self.git().quiet(["symbolic-ref", "--quiet", "--short", "HEAD"]).output()?.text();
        let message = if into.is_empty() { format!("Merge {name}") } else { format!("Merge {name} into {into}") };
        let r = self
            .git()
            .user(["merge", "--progress", "--no-edit", "--no-overwrite-ignore", "--no-autostash", "-m", &message])
            .args(extra)
            .arg(full)
            .cancel(cancel)
            .with_progress(on_line);
        match r {
            Ok(_) => Ok((Merged::Done, point)),
            Err(e) if e.kind == Kind::Cancelled => {
                // Git may have been stopped between two files.
                if self.git_dir().join("MERGE_HEAD").exists() {
                    let _ = self.git().user(["merge", "--abort"]).output();
                }
                debug_assert!(self.head().is_ok_and(|h| h.as_deref() == Some(head.as_str())));
                Err(e)
            }
            Err(_) if self.git_dir().join("MERGE_HEAD").exists() => Ok((Merged::Conflicts, point)),
            Err(e) => Err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn typed_names_become_valid() {
        let t = super::tidy_branch_name;
        assert_eq!(t("  Fix the login  bug? "), "Fix-the-login-bug");
        assert_eq!(t("feature//a..b"), "feature/a.b");
        assert_eq!(t("--force"), "force");
    }
}
