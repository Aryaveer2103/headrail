//! Fetch, pull, push and publish.

use crate::branch::Merged;
use crate::error::{Error, Kind, Result};
use crate::git::{Cancel, OnLine};
use crate::repo::Repo;
use crate::snapshot::{IdCache, Point};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tracking {
    pub remote: String,
    /// The full branch name on the server, such as `refs/heads/main`.
    pub remote_branch: String,
    /// Our copy of it, such as `refs/remotes/origin/main`.
    pub local_copy: String,
}

/// Reads a git progress line such as `Receiving objects:  45% (9/20)`.
/// Returns a plain label and how much is done.
pub fn progress(line: &str) -> Option<(&'static str, f64)> {
    let line = line.strip_prefix("remote: ").unwrap_or(line);
    let (what, rest) = line.split_once(':')?;
    let percent: f64 = rest.trim_start().split_once('%')?.0.parse().ok()?;
    let label = match what {
        "Receiving objects" => "Downloading",
        "Resolving deltas" => "Unpacking",
        "Writing objects" => "Uploading",
        "Counting objects" | "Compressing objects" | "Enumerating objects" => "Preparing",
        "Updating files" | "Checking out files" => "Updating files",
        "Filtering content" => "Downloading large files",
        _ => return None,
    };
    Some((label, (percent / 100.0).clamp(0.0, 1.0)))
}

impl Repo {
    pub fn remotes(&self) -> Result<Vec<String>> {
        Ok(self
            .git()
            .quiet(["remote"])
            .checked()?
            .text()
            .lines()
            .map(str::to_owned)
            .collect())
    }

    /// The server to use when a branch has none of its own yet.
    pub fn default_remote(&self) -> Result<Option<String>> {
        let all = self.remotes()?;
        Ok(all.iter().find(|r| *r == "origin").or(all.first()).cloned())
    }

    pub fn remote_url(&self, remote: &str) -> Option<String> {
        let o = self
            .git()
            .quiet(["remote", "get-url", "--", remote])
            .output()
            .ok()?;
        o.ok().then(|| o.text())
    }

    pub fn add_remote(&self, name: &str, url: &str) -> Result<()> {
        crate::clone::check_url(url)?;
        self.git()
            .user(["remote", "add", "--", name, url])
            .checked()
            .map(|_| ())
    }

    pub fn tracking(&self, branch: &str) -> Result<Option<Tracking>> {
        let out = self
            .git()
            .quiet([
                "for-each-ref",
                "--format=%(upstream:remotename)%00%(upstream:remoteref)%00%(upstream)",
                &format!("refs/heads/{branch}"),
            ])
            .checked()?
            .text();
        // The pattern also matches branches in a folder of this name.
        let mut p = out.lines().next().unwrap_or("").split('\0');
        let (Some(a), Some(b), Some(c)) = (p.next(), p.next(), p.next()) else {
            return Ok(None);
        };
        if a.is_empty() || b.is_empty() || c.is_empty() || a == "." {
            return Ok(None);
        }
        Ok(Some(Tracking {
            remote: a.to_owned(),
            remote_branch: b.to_owned(),
            local_copy: c.to_owned(),
        }))
    }

    fn branch_or_error(&self) -> Result<String> {
        let o = self
            .git()
            .quiet(["symbolic-ref", "--quiet", "--short", "HEAD"])
            .output()?;
        if o.ok() {
            Ok(o.text())
        } else {
            Err(Error::unsupported(
                "You are looking at a single commit and not at a branch. Create or switch to a branch first.",
            ))
        }
    }

    pub fn fetch(&self, cancel: &Cancel, on_line: OnLine<'_>) -> Result<()> {
        let own = self
            .branch_or_error()
            .ok()
            .and_then(|b| self.tracking(&b).ok()?)
            .map(|t| t.remote);
        let Some(remote) = own.map_or_else(|| self.default_remote(), |r| Ok(Some(r)))? else {
            return Err(Error::new(
                Kind::RemoteNotFound,
                "This repo is not connected to a server yet.",
            ));
        };
        self.git()
            .user([
                "fetch",
                "--progress",
                "--prune",
                "--no-recurse-submodules",
                "--",
                &remote,
            ])
            .cancel(cancel)
            .with_progress(on_line)
            .map(|_| ())
    }

    /// Fetches, then brings the server's commits into the current branch.
    /// Follows the `pull.rebase` setting and otherwise merges.
    pub fn pull(
        &self,
        cache: &IdCache,
        cancel: &Cancel,
        on_line: OnLine<'_>,
    ) -> Result<(Merged, Option<Point>)> {
        if self.operation().is_some() {
            return Err(Error::unsupported(
                "Finish or stop the merge before pulling.",
            ));
        }
        let branch = self.branch_or_error()?;
        let t = self.tracking(&branch)?.ok_or_else(|| {
            Error::new(
                Kind::RemoteNotFound,
                "This branch is not on the server yet. Publish it first.",
            )
        })?;
        self.fetch(cancel, on_line)?;
        if !self
            .git()
            .quiet(["rev-parse", "--verify", "--quiet", &t.local_copy])
            .output()?
            .ok()
        {
            return Err(Error::new(
                Kind::RemoteNotFound,
                "This branch was deleted on the server. Your copy is still here.",
            ));
        }
        let short = t
            .local_copy
            .strip_prefix("refs/remotes/")
            .unwrap_or(&t.local_copy)
            .to_owned();
        let count = self
            .git()
            .quiet([
                "rev-list",
                "--count",
                "--left-right",
                &format!("HEAD...{}", t.local_copy),
            ])
            .checked()?
            .text();
        let (ahead, behind) = count.split_once('\t').unwrap_or(("0", "0"));
        if behind == "0" {
            return Ok((Merged::AlreadyUpToDate, None));
        }
        if ahead == "0" {
            return self.merge_ref(
                &t.local_copy,
                &short,
                &["--ff-only"],
                cache,
                cancel,
                on_line,
            );
        }
        let get = |k: &str| {
            self.git()
                .quiet(["config", "--get", k])
                .output()
                .ok()
                .filter(|o| o.ok())
                .map(|o| o.text())
        };
        let rebase = get(&format!("branch.{branch}.rebase")).or_else(|| get("pull.rebase"));
        if !matches!(rebase.as_deref(), None | Some("false" | "no" | "off" | "0")) {
            return self.rebase_onto(&t.local_copy, cache, cancel, on_line);
        }
        self.merge_ref(&t.local_copy, &short, &[], cache, cancel, on_line)
    }

    fn rebase_onto(
        &self,
        onto: &str,
        cache: &IdCache,
        cancel: &Cancel,
        on_line: OnLine<'_>,
    ) -> Result<(Merged, Option<Point>)> {
        if self.status(cancel)?.files.iter().any(|f| !f.untracked) {
            return Err(Error::new(
                Kind::WouldOverwrite,
                "This repo is set to rebase when pulling, and that needs all changes to be committed or stashed first.",
            ));
        }
        let (point, _) = self.save_recovery("Before pulling with rebase", &[], cache, cancel)?;
        let r = self
            .git()
            .user(["rebase", "--no-autostash", onto])
            .cancel(cancel)
            .with_progress(on_line);
        match r {
            Ok(_) => Ok((Merged::Done, Some(point))),
            Err(e) if e.kind == Kind::Cancelled => {
                if self.operation().is_some() {
                    let _ = self.git().user(["rebase", "--abort"]).output();
                }
                Err(e)
            }
            Err(_) if self.operation().is_some() => Ok((Merged::Conflicts, Some(point))),
            Err(e) => Err(e),
        }
    }

    /// Sends the current branch. A new branch is published to `origin`.
    pub fn push(&self, cancel: &Cancel, on_line: OnLine<'_>) -> Result<()> {
        self.push_with(None, cancel, on_line)
    }

    /// Replaces the branch on the server, but only if it is still at the commit
    /// that the user saw. Ask the user first.
    pub fn force_push(&self, seen: &str, cancel: &Cancel, on_line: OnLine<'_>) -> Result<()> {
        if seen.is_empty() {
            return Err(Error::new(
                Kind::Invalid,
                "Fetch first, so that Perch knows what would be replaced.",
            ));
        }
        self.push_with(Some(seen), cancel, on_line)
    }

    fn push_with(&self, lease: Option<&str>, cancel: &Cancel, on_line: OnLine<'_>) -> Result<()> {
        let branch = self.branch_or_error()?;
        if self.head()?.is_none() {
            return Err(Error::new(
                Kind::Invalid,
                "There is nothing to send yet. Make a first commit.",
            ));
        }
        let (remote, target, new) = match self.tracking(&branch)? {
            Some(t) => (t.remote, t.remote_branch, false),
            None => {
                let r = self.default_remote()?.ok_or_else(|| {
                    Error::new(
                        Kind::RemoteNotFound,
                        "This repo is not connected to a server yet.",
                    )
                })?;
                (r, format!("refs/heads/{branch}"), true)
            }
        };
        let mut run = self
            .git()
            .user(["push", "--progress", "--recurse-submodules=check"]);
        if new {
            run = run.arg("--set-upstream");
        }
        if let Some(seen) = lease {
            run = run.arg(format!("--force-with-lease={target}:{seen}"));
        }
        run.args(["--", &remote])
            .arg(format!("refs/heads/{branch}:{target}"))
            .cancel(cancel)
            .with_progress(on_line)
            .map(|_| ())
    }

    /// The commit the server had when we last looked.
    pub fn server_commit(&self, branch: &str) -> Result<Option<String>> {
        let Some(t) = self.tracking(branch)? else {
            return Ok(None);
        };
        let o = self
            .git()
            .quiet(["rev-parse", "--verify", "--quiet", &t.local_copy])
            .output()?;
        Ok(o.ok().then(|| o.text()))
    }

    /// When the last fetch happened.
    pub fn last_fetch(&self) -> Option<std::time::SystemTime> {
        std::fs::metadata(self.git_dir().join("FETCH_HEAD"))
            .ok()?
            .modified()
            .ok()
    }
}

/// The web address of a repo on a server, from the address git uses.
pub fn web_url(remote: &str) -> Option<String> {
    let r = remote.trim().trim_end_matches('/');
    let r = r.strip_suffix(".git").unwrap_or(r);
    let rest = if let Some((scheme, rest)) = r.split_once("://") {
        if !matches!(scheme, "https" | "http" | "ssh" | "git") {
            return None;
        }
        let (host, path) = rest.split_once('/')?;
        let host = host.rsplit('@').next()?;
        let host = if matches!(scheme, "ssh" | "git") {
            host.split(':').next()?
        } else {
            host
        };
        format!("{host}/{path}")
    } else {
        let (host, path) = r.split_once(':')?;
        if host.contains('/') {
            return None;
        }
        format!("{}/{path}", host.rsplit('@').next()?)
    };
    let fine = |c: char| c.is_ascii_alphanumeric() || "-._~/:%+".contains(c);
    (rest.contains('.') && rest.chars().all(fine)).then(|| format!("https://{rest}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn web_addresses_never_carry_a_login() {
        let want = Some("https://github.com/a/b".to_owned());
        for u in [
            "https://github.com/a/b.git",
            "https://me:tok@github.com/a/b",
            "git@github.com:a/b.git",
            "ssh://git@github.com:22/a/b.git/",
        ] {
            assert_eq!(web_url(u), want, "{u}");
        }
        for u in [
            "/home/me/x.git",
            "file:///x/y",
            "../x",
            "C:\\x",
            "https://a.b/$(x)",
        ] {
            assert_eq!(web_url(u), None, "{u}");
        }
    }

    #[test]
    fn progress_is_read() {
        assert_eq!(
            progress("Receiving objects:  45% (9/20), 1 MiB"),
            Some(("Downloading", 0.45))
        );
        assert_eq!(
            progress("remote: Counting objects: 100% (3/3), done."),
            Some(("Preparing", 1.0))
        );
        assert_eq!(progress("fatal: no"), None);
    }
}
