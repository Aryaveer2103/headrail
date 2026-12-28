//! Recover: looks at the repo and tells which common mishaps fit.
//!
//! Nothing in this file changes anything. The fixes are in `fix.rs`.

use crate::branch::DeletedBranch;
use crate::error::{Error, Kind, Result};
use crate::git::Cancel;
use crate::graph::Name;
use crate::history::Commit;
use crate::path::RepoPath;
use crate::repo::{Operation, Repo};
use crate::snapshot::{Entries, IdCache, Point, PointKind};
use crate::status::{Change, FileChange, Head, Status};
use crate::warnings::{is_secret_file, secret_kind};
use std::collections::{BTreeMap, BTreeSet, HashMap};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Trouble {
    Stuck,
    Detached,
    PushRejected,
    NotForGit,
    SentSecret,
    WrongBranch,
    ForgotFile,
    WrongMessage,
    BackToChanges,
    LostWork,
    DeletedBranch,
    SentMistake,
    EarlierState,
}

impl Trouble {
    /// The most urgent first.
    pub const ALL: [Self; 13] = [
        Self::Stuck,
        Self::Detached,
        Self::PushRejected,
        Self::NotForGit,
        Self::SentSecret,
        Self::WrongBranch,
        Self::ForgotFile,
        Self::LostWork,
        Self::DeletedBranch,
        Self::WrongMessage,
        Self::BackToChanges,
        Self::SentMistake,
        Self::EarlierState,
    ];

    /// The order for looking something up: the most common first.
    const USUAL: [Self; 13] = [
        Self::WrongBranch,
        Self::ForgotFile,
        Self::WrongMessage,
        Self::BackToChanges,
        Self::LostWork,
        Self::DeletedBranch,
        Self::PushRejected,
        Self::Stuck,
        Self::Detached,
        Self::SentMistake,
        Self::NotForGit,
        Self::SentSecret,
        Self::EarlierState,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Self::Stuck => "Stuck in a merge or rebase",
            Self::Detached => "Not on any branch",
            Self::PushRejected => "Push was rejected",
            Self::NotForGit => "Password or big file in a commit",
            Self::SentSecret => "Pushed a password or key",
            Self::WrongBranch => "Committed to the wrong branch",
            Self::ForgotFile => "Forgot a file in the last commit",
            Self::WrongMessage => "Wrong message in the last commit",
            Self::BackToChanges => "Committed too early",
            Self::LostWork => "Lost changes",
            Self::DeletedBranch => "Deleted a branch",
            Self::SentMistake => "Pushed something by mistake",
            Self::EarlierState => "Go back to an earlier state",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Fit {
    /// The repo looks just like that.
    Likely,
    /// Headrail could do it, but sees no sign that it is needed.
    Possible,
    /// It does not apply, or Headrail is not sure.
    No,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Finding {
    pub trouble: Trouble,
    pub fit: Fit,
    /// The same as `what` in a few words. Empty if it does not fit well.
    pub short: String,
    /// What Headrail sees, or why it will do nothing.
    pub what: String,
}

/// A file in commits that should not be there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unwanted {
    pub path: RepoPath,
    /// In words. Never holds the secret itself.
    pub why: String,
    pub secret: bool,
    /// The whole file is the problem, not a line in it.
    pub whole: bool,
    /// The newest commit still has it.
    pub still_there: bool,
}

/// A branch that is gone, and where it was.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Gone {
    pub name: String,
    pub commit: String,
    pub subject: String,
    /// Seconds since 1970.
    pub when: i64,
    /// Kept by Headrail. The others were deleted by something else, and this is
    /// where they were when they were last left.
    pub kept: Option<DeletedBranch>,
    /// Deleted lately, and no other branch or tag has its newest commit.
    pub alone: bool,
}

/// Everything that the screen needs, read at one moment.
#[derive(Debug)]
pub struct Look {
    pub status: Status,
    /// Commits that may still change, newest first. All but the very first
    /// commit of the repo.
    pub own: Vec<Commit>,
    /// The newest commit may be changed.
    pub can_amend: bool,
    pub last: Option<Commit>,
    /// Newest commits that are on a server.
    pub sent: Vec<Commit>,
    /// The newest commits of all, and what is called by which name.
    pub recent: Vec<Commit>,
    pub names: HashMap<String, Vec<Name>>,
    /// Commits of the server that this branch does not have, as of the last
    /// look there.
    pub theirs: Vec<Commit>,
    /// Pull puts our commits on top of those of the server.
    pub pull_rebases: bool,
    /// Files that are missing in the folder but are in the last commit.
    pub deleted: Vec<FileChange>,
    /// States saved by Headrail before something risky.
    pub points: Vec<Point>,
    /// Commits that no branch has any more.
    pub lost: Vec<Commit>,
    pub gone: Vec<Gone>,
    pub unsent_unwanted: Vec<Unwanted>,
    pub sent_unwanted: Vec<Unwanted>,
    /// Stopping the open merge or rebase could be undone.
    pub stop_can_be_undone: bool,
    /// Commits on no branch at all, made while on none.
    pub loose: usize,
    /// The branch the user came from, when on none now.
    pub came_from: Option<String>,
    pub findings: Vec<Finding>,
}

/// GitHub warns from here on and refuses files twice as big.
pub const BIG: u64 = 50_000_000;
/// No secret is hidden in the middle of files bigger than this.
const READ_AT_MOST: u64 = 1_000_000;
/// All files together that one look may read.
const READ_IN_ALL: u64 = 48_000_000;
const COMMITS: usize = 200;
const DAY: i64 = 24 * 3600;

struct Step {
    commit: String,
    path: RepoPath,
    old: String,
    new: String,
}

impl Look {
    /// The changed files that can go into the last commit as they are.
    pub fn can_add(&self) -> impl Iterator<Item = &FileChange> {
        let fits =
            |f: &&FileChange| f.unsupported.is_none() && !matches!(f.change, Change::Conflicted(_) | Change::Submodule);
        self.status.files.iter().filter(fits)
    }

    /// One line below the title, for what fits.
    fn in_short(&self, t: Trouble) -> String {
        let n = |n: usize, one: &str, many: &str| if n == 1 { format!("1 {one}") } else { format!("{n} {many}") };
        let first = |list: &[Unwanted]| match list {
            [] => String::new(),
            [one] => one.path.to_string(),
            [one, rest @ ..] => format!("{} and {} more", one.path, rest.len()),
        };
        match t {
            Trouble::Stuck => {
                let name = self.status.operation.map_or("merge", name_of);
                match self.status.conflicts() {
                    0 => format!("The {name} is not finished"),
                    c => format!("The {name} has {}", n(c, "file with conflicts", "files with conflicts")),
                }
            }
            Trouble::Detached if self.loose > 0 => {
                format!("{} on no branch", n(self.loose, "commit is", "commits are"))
            }
            Trouble::Detached => "HEAD is at a commit and not at a branch".into(),
            Trouble::PushRejected => match self.status.upstream.as_ref().map_or(0, |u| u.behind as usize) {
                0 => "The server refused the last push".into(),
                b => format!("The server has {} that you don\u{2019}t have", n(b, "commit", "commits")),
            },
            Trouble::NotForGit => format!("{}, not pushed yet", first(&self.unsent_unwanted)),
            Trouble::SentSecret => format!("{} is on the server", first(&self.sent_unwanted)),
            Trouble::WrongBranch => {
                let c = self.own.len();
                let are = if c == 1 { "isn\u{2019}t" } else { "aren\u{2019}t" };
                format!("{} has {} that {are} pushed", self.status.branch().unwrap_or(""), n(c, "commit", "commits"))
            }
            Trouble::ForgotFile => format!("{} changed and not committed", n(self.can_add().count(), "file", "files")),
            Trouble::LostWork if !self.deleted.is_empty() => {
                format!("{} missing in the folder", n(self.deleted.len(), "file is", "files are"))
            }
            Trouble::LostWork => match (self.points.first(), self.lost.first()) {
                (Some(p), l) if l.is_none_or(|c| c.when <= (p.meta.created / 1000) as i64) => {
                    "Headrail saved what you discarded".into()
                }
                _ => "Commits were dropped (git reset)".into(),
            },
            Trouble::DeletedBranch => self.gone.first().map_or_else(String::new, |g| format!("{} was deleted", g.name)),
            _ => String::new(),
        }
    }
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

impl Repo {
    /// `rejected` says that the server just refused a push.
    pub fn look_for_trouble(&self, rejected: bool, cancel: &Cancel) -> Result<Look> {
        let status = self.status(cancel)?;
        let all_own = if status.operation.is_none() { self.own_commits(cancel)? } else { Vec::new() };
        let on_branch = status.branch().is_some() && status.commit.is_some();
        let can_amend = on_branch && !all_own.is_empty();
        let own: Vec<Commit> =
            if on_branch { all_own.into_iter().filter(|c| !c.parents.is_empty()).collect() } else { Vec::new() };
        let recent = if status.commit.is_some() { self.log("HEAD", 0, COMMITS, cancel)? } else { Vec::new() };
        let unsent = match &status.commit {
            Some(c) => self.unpushed(c, 100_000, cancel)?,
            None => Default::default(),
        };
        let sent: Vec<Commit> = recent.iter().filter(|c| !unsent.contains(&c.id)).cloned().collect();
        let (unsent_unwanted, sent_unwanted) = if status.operation.is_none() && status.commit.is_some() {
            self.unwanted(&unsent, cancel)?
        } else {
            Default::default()
        };
        let detached = matches!(status.head, Head::Detached);
        let theirs = match (&status.upstream, &status.commit) {
            (Some(u), Some(_)) if !u.gone && u.behind > 0 => {
                self.log(&format!("HEAD..refs/remotes/{}", u.name), 0, 4, cancel)?
            }
            _ => Vec::new(),
        };
        let mut look = Look {
            theirs,
            pull_rebases: status.branch().is_some_and(|b| self.pull_rebases(b)),
            names: self.tips()?.names,
            recent: recent.iter().take(20).cloned().collect(),
            can_amend,
            last: recent.first().cloned(),
            sent,
            deleted: status
                .files
                .iter()
                .filter(|f| f.change == Change::Deleted && f.unsupported.is_none())
                .cloned()
                .collect(),
            points: self.points()?.into_iter().filter(|p| p.meta.kind == PointKind::Recovery).take(30).collect(),
            lost: self.lost_commits(cancel).unwrap_or_default(),
            gone: self.gone_branches(cancel)?,
            unsent_unwanted,
            sent_unwanted,
            loose: if detached && status.commit.is_some() { self.loose_commits()? } else { 0 },
            stop_can_be_undone: match status.operation {
                Some(op) if status.commit.is_some() => self.can_start_again(op)?.is_some(),
                _ => false,
            },
            came_from: if detached { self.came_from()? } else { None },
            findings: Vec::new(),
            own,
            status,
        };
        let mut list = Vec::new();
        for t in Trouble::ALL {
            let (fit, what) = self.judge(t, &look, rejected, cancel)?;
            let short = if fit == Fit::Likely { look.in_short(t) } else { String::new() };
            list.push(Finding { trouble: t, fit, short, what });
        }
        // What fits keeps the order of `ALL`.
        list.sort_by_key(|f| match f.fit {
            Fit::Likely => 0,
            _ => 1 + Trouble::USUAL.iter().position(|t| *t == f.trouble).unwrap_or(0),
        });
        look.findings = list;
        Ok(look)
    }

    fn judge(&self, t: Trouble, l: &Look, rejected: bool, cancel: &Cancel) -> Result<(Fit, String)> {
        use Fit::{Likely, No, Possible};
        let now = now();
        let s = &l.status;
        let commits = |n: usize| if n == 1 { "1 commit".to_owned() } else { format!("{n} commits") };
        if let (Some(op), true) = (s.operation, t != Trouble::Stuck) {
            return Ok((No, format!("You are in the middle of a {}. Finish or stop that first.", name_of(op))));
        }
        let branch = s.branch().unwrap_or("");
        Ok(match t {
            Trouble::Stuck => match s.operation {
                None => (No, "No merge or rebase is open here.".into()),
                Some(Operation::Bisect) => (
                    No,
                    "You are in the middle of a search with \u{201c}git bisect\u{201d}. Headrail cannot tell whether you still need it. Run \u{201c}git bisect reset\u{201d} in a terminal to end it.".into(),
                ),
                Some(op) => {
                    let n = s.conflicts();
                    let left = match n {
                        0 => "No file has open conflicts any more, so you could also just finish it.".to_owned(),
                        1 => "1 file still has conflicts.".to_owned(),
                        n => format!("{n} files still have conflicts."),
                    };
                    (Likely, format!("A {} started and is not finished. {left}", name_of(op)))
                }
            },
            Trouble::Detached => match s.head {
                Head::Detached if l.loose > 0 => (
                    Likely,
                    format!(
                        "You are looking at a single commit and not at a branch (detached HEAD). You made {} here that no branch has. Without a branch they will get lost.",
                        commits(l.loose)
                    ),
                ),
                Head::Detached => (
                    Likely,
                    "You are looking at a single commit and not at a branch (detached HEAD). New commits here would belong to no branch.".into(),
                ),
                _ => (No, format!("You are on the branch \u{201c}{branch}\u{201d}.")),
            },
            Trouble::PushRejected => {
                let Some(up) = s.upstream.as_ref().filter(|u| !u.gone) else {
                    return Ok((No, "This branch is not connected to a branch on a server.".into()));
                };
                if up.behind > 0 && (up.ahead > 0 || rejected) {
                    match self.server_has_our_old_work(&up.name, cancel)? {
                        Some(why) => (No, why),
                        None => (
                            Likely,
                            format!(
                                "The server has {} that you do not have, so it does not take yours yet. Somebody else pushed first, or you did from another computer.",
                                commits(up.behind as usize)
                            ),
                        ),
                    }
                } else if rejected {
                    (Likely, "The server refused your last push. Headrail first has to ask it what is new there.".into())
                } else if up.ahead > 0 {
                    (Possible, "Headrail knows of nothing new on the server, but it can ask again.".into())
                } else {
                    (No, "There is nothing to push.".into())
                }
            }
            Trouble::NotForGit => match &l.unsent_unwanted[..] {
                [] if l.own.is_empty() => (No, "All your commits are on the server already.".into()),
                [] => (
                    No,
                    "Headrail found no password and no file over 50 MB in the commits that are not pushed yet. It knows only common kinds of passwords, so it can miss one. If you know better, take the commits back as changes.".into(),
                ),
                list => (Likely, format!("Not pushed yet, so nobody else has it: {}.", names(list))),
            },
            Trouble::SentSecret => match &l.sent_unwanted[..] {
                [] => (
                    No,
                    "Headrail found none in the newest commits on the server, but it knows only common kinds. If you did push one: change it at the service now. Everything else can wait.".into(),
                ),
                list => (
                    if list.iter().any(|u| u.still_there) { Likely } else { Possible },
                    format!("This looks like a password or key, and it is on the server: {}.", names(list)),
                ),
            },
            Trouble::WrongBranch if s.commit.is_none() => (No, "There are no commits yet.".into()),
            Trouble::WrongBranch if s.branch().is_none() => (No, "You are not on a branch.".into()),
            Trouble::WrongBranch if l.own.is_empty() => (
                No,
                "Your commits on this branch are on the server already, or they are merges. Headrail does not move those. You can copy one to another branch in History.".into(),
            ),
            Trouble::WrongBranch => (
                if matches!(branch, "main" | "master") && !l.sent.is_empty() { Likely } else { Possible },
                format!("\u{201c}{branch}\u{201d} has {} that you have not pushed.", commits(l.own.len())),
            ),
            Trouble::ForgotFile | Trouble::WrongMessage => match &l.last {
                None => (No, "There are no commits yet.".into()),
                Some(_) if s.branch().is_none() => (No, "You are not on a branch.".into()),
                Some(c) if !l.can_amend => (
                    No,
                    match (c.is_merge(), t) {
                        (true, _) => "Your last commit is a merge. Headrail does not change those.",
                        (_, Trouble::ForgotFile) => "Your last commit is on the server already, so it stays as it is. Just make another commit with the file.",
                        _ => "Your last commit is on the server already, so it stays as it is. A wrong message there is harmless.",
                    }
                    .into(),
                ),
                Some(_) if t == Trouble::ForgotFile && l.can_add().next().is_none() => {
                    (No, "There is no changed file that could be added.".into())
                }
                Some(c) => (
                    if t == Trouble::ForgotFile && now - c.when < DAY / 12 { Likely } else { Possible },
                    format!("Your last commit is \u{201c}{}\u{201d}. It is not pushed yet, so it can still change.", c.subject),
                ),
            },
            Trouble::BackToChanges if l.own.is_empty() => (
                No,
                "Only commits that are not pushed yet can be taken back, and there are none here.".into(),
            ),
            Trouble::BackToChanges => (Possible, format!("{} can be taken back.", capital(&commits(l.own.len())))),
            Trouble::LostWork => {
                let fresh = l.points.first().filter(|p| {
                    let discarded = ["Before discarding", "Before stopping", "Before going back", "Before restoring"];
                    now - (p.meta.created / 1000) as i64 <= DAY && discarded.iter().any(|d| p.title.starts_with(d))
                });
                if !l.deleted.is_empty() {
                    let n = l.deleted.len();
                    let files = if n == 1 { "1 file is".to_owned() } else { format!("{n} files are") };
                    (Likely, format!("{files} missing in your folder but still in your last commit."))
                } else if fresh.is_some() {
                    (Likely, "Headrail saved your files before you discarded something.".into())
                } else if self.just_reset(l)? {
                    (Likely, "Commits were dropped from this branch a moment ago (git reset). Git still has them.".into())
                } else if l.points.is_empty() && l.lost.is_empty() {
                    (
                        No,
                        "Headrail has saved nothing here yet, and git has no lost commits. Files that were never committed and were deleted by another program are not in git.".into(),
                    )
                } else {
                    (Possible, "Here is what Headrail saved and what git still has.".into())
                }
            }
            Trouble::DeletedBranch => match l.gone.first() {
                None => (No, "Headrail and git know of no deleted branch here.".into()),
                Some(g) => (
                    if g.alone { Likely } else { Possible },
                    format!("\u{201c}{}\u{201d} was deleted, and its commits are still here.", g.name),
                ),
            },
            Trouble::SentMistake => match l.sent.first() {
                None => (No, "None of your commits here is on a server.".into()),
                Some(_) if s.branch().is_none() => (No, "You are not on a branch.".into()),
                Some(_) => (
                    Possible,
                    "Others may have it already, so it stays. A new commit can take its changes back.".into(),
                ),
            },
            Trouble::EarlierState if self.points()?.is_empty() => (
                No,
                "Nothing is saved here yet. Headrail saves a state before it changes your files, and when you make a checkpoint.".into(),
            ),
            Trouble::EarlierState => (
                Possible,
                "All files can go back to how they were when Headrail saved them. Commits and branches stay as they are.".into(),
            ),
        })
    }

    /// The server's new commits are older versions of our own. Combining the
    /// two would bring back what the user took out.
    pub(crate) fn server_has_our_old_work(&self, upstream: &str, cancel: &Cancel) -> Result<Option<String>> {
        let up = format!("refs/remotes/{upstream}");
        let list = |args: &[&str]| -> Result<Vec<String>> {
            let o = self.git().quiet(args).cancel(cancel).checked()?;
            Ok(o.text().lines().map(str::to_owned).collect())
        };
        let theirs = list(&["rev-list", "--max-count=1000", &format!("HEAD..{up}"), "--"])?;
        // A rebase first goes to the commits of the server. A visit does not
        // make them ours.
        let visit = |why: &str| {
            why.starts_with("checkout: ")
                || why.starts_with("rebase: checkout ")
                || ((why.starts_with("rebase") || why.starts_with("pull")) && why.contains(" (start): checkout "))
        };
        let mut ours: Vec<String> = list(&["reflog", "show", "--format=%H%x00%gs", "HEAD", "--"])?
            .iter()
            .filter_map(|l| l.split_once('\0'))
            .filter(|(_, why)| !visit(why))
            .map(|(id, _)| id.to_owned())
            .collect();
        // The branch itself never visits: where it has been counts.
        if let Ok(b) = self.branch_or_error() {
            ours.extend(list(&["reflog", "show", "--format=%H", &format!("refs/heads/{b}"), "--"]).unwrap_or_default());
        }
        let same = list(&["rev-list", "--cherry-mark", "--max-count=1000", &format!("HEAD...{up}"), "--"])?;
        if theirs.iter().any(|c| ours.contains(c)) || same.iter().any(|l| l.starts_with('=')) {
            return Ok(Some(
                "The server has commits that were yours before, and you changed or removed them here. Headrail cannot know which version you want, so it does nothing. To keep the server\u{2019}s version, pull. To replace it with yours, use \u{201c}Replace the server\u{2019}s version\u{201d} in the menu, but only if nobody else works on this branch.".into(),
            ));
        }
        Ok(None)
    }

    fn loose_commits(&self) -> Result<usize> {
        let o = self
            .git()
            .quiet(["rev-list", "--count", "--max-count=1000", "HEAD", "--not", "--branches", "--remotes", "--tags"])
            .checked()?;
        Ok(o.text().parse().unwrap_or(0))
    }

    /// The branch before the last switch, or the usual one.
    fn came_from(&self) -> Result<Option<String>> {
        let o = self.git().quiet(["rev-parse", "--symbolic-full-name", "@{-1}"]).output()?;
        let last = o.text().strip_prefix("refs/heads/").map(str::to_owned).filter(|_| o.ok());
        if last.is_some() {
            return Ok(last);
        }
        let all = self.branches()?;
        let free = |n: &str| all.iter().any(|b| b.name == n && b.remote.is_none() && !b.elsewhere);
        Ok(["main", "master"].into_iter().find(|n| free(n)).map(str::to_owned))
    }

    /// The moves of HEAD, newest first: the commit it went to, and why.
    fn moves(&self) -> Result<Vec<(String, i64, String)>> {
        let o = self
            .git()
            .quiet(["reflog", "show", "--max-count=2000", "--date=unix", "--format=%H%x00%gd%x00%gs", "HEAD", "--"])
            .output()?;
        let text = o.text();
        Ok(text
            .lines()
            .filter_map(|l| {
                let mut p = l.splitn(3, '\0');
                let (id, at, why) = (p.next()?, p.next()?, p.next()?);
                let when = at.rsplit_once('{')?.1.trim_end_matches('}').parse().unwrap_or(0);
                Some((id.to_owned(), when, why.to_owned()))
            })
            .collect())
    }

    fn just_reset(&self, l: &Look) -> Result<bool> {
        let m = self.moves()?;
        Ok(match &m[..] {
            [new, old, ..] => new.2.starts_with("reset: moving to") && l.lost.iter().any(|c| c.id == old.0),
            _ => false,
        })
    }

    /// The newest of each line of commits that only git's own notes still know.
    fn lost_commits(&self, cancel: &Cancel) -> Result<Vec<Commit>> {
        let o = self
            .git()
            .quiet(["rev-list", "--parents", "--max-count=500", "--reflog", "--not", "--all"])
            .cancel(cancel)
            .checked()?;
        let text = o.text();
        let mut parents = BTreeSet::new();
        let mut ids = Vec::new();
        for l in text.lines() {
            let mut w = l.split(' ');
            ids.extend(w.next());
            parents.extend(w);
        }
        let tips = ids.into_iter().filter(|i| !parents.contains(i)).take(20);
        let mut list = Vec::new();
        for id in tips {
            // Helper commits of a stash are no work of their own.
            list.extend(self.log(id, 0, 1, cancel)?.into_iter().filter(|c| !c.subject.starts_with("index on ")));
        }
        Ok(list)
    }

    fn gone_branches(&self, cancel: &Cancel) -> Result<Vec<Gone>> {
        let all = self.branches()?;
        let exists = |n: &str| all.iter().any(|b| b.remote.is_none() && b.name == n);
        let mut list: Vec<Gone> = Vec::new();
        for d in self.deleted_branches()?.into_iter().take(50) {
            if d.name == "stash" || exists(&d.name) || list.iter().any(|g| g.name == d.name) {
                continue;
            }
            let (when, commit) = ((d.when / 1000) as i64, d.commit.clone());
            list.push(Gone { name: d.name.clone(), commit, subject: String::new(), when, kept: Some(d), alone: false });
        }
        // Branches deleted elsewhere: where was HEAD just before it left them?
        let moves = self.moves()?;
        let mut renamed = BTreeSet::new();
        for (i, (_, when, why)) in moves.iter().enumerate() {
            if let Some((old, _)) = why.strip_prefix("Branch: renamed refs/heads/").and_then(|r| r.split_once(" to ")) {
                renamed.insert(old.to_owned());
            }
            let left = why.strip_prefix("checkout: moving from ").and_then(|r| r.split_once(" to ")).map(|p| p.0);
            let (Some(name), Some(before)) = (left, moves.get(i + 1)) else { continue };
            let is_id = name.len() >= 40 && name.bytes().all(|b| b.is_ascii_hexdigit());
            if is_id || exists(name) || renamed.contains(name) || list.iter().any(|g| g.name == name) || list.len() > 60
            {
                continue;
            }
            // Only names that git would accept again.
            if self.check_branch_name(name).is_ok() {
                let (name, commit) = (name.to_owned(), before.0.clone());
                list.push(Gone { name, commit, subject: String::new(), when: *when, kept: None, alone: false });
            }
        }
        for g in &mut list {
            cancel.check()?;
            g.subject = match self.log(&g.commit, 0, 1, cancel) {
                Ok(c) => c.into_iter().next().map(|c| c.subject).unwrap_or_default(),
                Err(e) if e.kind == Kind::Cancelled => return Err(e),
                // Git has thrown the commit away meanwhile.
                Err(_) => continue,
            };
        }
        list.retain(|g| !g.subject.is_empty());
        list.sort_by_key(|g| std::cmp::Reverse(g.when));
        // Deleting a branch after a merge is normal and no trouble.
        let now = now();
        for g in list.iter_mut().take(20).filter(|g| now - g.when < DAY) {
            cancel.check()?;
            let args =
                ["for-each-ref", "--count=1", "--contains", &g.commit, "refs/heads", "refs/remotes", "refs/tags"];
            let o = self.git().quiet(args).cancel(cancel).output()?;
            g.alone = o.ok() && o.stdout.is_empty();
        }
        list.sort_by_key(|g| !g.alone);
        Ok(list)
    }

    /// Looks through the newest commits for secrets and very big files: those
    /// not on a server yet, and those that are.
    fn unwanted(
        &self,
        unsent: &std::collections::HashSet<String>,
        cancel: &Cancel,
    ) -> Result<(Vec<Unwanted>, Vec<Unwanted>)> {
        let steps = self.steps(cancel)?;
        let null = self.null_oid();
        let ids: BTreeSet<&str> = steps.iter().map(|s| s.new.as_str()).filter(|n| *n != null).collect();
        let sizes = self.sizes(&ids, cancel)?;
        let mut budget = READ_IN_ALL;
        let small: Vec<&str> = steps
            .iter()
            .map(|s| s.new.as_str())
            .filter(|n| sizes.get(*n).is_some_and(|s| *s <= READ_AT_MOST))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .take_while(|n| {
                let size = sizes.get(*n).copied().unwrap_or(0);
                let ok = size <= budget;
                budget = budget.saturating_sub(size);
                ok
            })
            .collect();
        let secrets = self.secrets_in(&small, cancel)?;
        let tip: Entries = self.entries_of("HEAD")?;
        let mut found: [BTreeMap<RepoPath, Unwanted>; 2] = Default::default();
        for s in &steps {
            let name = s.path.file_name().to_lowercase();
            let size = sizes.get(&s.new).copied().unwrap_or(0);
            let sent = !unsent.contains(&s.commit);
            let mut whole = true;
            let (why, secret) = if s.new == null {
                continue;
            } else if is_secret_file(&name) && size > 0 {
                ("a file that usually holds secrets".to_owned(), true)
            } else if size >= BIG && !sent {
                (format!("{} MB", size / 1_000_000), false)
            } else if let Some((line, kind)) = secrets.get(&s.new) {
                // It was there before, so this commit did not bring it.
                if s.old != null && self.has_line(&s.old, *line, cancel)? {
                    continue;
                }
                whole = false;
                ((*kind).to_owned(), true)
            } else {
                continue;
            };
            let still_there = match (tip.get(&s.path), whole) {
                (None, _) => false,
                (Some(_), true) => true,
                (Some(e), false) => {
                    e.oid == s.new
                        || secrets.get(&s.new).is_some_and(|(l, _)| self.has_line(&e.oid, *l, cancel).unwrap_or(true))
                }
            };
            found[usize::from(sent)].entry(s.path.clone()).or_insert(Unwanted {
                path: s.path.clone(),
                why,
                secret,
                whole,
                still_there,
            });
        }
        let [a, b] = found.map(|m| m.into_values().collect());
        Ok((a, b))
    }

    /// What the newest commits did to files.
    fn steps(&self, cancel: &Cancel) -> Result<Vec<Step>> {
        let out = self
            .git()
            .quiet([
                "log",
                "-z",
                "--raw",
                "--no-abbrev",
                "--no-renames",
                "--root",
                "--no-merges",
                "--format=%x01%H",
                &format!("--max-count={COMMITS}"),
                "HEAD",
                "--",
            ])
            .cancel(cancel)
            .checked()?
            .stdout;
        let mut steps = Vec::new();
        let mut commit = String::new();
        let mut parts = out.split(|b| *b == 0);
        while let Some(p) = parts.next() {
            let p = p.trim_ascii_start();
            if let Some(id) = p.strip_prefix(b"\x01") {
                commit = String::from_utf8_lossy(id).trim().to_owned();
            } else if let Some(raw) = p.strip_prefix(b":") {
                let text = String::from_utf8_lossy(raw);
                let w: Vec<&str> = text.split(' ').collect();
                let Some(path) = parts.next() else { break };
                // Links and submodules hold no content of their own.
                if w.len() >= 5 && !matches!(w[1], "120000" | "160000") {
                    let (old, new) = (w[2].to_owned(), w[3].to_owned());
                    steps.push(Step { commit: commit.clone(), path: RepoPath::new(path), old, new });
                }
            }
            if steps.len() > 20_000 {
                break;
            }
        }
        Ok(steps)
    }

    fn sizes(&self, ids: &BTreeSet<&str>, cancel: &Cancel) -> Result<HashMap<String, u64>> {
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        let list = ids.iter().fold(String::new(), |s, i| s + i + "\n");
        let o = self
            .git()
            .quiet(["cat-file", "--batch-check=%(objectname) %(objectsize)"])
            .env("GIT_NO_LAZY_FETCH", "1")
            .stdin(list)
            .cancel(cancel)
            .output()?;
        Ok(o.text()
            .lines()
            .filter_map(|l| {
                let (id, size) = l.split_once(' ')?;
                Some((id.to_owned(), size.parse().ok()?))
            })
            .collect())
    }

    /// For each of these files, a mark for the first line with a secret and what it is.
    fn secrets_in(&self, ids: &[&str], cancel: &Cancel) -> Result<HashMap<String, (u64, &'static str)>> {
        let mut found = HashMap::new();
        if ids.is_empty() {
            return Ok(found);
        }
        let list = ids.iter().fold(String::new(), |s, i| s + i + "\n");
        let run = self.git().quiet(["cat-file", "--batch"]).env("GIT_NO_LAZY_FETCH", "1");
        let out = run.stdin(list).cancel(cancel).output()?.stdout;
        let mut rest = &out[..];
        while let Some(nl) = rest.iter().position(|b| *b == b'\n') {
            let head = String::from_utf8_lossy(&rest[..nl]).into_owned();
            let mut w = head.split(' ');
            let (id, size) = (w.next().unwrap_or(""), w.nth(1).and_then(|s| s.parse::<usize>().ok()));
            let Some(body) = size.and_then(|n| rest.get(nl + 1..nl + 1 + n)) else {
                rest = &rest[nl + 1..];
                continue;
            };
            if let Some(f) = first_secret(body) {
                found.insert(id.to_owned(), f);
            }
            rest = rest.get(nl + 2 + body.len()..).unwrap_or_default();
        }
        Ok(found)
    }

    fn has_line(&self, blob: &str, mark: u64, cancel: &Cancel) -> Result<bool> {
        cancel.check()?;
        let text = match self.blob(blob, crate::diff::LARGE) {
            Ok(t) => t,
            Err(_) => return Ok(false),
        };
        Ok(text.split(|b| *b == b'\n').any(|l| mark_of(l) == mark))
    }

    /// Files of a saved state that are not like that any more. The second part
    /// says if the file has other changes now, which would get replaced.
    pub fn differs_from(&self, p: &Point, cache: &IdCache, cancel: &Cancel) -> Result<Vec<(RepoPath, bool)>> {
        let then = self.entries_of(&p.tree)?;
        let now = self.scan(cache, &[], cancel)?;
        let head = match self.head()? {
            Some(h) => self.entries_of(&h)?,
            None => Entries::new(),
        };
        let committed = match &p.meta.head {
            Some(h) => self.entries_of(h)?,
            None => Entries::new(),
        };
        Ok(then
            .iter()
            .filter(|(path, e)| e.mode != 0o160_000 && now.entries.get(*path) != Some(*e))
            // Files that were committed or changed on another branch since are
            // not lost, unless the saved version was not committed either.
            .filter(|(path, e)| committed.get(*path) != Some(*e))
            .map(|(path, _)| {
                let current = now.entries.get(path);
                (path.clone(), current.is_some() && current != head.get(path))
            })
            .collect())
    }
}

/// Stands for a line without keeping what is in it.
fn mark_of(line: &[u8]) -> u64 {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut h = DefaultHasher::new();
    line.trim_ascii().hash(&mut h);
    h.finish()
}

fn first_secret(body: &[u8]) -> Option<(u64, &'static str)> {
    if body[..body.len().min(8000)].contains(&0) {
        return None;
    }
    body.split(|b| *b == b'\n').find_map(|l| {
        let text = String::from_utf8_lossy(&l[..l.len().min(2000)]);
        secret_kind(&text).map(|k| (mark_of(l), k))
    })
}

pub(crate) fn name_of(op: Operation) -> &'static str {
    match op {
        Operation::Merge => "merge",
        Operation::Rebase => "rebase",
        Operation::CherryPick => "copy of a commit (cherry-pick)",
        Operation::Revert => "revert",
        Operation::Bisect => "search (bisect)",
    }
}

fn names(list: &[Unwanted]) -> String {
    let some: Vec<String> = list.iter().take(3).map(|u| format!("\u{201c}{}\u{201d} ({})", u.path, u.why)).collect();
    let more = if list.len() > 3 { format!(" and {} more", list.len() - 3) } else { String::new() };
    format!("{}{more}", some.join(", "))
}

fn capital(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
}

/// For fixes that no longer match what is in the repo.
pub(crate) fn not_any_more() -> Error {
    Error::new(
        Kind::ChangedMeanwhile,
        "The repo changed since Headrail looked, so Headrail did nothing. Look at the page again.",
    )
}
