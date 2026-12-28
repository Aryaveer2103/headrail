//! Pull requests, through GitHub's own `gh` program.
//!
//! Headrail never sees or stores a login: `gh` keeps that to itself. Everything
//! else in Headrail works without `gh` and without GitHub.

use crate::branch::Branch;
use crate::error::{Error, Kind, Result, redact};
use crate::git::{Cancel, Git, OnLine, Output, Run};
use crate::path::RepoPath;
use crate::repo::Repo;
use crate::sync::web_url;
use serde::Deserialize;
use std::ffi::OsString;
use std::path::Path;

/// A repo on GitHub, or on a GitHub server of a company.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    pub host: String,
    pub owner: String,
    pub name: String,
}

impl Place {
    pub fn of(remote_url: &str) -> Option<Self> {
        let web = web_url(remote_url)?;
        let mut parts = web.strip_prefix("https://")?.split('/');
        let (host, owner, name) = (parts.next()?, parts.next()?, parts.next()?);
        let host = host.to_ascii_lowercase();
        // GitHub also takes ssh on this name, for networks that block port 22.
        let host = if host == "ssh.github.com" { "github.com".to_owned() } else { host };
        let known = host == "github.com" || host.starts_with("github.") || host.ends_with(".ghe.com");
        (known && parts.next().is_none() && !owner.is_empty() && !name.is_empty()).then(|| Self {
            host,
            owner: owner.to_owned(),
            name: name.to_owned(),
        })
    }

    fn slug(&self) -> String {
        format!("{}/{}/{}", self.host, self.owner, self.name)
    }

    fn is(&self, owner: &str, name: &str) -> bool {
        self.owner.eq_ignore_ascii_case(owner) && self.name.eq_ignore_ascii_case(name)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CheckState {
    Passed,
    Failed,
    Running,
    Skipped,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Check {
    pub name: String,
    pub state: CheckState,
    pub url: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PullRequest {
    pub number: u64,
    pub title: String,
    pub body: String,
    pub author: String,
    pub branch: String,
    pub base: String,
    /// Owner and name of the repo that the branch is in, if it still exists.
    pub from: Option<(String, String)>,
    pub draft: bool,
    /// Like `2026-12-22T20:52:46Z`.
    pub updated: String,
    pub url: String,
    pub checks: Vec<Check>,
}

impl PullRequest {
    /// The worst news first. `None` if there are no checks.
    pub fn state(&self) -> Option<CheckState> {
        use CheckState::*;
        [Failed, Running, Passed, Skipped].into_iter().find(|s| self.checks.iter().any(|c| c.state == *s))
    }
    pub fn count(&self, s: CheckState) -> usize {
        self.checks.iter().filter(|c| c.state == s).count()
    }
}

/// One file that a pull request changes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrFile {
    pub path: RepoPath,
    pub added: usize,
    pub deleted: usize,
}

#[derive(Deserialize)]
struct RawFiles {
    files: Vec<RawFile>,
}

#[derive(Deserialize)]
struct RawFile {
    path: String,
    #[serde(default)]
    additions: usize,
    #[serde(default)]
    deletions: usize,
}

#[derive(Clone, Debug, Default)]
pub struct NewPullRequest {
    pub title: String,
    pub body: String,
    /// The branch that should get the changes.
    pub base: String,
    pub draft: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawPr {
    number: u64,
    title: String,
    #[serde(default)]
    body: String,
    author: Option<RawOwner>,
    head_ref_name: String,
    base_ref_name: String,
    head_repository: Option<RawName>,
    head_repository_owner: Option<RawOwner>,
    #[serde(default)]
    is_draft: bool,
    #[serde(default)]
    updated_at: String,
    url: String,
    #[serde(default)]
    status_check_rollup: Option<Vec<RawCheck>>,
}

#[derive(Deserialize)]
struct RawOwner {
    #[serde(default)]
    login: String,
}

#[derive(Deserialize)]
struct RawName {
    #[serde(default)]
    name: String,
}

/// Two kinds of answers share this list: newer check runs, older statuses.
#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct RawCheck {
    name: String,
    context: String,
    status: String,
    conclusion: String,
    state: String,
    details_url: String,
    target_url: String,
}

impl From<RawCheck> for Check {
    fn from(r: RawCheck) -> Self {
        let word = if !r.state.is_empty() {
            r.state
        } else if r.status == "COMPLETED" {
            r.conclusion
        } else {
            r.status
        };
        let state = match word.as_str() {
            "SUCCESS" => CheckState::Passed,
            "SKIPPED" | "NEUTRAL" | "STALE" => CheckState::Skipped,
            "FAILURE" | "ERROR" | "CANCELLED" | "TIMED_OUT" | "ACTION_REQUIRED" | "STARTUP_FAILURE" => {
                CheckState::Failed
            }
            _ => CheckState::Running,
        };
        let url = if r.details_url.is_empty() { r.target_url } else { r.details_url };
        Self { name: if r.name.is_empty() { r.context } else { r.name }, state, url }
    }
}

impl From<RawPr> for PullRequest {
    fn from(r: RawPr) -> Self {
        let owner = r.head_repository_owner.map(|o| o.login).filter(|o| !o.is_empty());
        let name = r.head_repository.map(|n| n.name).filter(|n| !n.is_empty());
        Self {
            number: r.number,
            title: r.title,
            body: r.body,
            author: r.author.map_or_else(|| "ghost".into(), |a| a.login.trim_start_matches("app/").to_owned()),
            branch: r.head_ref_name,
            base: r.base_ref_name,
            from: owner.zip(name),
            draft: r.is_draft,
            updated: r.updated_at,
            url: r.url,
            checks: r.status_check_rollup.unwrap_or_default().into_iter().map(Check::from).collect(),
        }
    }
}

fn unreadable(e: serde_json::Error) -> Error {
    Error::new(Kind::Io, "GitHub's answer could not be read. A newer version of gh may help.")
        .with_details(e.to_string())
}

/// The GitHub side of one repo.
pub struct GitHub<'r> {
    repo: &'r Repo,
    /// The remote with the pull requests, and where it is.
    remote: String,
    place: Place,
    gh: Git,
}

impl<'r> GitHub<'r> {
    /// `None` if this repo is not on GitHub. Does not use the network.
    pub fn of(repo: &'r Repo) -> Result<Option<Self>> {
        let all = repo.remotes()?;
        // People who work on a fork call the original "upstream".
        let first = all.iter().find(|r| *r == "upstream").cloned();
        for remote in first.into_iter().chain(repo.default_remote()?) {
            if let Some(place) = repo.remote_url(&remote).as_deref().and_then(Place::of) {
                let gh = Git::program_at("gh", repo.root());
                return Ok(Some(Self { repo, remote, place, gh }));
            }
        }
        Ok(None)
    }

    /// Uses another program instead of `gh`. For tests.
    pub fn with_program(mut self, program: impl Into<OsString>) -> Self {
        self.gh = Git::program_at(program, self.repo.root());
        self
    }

    pub fn place(&self) -> &Place {
        &self.place
    }

    fn run(&self, args: &[&str]) -> Run<'_> {
        self.gh.plain(args).env("GH_PROMPT_DISABLED", "1").env("GH_NO_UPDATE_NOTIFIER", "1").env("NO_COLOR", "1")
    }

    pub fn pull_requests(&self, cancel: &Cancel) -> Result<Vec<PullRequest>> {
        let fields = "number,title,body,author,headRefName,baseRefName,headRepository,headRepositoryOwner,isDraft,updatedAt,url,statusCheckRollup";
        let slug = self.place.slug();
        let o = finish(self.run(&["pr", "list", "--repo", &slug, "--limit", "50", "--json", fields]).cancel(cancel))?;
        let list: Vec<RawPr> = serde_json::from_slice(&o.stdout).map_err(unreadable)?;
        Ok(list.into_iter().map(PullRequest::from).collect())
    }

    /// The files that a pull request changes.
    pub fn files(&self, number: u64, cancel: &Cancel) -> Result<Vec<PrFile>> {
        let (slug, n) = (self.place.slug(), number.to_string());
        let o = finish(self.run(&["pr", "view", "--repo", &slug, "--json", "files", "--", &n]).cancel(cancel))?;
        let raw: RawFiles = serde_json::from_slice(&o.stdout).map_err(unreadable)?;
        let file =
            |f: RawFile| PrFile { path: RepoPath::new(f.path.as_bytes()), added: f.additions, deleted: f.deletions };
        Ok(raw.files.into_iter().map(file).collect())
    }

    /// Gets the commits of a pull request, and returns the branch to switch to.
    /// Changes no files and never moves a branch that has other commits.
    pub fn get(&self, pr: &PullRequest, cancel: &Cancel, on_line: OnLine<'_>) -> Result<Branch> {
        let r = self.repo;
        let own = match &pr.from {
            Some((owner, name)) => r
                .remotes()?
                .into_iter()
                .find(|x| r.remote_url(x).as_deref().and_then(Place::of).is_some_and(|p| p.is(owner, name))),
            None => None,
        };
        let fetch = |remote: &str, what: String, on_line: OnLine<'_>| {
            r.git()
                .user(["fetch", "--progress", "--no-tags", "--no-recurse-submodules", "--", remote, &what])
                .cancel(cancel)
                .with_progress(on_line)
        };
        // git refuses these names too, but later and less clearly.
        if pr.branch.is_empty() || pr.branch.starts_with('-') || pr.branch.contains([':', '*', '+']) {
            return Err(Error::unsupported("This pull request has a branch name that Headrail cannot use."));
        }
        let find = |name: &str, remote: Option<&str>| -> Result<Option<Branch>> {
            Ok(r.branches()?.into_iter().find(|b| b.name == name && b.remote.as_deref() == remote))
        };
        let found = if let Some(remote) = own {
            let b = &pr.branch;
            fetch(&remote, format!("+refs/heads/{b}:refs/remotes/{remote}/{b}"), on_line)?;
            match find(b, None)? {
                Some(b) => Some(b),
                None => find(&format!("{remote}/{b}"), Some(&remote))?,
            }
        } else {
            // From someone's fork. GitHub keeps a copy under this name.
            let name = format!("pr-{}", pr.number);
            let there = format!("refs/pull/{}/head", pr.number);
            if find(&name, None)?.is_some_and(|b| b.current || b.elsewhere) {
                return Err(Error::new(
                    Kind::Invalid,
                    format!(
                        "You already have this pull request open as \u{201c}{name}\u{201d}. To get its newest commits, switch to another branch first."
                    ),
                ));
            }
            // Without a plus sign git only moves the branch forwards.
            if let Err(e) = fetch(&self.remote, format!("{there}:refs/heads/{name}"), on_line) {
                return Err(if e.kind == Kind::Diverged {
                    Error::new(Kind::Diverged, format!("Your branch \u{201c}{name}\u{201d} has commits that are not in the pull request any more. Rename or delete it, then try again.")).with_details(e.details)
                } else {
                    e
                });
            }
            find(&name, None)?
        };
        found.ok_or_else(|| Error::new(Kind::ChangedMeanwhile, "The branch of this pull request is gone."))
    }

    /// Branches on GitHub that a pull request could go into, the usual one first.
    pub fn bases(&self) -> Result<Vec<String>> {
        let start = format!("{}/", self.remote);
        let mut v: Vec<String> = self
            .repo
            .branches()?
            .into_iter()
            .filter(|b| b.remote.as_deref() == Some(&self.remote))
            .filter_map(|b| b.name.strip_prefix(&start).map(str::to_owned))
            .filter(|b| b != "HEAD")
            .collect();
        let head = self
            .repo
            .git()
            .quiet(["symbolic-ref", "--quiet", "--short", &format!("refs/remotes/{}/HEAD", self.remote)])
            .output()?;
        let main = head.text().strip_prefix(&start).map(str::to_owned);
        let rank = |b: &String| (Some(b) != main.as_ref(), !matches!(b.as_str(), "main" | "master" | "trunk"));
        v.sort_by_key(rank);
        Ok(v)
    }

    /// Sends the current branch, then opens a pull request. Returns its address.
    pub fn create(&self, new: &NewPullRequest, cancel: &Cancel, on_line: OnLine<'_>) -> Result<String> {
        let r = self.repo;
        if new.title.trim().is_empty() {
            return Err(Error::new(Kind::Invalid, "A pull request needs a title."));
        }
        let status = r.status(cancel)?;
        let Some(branch) = status.branch() else {
            return Err(Error::new(Kind::Invalid, "You are not on a branch. Make one first."));
        };
        let there = |b: &str| -> Result<(Option<Place>, String)> {
            let (remote, name) = match r.tracking(b)? {
                Some(t) => (t.remote, t.remote_branch.trim_start_matches("refs/heads/").to_owned()),
                None => (r.default_remote()?.unwrap_or_default(), b.to_owned()),
            };
            Ok((r.remote_url(&remote).as_deref().and_then(Place::of), name))
        };
        let (from, name) = there(branch)?;
        let same = from.as_ref() == Some(&self.place);
        if same && name == new.base {
            return Err(Error::new(
                Kind::Invalid,
                format!("You are on \u{201c}{name}\u{201d} itself. Make a new branch with your commits first."),
            ));
        }
        if status.upstream.as_ref().is_none_or(|u| u.gone || u.ahead > 0) {
            r.push(cancel, on_line)?;
        }
        let head = match from {
            Some(p) if !same => format!("{}:{name}", p.owner),
            _ => name,
        };
        let (slug, title) = (self.place.slug(), format!("--title={}", new.title.trim()));
        let (base, head) = (format!("--base={}", new.base), format!("--head={head}"));
        let mut args = vec!["pr", "create", "--repo", &slug, &title, &base, &head, "--body-file", "-"];
        if new.draft {
            args.push("--draft");
        }
        // An empty body still needs something to read.
        let body = if new.body.trim().is_empty() { "\n" } else { new.body.as_str() };
        let o = finish(self.run(&args).stdin(body).cancel(cancel))?;
        let text = o.text();
        let url = text.lines().rev().map(str::trim).find(|l| l.starts_with("https://"));
        url.map(str::to_owned).ok_or_else(|| {
            Error::new(Kind::Io, "gh said nothing about the new pull request. Look on GitHub whether it is there.")
                .with_details(text.clone())
        })
    }
}

/// A name that GitHub accepts, as close as possible to `typed`.
pub fn tidy_repo_name(typed: &str) -> String {
    let mut s = String::new();
    for c in typed.trim().chars() {
        let c = if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') { c } else { '-' };
        if !(c == '-' && s.ends_with('-')) {
            s.push(c);
        }
    }
    s.trim_matches('-').chars().take(100).collect()
}

pub struct NewRepo {
    pub name: String,
    pub about: String,
    pub private: bool,
}

/// Creates an empty repo on GitHub for a repo that is on no server yet, and
/// connects the two. Sends nothing. Returns its page.
pub fn create_repo(repo: &Repo, new: &NewRepo, program: Option<&Path>, cancel: &Cancel) -> Result<String> {
    if !repo.remotes()?.is_empty() {
        return Err(Error::new(Kind::Invalid, "This repo is connected to a server already."));
    }
    let name = tidy_repo_name(&new.name);
    if name.is_empty() || name == "." || name == ".." {
        return Err(Error::new(Kind::Invalid, "The repo needs a name of letters and numbers."));
    }
    let gh = Git::program_at(program.map_or_else(|| "gh".into(), OsString::from), repo.root());
    let run = |args: &[&str]| {
        gh.plain(args).env("GH_PROMPT_DISABLED", "1").env("GH_NO_UPDATE_NOTIFIER", "1").env("NO_COLOR", "1")
    };
    let about = format!("--description={}", new.about.trim());
    let who = if new.private { "--private" } else { "--public" };
    // Not cancelled halfway: then nobody would know whether the repo exists.
    cancel.check()?;
    let o = finish(run(&["repo", "create", who, &about, "--", &name])).map_err(|e| {
        if e.details.contains("already exists") {
            Error::new(Kind::Invalid, format!("You already have a repo called \u{201c}{name}\u{201d} on GitHub."))
                .with_details(e.details)
        } else {
            e
        }
    })?;
    let text = o.text();
    let page = text.lines().map(str::trim).rev().find(|l| l.starts_with("https://")).ok_or_else(|| {
        Error::new(Kind::Io, "gh said nothing about the new repo. Look on GitHub whether it is there.")
            .with_details(text.clone())
    })?;
    // Each server has its own setting, and the general one can differ.
    let ssh = |host: &str| {
        run(&["config", "get", "git_protocol", "--host", host]).output().is_ok_and(|o| o.text().trim() == "ssh")
    };
    let address = match Place::of(page) {
        Some(p) if ssh(&p.host) => format!("git@{}:{}/{}.git", p.host, p.owner, p.name),
        _ => format!("{page}.git"),
    };
    repo.add_remote("origin", &address)?;
    Ok(page.to_owned())
}

/// Runs `gh`, and says in plain words what went wrong.
fn finish(run: Run<'_>) -> Result<Output> {
    let o = run.output().map_err(|e| match e.kind {
        Kind::GitMissing => Error::unsupported(
            "This needs GitHub's own command line tool. Install the package \u{201c}github-cli\u{201d} (on some systems \u{201c}gh\u{201d}), then run \u{201c}gh auth login\u{201d} once in a terminal.",
        ),
        _ => e,
    })?;
    if o.ok() {
        return Ok(o);
    }
    let raw = redact(o.stderr.trim());
    let has = |l: &[&str]| l.iter().any(|x| raw.contains(x));
    let (kind, text) = if o.code == 4 || has(&["gh auth login", "HTTP 401", "Bad credentials"]) {
        (
            Kind::Auth,
            "GitHub does not know you yet. Run \u{201c}gh auth login\u{201d} once in a terminal, then try again.",
        )
    } else if has(&["Could not resolve to a Repository", "HTTP 404"]) {
        (Kind::RemoteNotFound, "GitHub has no such repo, or your login may not see it.")
    } else if has(&["already exists"]) {
        (Kind::Invalid, "There is already a pull request for this branch.")
    } else if has(&["No commits between"]) {
        (Kind::Invalid, "This branch has no commits that the other branch does not have.")
    } else if has(&["rate limit"]) {
        (Kind::Network, "GitHub wants a pause: too many questions in a short time. Try again in a while.")
    } else if has(&["dial tcp", "error connecting", "no such host", "timeout", "connection refused"]) {
        (Kind::Network, "GitHub could not be reached. Check your internet connection.")
    } else {
        (Kind::Git, "GitHub did not do this.")
    };
    Err(Error::new(kind, text).with_details(raw))
}

/// Only web addresses are safe to hand to the desktop. A check can name any.
pub fn is_web(url: &str) -> bool {
    (url.starts_with("https://") || url.starts_with("http://")) && !url.contains(char::is_control)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn github_addresses() {
        let p = |u| Place::of(u).map(|p| p.slug());
        assert_eq!(p("git@github.com:a/b.git").as_deref(), Some("github.com/a/b"));
        assert_eq!(p("https://x:tok@GitHub.com/a/b").as_deref(), Some("github.com/a/b"));
        assert_eq!(p("ssh://git@ssh.github.com:443/a/b.git").as_deref(), Some("github.com/a/b"));
        assert_eq!(p("https://github.example.org/a/b").as_deref(), Some("github.example.org/a/b"));
        for u in [
            "https://gitlab.com/a/b",
            "https://notgithub.com/a/b",
            "/srv/a/b",
            "https://github.com/a",
            "https://github.com/a/b/c",
        ] {
            assert_eq!(p(u), None, "{u}");
        }
    }

    #[test]
    fn repo_names_are_tidied() {
        assert_eq!(tidy_repo_name(" My cool  app! "), "My-cool-app");
        assert_eq!(tidy_repo_name("--private"), "private");
        assert_eq!(tidy_repo_name("caf\u{e9}/../x"), "caf-..-x");
    }

    #[test]
    fn only_web_addresses_are_opened() {
        assert!(is_web("https://github.com/a/b/pull/1"));
        for u in ["file:///etc/passwd", "javascript:x", "ssh://x", "", "https://a\nb"] {
            assert!(!is_web(u), "{u}");
        }
    }
}
