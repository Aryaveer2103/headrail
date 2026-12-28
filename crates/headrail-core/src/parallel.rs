//! Several copies of one repo next to each other, so that more than one agent
//! can try the same task. Each copy is a git worktree with a branch of its own.
//!
//! Nothing here ever commits for the user, and a copy is only removed after
//! everything in it was saved.

use crate::branch::tidy_branch_name;
use crate::diff::Diff;
use crate::error::{Error, Kind, Result};
use crate::git::{Cancel, OnLine};
use crate::path::RepoPath;
use crate::repo::{Opened, Repo};
use crate::review::{ReviewFile, Source, Summary, SummaryCache};
use crate::snapshot::{About, Entries, Entry, IdCache, Meta, Point, PointKind, crash_point, encode_path, temp_index};
use crate::status::Change;
use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fs;
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// The first checkpoint of each copy, and how Headrail knows its own copies.
const START: &str = "When this workspace was made";
const REMOVED: &str = "Before removing the workspace ";
const FOLDER: &str = "parallel/";
/// Unchanged lines around a change when two copies are next to each other.
const AROUND: u32 = 25;
/// More would only be copies of something that can be built again.
const SMALL: u64 = 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Workspace {
    pub path: PathBuf,
    pub branch: Option<String>,
    pub head: Option<String>,
    /// The files as they were when Headrail made it. `None` for the others.
    start: Option<Point>,
    /// The folder that the others belong to. It can never be removed.
    pub is_main: bool,
    /// Someone asked git to keep it.
    pub locked: bool,
    /// Its folder is gone.
    pub missing: bool,
}

impl Workspace {
    pub fn name(&self) -> String {
        self.path.file_name().unwrap_or(self.path.as_os_str()).to_string_lossy().into_owned()
    }
    pub fn is_ours(&self) -> bool {
        self.start.is_some()
    }
    /// What the user wrote down when Headrail made it.
    pub fn task(&self) -> Option<&str> {
        self.start.as_ref()?.meta.task.as_deref()
    }
    /// The branch and the commit that it started from.
    pub fn from(&self) -> Option<(Option<&str>, &str)> {
        let m = &self.start.as_ref()?.meta;
        Some((m.from.as_deref(), m.head.as_deref()?))
    }
    /// When Headrail made it, in seconds since 1970.
    pub fn made(&self) -> Option<u64> {
        Some(self.start.as_ref()?.meta.created / 1000)
    }
}

/// What new copies start from.
struct Start {
    head: String,
    task: Option<String>,
    from: Option<String>,
}

/// What the overview shows of one copy.
#[derive(Clone, Debug, Default)]
pub struct Glance {
    pub files: Vec<ReviewFile>,
    pub summaries: Vec<Summary>,
    pub commits: usize,
    pub last_change: Option<SystemTime>,
    /// Programs that are running in the folder.
    pub running: Vec<String>,
    state: Entries,
}

impl Glance {
    pub fn added(&self) -> usize {
        self.summaries.iter().map(|s| s.added).sum()
    }
    pub fn deleted(&self) -> usize {
        self.summaries.iter().map(|s| s.deleted).sum()
    }
    pub fn warnings(&self) -> usize {
        self.summaries.iter().map(|s| s.warnings.len()).sum()
    }
}

/// How one file differs between two copies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sides {
    OnlyFirst,
    OnlySecond,
    Same,
    Different,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Compared {
    pub path: RepoPath,
    pub sides: Sides,
    old: Option<Entry>,
    new: Option<Entry>,
}

#[derive(Debug)]
pub struct Kept {
    /// The files from before, to undo this.
    pub before: Point,
    pub files: Vec<RepoPath>,
}

/// What is left of a copy that was removed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Removed {
    pub path: PathBuf,
    pub saved: Point,
}

/// An ignored file that a new copy will not have.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ignored {
    pub path: RepoPath,
    pub secret: bool,
}

/// Where Headrail puts the copies of a repo.
pub fn folder_for(repo: &Repo, data: &Path) -> PathBuf {
    let main = repo.common_dir().parent().unwrap_or(repo.root());
    let id = crate::repo::short_hash(repo.common_dir());
    let name = main.file_name().unwrap_or_default().to_string_lossy();
    data.join("workspaces").join(format!("{name}-{id}"))
}

/// Programs whose current folder is inside `path`.
pub fn running_in(path: &Path) -> Vec<String> {
    let Ok(path) = path.canonicalize() else { return Vec::new() };
    let me = std::process::id();
    let mut v = BTreeSet::new();
    for e in fs::read_dir("/proc").into_iter().flatten().flatten() {
        let Some(pid) = e.file_name().to_str().and_then(|n| n.parse::<u32>().ok()) else { continue };
        if pid == me || !fs::read_link(e.path().join("cwd")).is_ok_and(|c| c.starts_with(&path)) {
            continue;
        }
        // Headrail's own short git commands do not count.
        let parent = fs::read_to_string(e.path().join("stat")).ok().and_then(|s| {
            let after = s.rsplit_once(") ")?.1.to_owned();
            after.split(' ').nth(1)?.parse::<u32>().ok()
        });
        if parent == Some(me) && fs::read_to_string(e.path().join("comm")).is_ok_and(|c| c.trim() == "git") {
            continue;
        }
        if let Ok(n) = fs::read_to_string(e.path().join("comm")) {
            v.insert(n.trim().to_owned());
        }
    }
    v.into_iter().collect()
}

impl Repo {
    /// All folders that belong to this repo, except this one.
    pub fn workspaces(&self) -> Result<Vec<Workspace>> {
        let out = self.git().quiet(["worktree", "list", "--porcelain", "-z"]).checked()?.stdout;
        let points = self.all_points()?;
        let mut v: Vec<Workspace> = Vec::new();
        for (i, block) in split_blocks(&out).into_iter().enumerate() {
            let mut w = Workspace {
                path: PathBuf::new(),
                branch: None,
                head: None,
                start: None,
                is_main: i == 0,
                locked: false,
                missing: false,
            };
            for line in block {
                let (key, value) = match line.iter().position(|b| *b == b' ') {
                    Some(at) => (&line[..at], &line[at + 1..]),
                    None => (line, &b""[..]),
                };
                let text = String::from_utf8_lossy(value).into_owned();
                match key {
                    b"worktree" => w.path = PathBuf::from(OsString::from_vec(value.to_vec())),
                    b"HEAD" => w.head = Some(text).filter(|h| h.bytes().any(|b| b != b'0')),
                    b"branch" => w.branch = Some(text.trim_start_matches("refs/heads/").to_owned()),
                    b"locked" => w.locked = true,
                    // The main folder of a bare repo holds no files.
                    b"bare" => w.path = PathBuf::new(),
                    _ => {}
                }
            }
            if w.path.as_os_str().is_empty() || w.path == self.root() {
                continue;
            }
            w.missing = !w.path.is_dir();
            let here = encode_path(&w.path);
            // The newest, as a removed copy in the same place leaves its own behind.
            w.start = points.iter().find(|p| p.meta.worktree == here && p.title == START).cloned();
            v.push(w);
        }
        Ok(v)
    }

    /// Opens another folder of the same repo. The user has agreed to the
    /// settings of this one, so only other settings need a new question.
    pub fn open_workspace(&self, w: &Workspace) -> Result<Self> {
        let r = match Self::open(&w.path, self.agreed())? {
            Opened::Ready(r) => r,
            Opened::NeedsTrust(_) => {
                return Err(Error::new(
                    Kind::Untrusted,
                    format!(
                        "\u{201c}{}\u{201d} has settings of its own that can start programs. Open it in its own window first.",
                        w.name()
                    ),
                ));
            }
        };
        if r.common_dir() != self.common_dir() || r.root() != w.path {
            return Err(Error::unsupported(format!(
                "\u{201c}{}\u{201d} belongs to another repo now.",
                w.path.display()
            )));
        }
        Ok(r)
    }

    /// Everything that git ignores. Whole folders end with a slash.
    fn ignored_here(&self, cancel: &Cancel) -> Result<Vec<RepoPath>> {
        let out = self
            .git()
            .quiet(["ls-files", "-z", "--others", "--ignored", "--exclude-standard", "--directory"])
            .cancel(cancel)
            .checked()?
            .stdout;
        Ok(out.split(|b| *b == 0).filter(|p| !p.is_empty()).map(RepoPath::new).collect())
    }

    /// Small ignored files, such as `.env`, that a new copy will not have.
    pub fn ignored_files(&self, cancel: &Cancel) -> Result<Vec<Ignored>> {
        let list = self.ignored_here(cancel)?.into_iter().filter(|p| !p.as_bytes().ends_with(b"/"));
        let small =
            |p: &RepoPath| fs::symlink_metadata(p.on_disk(self.root())).is_ok_and(|m| m.is_file() && m.len() <= SMALL);
        Ok(list
            .filter(|p| p.is_safe() && p.as_bytes().iter().filter(|b| **b == b'/').count() < 4 && small(p))
            .take(40)
            .map(|path| Ignored { secret: crate::warnings::is_secret_file(&path.file_name().to_string()), path })
            .collect())
    }

    /// Makes one copy for each name, from the last commit. If one fails, the
    /// others of this call go away again. The task is only written down.
    pub fn make_workspaces(
        &self,
        folder: &Path,
        names: &[String],
        task: &str,
        copy: &[RepoPath],
        cancel: &Cancel,
        on_line: OnLine<'_>,
    ) -> Result<Vec<Workspace>> {
        if !(1..=4).contains(&names.len()) {
            return Err(Error::new(Kind::Invalid, "Headrail makes one to four workspaces at a time."));
        }
        let Some(head) = self.head()? else {
            return Err(Error::unsupported("Make a first commit. The workspaces start from the last commit."));
        };
        if folder.starts_with(self.root()) || self.common_dir().parent().is_some_and(|m| folder.starts_with(m)) {
            return Err(Error::unsupported("The workspaces have to be outside of the repo."));
        }
        let branch = self.git().quiet(["symbolic-ref", "--quiet", "--short", "HEAD"]).output()?;
        let from = branch.ok().then(|| branch.text());
        let task = Some(task.split_whitespace().collect::<Vec<_>>().join(" ")).filter(|t| !t.is_empty());
        let start = Start { head, task, from };
        let mut plan = Vec::new();
        for n in names {
            let n = tidy_branch_name(n).replace('/', "-");
            let branch = format!("{FOLDER}{n}");
            self.check_branch_name(&branch)?;
            let path = folder.join(&n);
            if fs::symlink_metadata(&path).is_ok() || plan.iter().any(|(p, _)| *p == path) {
                return Err(Error::new(Kind::Invalid, format!("There is a workspace \u{201c}{n}\u{201d} already.")));
            }
            plan.push((path, branch));
        }
        fs::create_dir_all(folder).map_err(|e| Error::io("The folder for the workspaces could not be made", &e))?;
        let folder = folder.canonicalize().map_err(|e| Error::io("The folder could not be read", &e))?;
        let old: BTreeSet<String> = self.all_points()?.into_iter().map(|p| p.reference).collect();
        let mut made: Vec<(PathBuf, String)> = Vec::new();
        for (path, branch) in plan {
            let path = folder.join(path.file_name().unwrap_or_default());
            let r = cancel.check().and_then(|()| self.make_one(&path, &branch, &start, copy, cancel, on_line));
            if let Err(e) = r {
                // If the folder is not ours, git said no because somebody else
                // made it just now.
                let ours = self.workspaces()?.iter().any(|w| w.path == path && w.branch.as_ref() == Some(&branch));
                if ours || !path.exists() {
                    made.push((path, branch));
                }
                self.unmake(&made, &start.head, &old);
                return Err(e);
            }
            made.push((path, branch));
        }
        let all = self.workspaces()?;
        Ok(made.iter().filter_map(|(p, _)| all.iter().find(|w| w.path == *p).cloned()).collect())
    }

    fn make_one(
        &self,
        path: &Path,
        branch: &str,
        start: &Start,
        copy: &[RepoPath],
        cancel: &Cancel,
        on_line: OnLine<'_>,
    ) -> Result<()> {
        self.git()
            .user(["worktree", "add", "--no-track", "-b", branch, "--"])
            .arg(path)
            .arg(&start.head)
            .cancel(cancel)
            .with_progress(on_line)?;
        crash_point();
        let w = Workspace {
            path: path.to_owned(),
            branch: None,
            head: None,
            start: None,
            is_main: false,
            locked: false,
            missing: false,
        };
        let r = self.open_workspace(&w)?;
        // Otherwise a copied password would show up as a change to commit.
        let hidden: BTreeSet<RepoPath> = r.ignored(copy)?.into_iter().collect();
        if let Some(p) = copy.iter().find(|p| !hidden.contains(*p)) {
            return Err(Error::unsupported(format!(
                "\u{201c}{p}\u{201d} is not ignored in the last commit, so a copy of it could get committed. Commit your .gitignore first, or leave this file out."
            )));
        }
        for p in copy {
            copy_file(self.root(), r.root(), p)?;
        }
        let about = About { task: start.task.clone(), from: start.from.clone(), agent: None };
        r.store(PointKind::Checkpoint, START, about, &r.scan(&IdCache::default(), &[], cancel)?, cancel)?;
        crash_point();
        Ok(())
    }

    /// Only for copies that were made a moment ago and that nobody has seen. The `old`
    /// points belong to copies that were removed and can come back.
    fn unmake(&self, made: &[(PathBuf, String)], head: &str, old: &BTreeSet<String>) {
        for (path, branch) in made {
            let ours = self.workspaces().unwrap_or_default().iter().any(|w| w.path == *path);
            if ours {
                let _ = self.git().quiet(["worktree", "remove", "--force", "--"]).arg(path).output();
            }
            let _ = self.git().quiet(["update-ref", "-d", "--", &format!("refs/heads/{branch}"), head]).output();
            for p in self.all_points().unwrap_or_default() {
                if p.meta.worktree == encode_path(path) && p.title == START && !old.contains(&p.reference) {
                    let _ = self.delete_point(&p);
                }
            }
        }
    }

    /// The commit that the changes of a copy are counted from.
    fn base_of(&self, w: &Workspace) -> Result<String> {
        if let Some(h) = w.start.as_ref().and_then(|p| p.meta.head.clone()) {
            return Ok(h);
        }
        let (Some(a), Some(b)) = (self.head()?, &w.head) else {
            return Err(Error::unsupported("There are no commits to compare."));
        };
        let o = self.git().quiet(["merge-base", &a, b]).output()?;
        if !o.ok() {
            return Err(Error::unsupported("These two have no commit in common, so Headrail cannot compare them."));
        }
        Ok(o.text().lines().next().unwrap_or_default().to_owned())
    }

    /// What happened in a copy since it was made.
    pub fn look_at(&self, w: &Workspace, cache: &IdCache, sums: &mut SummaryCache, cancel: &Cancel) -> Result<Glance> {
        let r = self.open_workspace(w)?;
        let base = self.base_of(w)?;
        let (files, state) = r.changes_from(w.start.as_ref(), &base, cache, cancel)?;
        let summaries = r.summaries(&files, sums, cancel)?;
        let head = r.head()?.unwrap_or_default();
        let commits = self.git().quiet(["rev-list", "--count", &format!("{base}..{head}")]).checked()?.text();
        let mut last = files
            .iter()
            .filter_map(|f| fs::symlink_metadata(f.path.on_disk(r.root())).ok()?.modified().ok())
            .chain(fs::metadata(r.git_dir().join("logs/HEAD")).and_then(|m| m.modified()))
            .max();
        // Making the copy is not something that an agent did.
        if files.is_empty() && commits == "0" {
            last = None;
        }
        Ok(Glance {
            files,
            summaries,
            commits: commits.parse().unwrap_or(0),
            last_change: last,
            running: running_in(r.root()),
            state,
        })
    }

    fn changes_from(
        &self,
        start: Option<&Point>,
        base: &str,
        cache: &IdCache,
        cancel: &Cancel,
    ) -> Result<(Vec<ReviewFile>, Entries)> {
        let tree = self.git().quiet(["rev-parse", "--verify", &format!("{base}^{{tree}}")]).checked()?.text();
        let point = start.cloned().unwrap_or_else(|| Point {
            reference: String::new(),
            commit: base.to_owned(),
            tree,
            title: String::new(),
            meta: Meta::blank(),
        });
        let (mut files, scan) = self.changed_since_with(&point, cache, cancel)?;
        if start.is_none() {
            // Compared with a commit, git's own conversions would look like
            // changes. So only files that git calls changed count.
            let mut real: BTreeSet<RepoPath> = self.status(cancel)?.files.into_iter().map(|f| f.path).collect();
            let out = self.git().quiet(["diff-tree", "-r", "-z", "--no-renames", "--name-only", base, "HEAD"]);
            real.extend(out.checked()?.stdout.split(|b| *b == 0).filter(|p| !p.is_empty()).map(RepoPath::new));
            files.retain(|f| real.contains(&f.path));
        }
        Ok((files, scan.entries))
    }

    /// Every file that one of two copies changed, and how the two differ.
    pub fn compare_workspaces(a: &Glance, b: &Glance) -> Vec<Compared> {
        let changed = |g: &Glance| -> BTreeSet<RepoPath> { g.files.iter().map(|f| f.path.clone()).collect() };
        let (in_a, in_b) = (changed(a), changed(b));
        in_a.union(&in_b)
            .map(|p| {
                let (old, new) = (a.state.get(p).cloned(), b.state.get(p).cloned());
                let sides = match (in_a.contains(p), in_b.contains(p)) {
                    _ if old == new => Sides::Same,
                    (true, false) => Sides::OnlyFirst,
                    (false, true) => Sides::OnlySecond,
                    _ => Sides::Different,
                };
                Compared { path: p.clone(), sides, old, new }
            })
            .collect()
    }

    /// What a copy did to one of its files. With many lines around it, as two of
    /// these are read next to each other.
    pub fn workspace_diff(&self, w: &Workspace, f: &ReviewFile, limit: usize, cancel: &Cancel) -> Result<Diff> {
        self.open_workspace(w)?.review_diff_with(f, limit, AROUND, cancel)
    }

    /// The first copy's version of a file against the second one's.
    pub fn compare_file(
        &self,
        (a, b): (&Workspace, &Workspace),
        c: &Compared,
        limit: usize,
        cancel: &Cancel,
    ) -> Result<Diff> {
        let (a, b) = (self.open_workspace(a)?, self.open_workspace(b)?);
        let old = match &c.old {
            Some(e) if e.mode != 0o160_000 => Some(Entry { mode: e.mode, oid: a.store_file(&c.path, e, limit)? }),
            other => other.clone(),
        };
        let f = ReviewFile {
            path: c.path.clone(),
            change: Change::Modified,
            source: Source::Point { old, new: c.new.clone() },
        };
        b.review_diff(&f, limit, cancel)
    }

    /// Puts the content of a file into git's store, as it is on the disk.
    fn store_file(&self, p: &RepoPath, e: &Entry, limit: usize) -> Result<String> {
        let at = p.on_disk(self.root());
        let err = |e: std::io::Error| Error::io(&format!("\u{201c}{p}\u{201d} could not be read"), &e);
        let run = self.git().quiet(["hash-object", "-w", "--no-filters", "--stdin"]);
        let content = if e.mode == 0o120_000 {
            fs::read_link(&at).map_err(err)?.into_os_string().into_vec()
        } else {
            use std::io::Read;
            let mut b = Vec::new();
            crate::files::open_file(self.root(), p)
                .and_then(|h| h.take(limit as u64 + 1).read_to_end(&mut b))
                .map_err(err)?;
            b
        };
        Ok(run.stdin(content).checked()?.text())
    }

    /// The files of this folder as git would commit them all.
    fn as_committed(&self, cancel: &Cancel) -> Result<Entries> {
        let (_dir, index) = temp_index()?;
        // Git's own index knows which files are unchanged, which saves time.
        let _ = fs::copy(self.git_dir().join("index"), &index);
        self.git().quiet(["add", "--all"]).index(&index).cancel(cancel).checked()?;
        let list = self.index_entries_of(Some(&index))?;
        Ok(list.into_iter().map(|e| (e.path, Entry { mode: e.mode, oid: e.oid })).collect())
    }

    /// Brings the result of a copy into this folder, as ordinary changes to
    /// look at. All of it fits, or nothing happens. Never commits.
    pub fn keep_workspace(&self, w: &Workspace, cache: &IdCache, cancel: &Cancel) -> Result<Kept> {
        let r = self.open_workspace(w)?;
        if self.operation().is_some() || r.operation().is_some() {
            return Err(Error::unsupported("A merge or rebase is not finished. Finish or stop it first."));
        }
        let base = self.entries_of(&self.base_of(w)?)?;
        let theirs = r.as_committed(cancel)?;
        let names: BTreeSet<&RepoPath> = base.keys().chain(theirs.keys()).collect();
        let list: Vec<RepoPath> = names.into_iter().filter(|p| base.get(*p) != theirs.get(*p)).cloned().collect();
        if list.is_empty() {
            return Err(Error::new(Kind::Invalid, "Nothing was changed there, so there is nothing to bring over."));
        }
        if let Some(p) = list.iter().find(|p| !p.is_safe()) {
            return Err(Error::unsupported(format!("The name \u{201c}{p}\u{201d} is not safe to write.")));
        }
        let only =
            |e: &Entries| -> Entries { list.iter().filter_map(|p| e.get(p).map(|e| (p.clone(), e.clone()))).collect() };
        let (base, theirs) = (only(&base), only(&theirs));
        if let Some((p, _)) = base.iter().chain(&theirs).find(|(_, e)| e.mode == 0o160_000) {
            return Err(Error::unsupported(format!(
                "\u{201c}{p}\u{201d} is a repo inside the repo. Bring that over with git itself."
            )));
        }
        let title = format!("Before keeping the work of \u{201c}{}\u{201d}", w.name());
        let (before, scan) = self.save_recovery(&title, &list, cache, cancel)?;
        crash_point();
        // A file that is ignored here is not known to git, so it would be lost.
        let hidden: Vec<RepoPath> = self.ignored(&list)?.into_iter().filter(|p| scan.entries.contains_key(p)).collect();
        let merged = match hidden.is_empty() {
            false => Err(hidden),
            true => self.merge_into_files(&base, &theirs, &list, &scan, cancel)?,
        };
        let merged = merged.map_err(|clash| {
            let mut names: Vec<String> = clash.iter().take(3).map(|p| format!("\u{201c}{p}\u{201d}")).collect();
            if clash.len() > 3 {
                names.push(format!("{} more", clash.len() - 3));
            }
            Error::new(
                Kind::WouldOverwrite,
                format!(
                    "The same places are different in this folder: {}. Nothing was changed. Undo or stash your own changes there and try again. Or commit the work in the workspace and merge its branch, where you can choose for each place.",
                    names.join(", ")
                ),
            )
        })?;
        self.write_or_go_back(&merged, &scan, &before, cache, cancel)?;
        Ok(Kept { before, files: merged.into_iter().map(|(p, _)| p).collect() })
    }

    /// Why a copy should not go away yet, in words for the user.
    pub fn unfinished(&self, w: &Workspace, g: &Glance, cancel: &Cancel) -> Result<Vec<String>> {
        let mut v = Vec::new();
        if !g.running.is_empty() {
            v.push(format!("Still running in there: {}.", g.running.join(", ")));
        }
        let r = self.open_workspace(w)?;
        if r.operation().is_some() {
            v.push("A merge or rebase is not finished.".into());
        }
        let n = g.files.len();
        if n > 0 {
            v.push(format!("{n} changed {}.", if n == 1 { "file" } else { "files" }));
        }
        let names: Vec<String> = r.ignored_here(cancel)?.iter().take(3).map(ToString::to_string).collect();
        if !names.is_empty() {
            v.push(format!("Ignored files are not saved, for example {}.", names.join(", ")));
        }
        Ok(v)
    }

    /// Saves everything in a copy and removes its folder. A branch with commits
    /// of its own stays.
    pub fn remove_workspace(&self, w: &Workspace, cache: &IdCache, cancel: &Cancel) -> Result<Removed> {
        if w.is_main || self.root().starts_with(&w.path) {
            return Err(Error::unsupported("This is the folder of the repo itself. Headrail never removes it."));
        }
        if w.locked {
            return Err(Error::unsupported(
                "This workspace is locked, so something still needs it. Nothing was removed.",
            ));
        }
        let r = self.open_workspace(w)?;
        let title = format!("{REMOVED}\u{201c}{}\u{201d}", w.name());
        let (saved, scan) = r.save_recovery(&title, &[], cache, cancel)?;
        if let Some(p) = saved.meta.not_saved.first() {
            return Err(Error::new(
                Kind::RecoveryFailed,
                format!("Headrail could not save \u{201c}{p}\u{201d}, so it removed nothing. Move it away first."),
            ));
        }
        if let Some((p, _)) = scan.entries.iter().find(|(p, e)| e.mode == 0o160_000 && !is_empty(&p.on_disk(r.root())))
        {
            return Err(Error::unsupported(format!(
                "\u{201c}{p}\u{201d} is a repo inside this workspace, and Headrail cannot save it. Nothing was removed."
            )));
        }
        crash_point();
        let head = r.head()?;
        if r.git().quiet(["symbolic-ref", "--quiet", "HEAD"]).output()?.code != 0
            && let Some(h) = &head
        {
            // Commits on no branch would go away with the folder.
            self.keep_commit("workspace", h)?;
        }
        cancel.check()?;
        // Also the times: a file may hold the same again while it is written.
        let now = r.scan(cache, &[], cancel)?;
        if now.entries != scan.entries || now.stats != scan.stats {
            return Err(Error::new(
                Kind::ChangedMeanwhile,
                "Something is still writing in this workspace. Stop the agent there first. Nothing was removed.",
            ));
        }
        self.git().quiet(["worktree", "remove", "--force", "--"]).arg(&w.path).checked()?;
        crash_point();
        let start = w.start.as_ref().and_then(|p| p.meta.head.as_deref());
        if let (Some(b), Some(h)) = (saved.meta.branch.as_deref(), head.as_deref())
            && b.starts_with(FOLDER)
            && Some(h) == start
        {
            // Nothing was committed on it. If it moved just now, it stays.
            let _ = self.git().quiet(["update-ref", "-d", "--", &format!("refs/heads/{b}"), h]).output();
        }
        if w.is_ours()
            && let Some(parent) = w.path.parent()
        {
            // Only works while it is empty, which is the point.
            let _ = fs::remove_dir(parent);
        }
        Ok(Removed { path: w.path.clone(), saved })
    }

    /// Copies that were removed and can come back, newest first.
    pub fn removed_workspaces(&self) -> Result<Vec<Removed>> {
        let mut v: Vec<Removed> = Vec::new();
        for p in self.all_points()? {
            let path = PathBuf::from(crate::snapshot::decode(&p.meta.worktree).as_os_str());
            if p.title.starts_with(REMOVED) && !path.exists() && !v.iter().any(|r| r.path == path) {
                v.push(Removed { path, saved: p });
            }
        }
        Ok(v)
    }

    /// Makes a removed copy again, with all its files.
    pub fn bring_back_workspace(&self, gone: &Removed, cancel: &Cancel) -> Result<()> {
        if fs::symlink_metadata(&gone.path).is_ok() {
            return Err(Error::new(Kind::Invalid, "There is something else in that place now. Nothing was changed."));
        }
        let Some(head) = &gone.saved.meta.head else {
            return Err(Error::unsupported("This workspace had no commits, so Headrail cannot make it again."));
        };
        if let Some(p) = gone.path.parent() {
            fs::create_dir_all(p).map_err(|e| Error::io("The folder could not be made", &e))?;
        }
        let run = self.git().user(["worktree", "add"]);
        let exists = |b: &str| -> Result<bool> {
            let full = format!("refs/heads/{b}");
            Ok(self.git().quiet(["show-ref", "--verify", "--quiet", &full]).output()?.ok())
        };
        let run = match &gone.saved.meta.branch {
            Some(b) if !exists(b)? => run.args(["--no-track", "-b", b, "--"]).arg(&gone.path).arg(head),
            Some(b) if self.git().quiet(["rev-parse", &format!("refs/heads/{b}")]).checked()?.text() == *head => {
                run.arg("--").arg(&gone.path).arg(b)
            }
            _ => run.args(["--detach", "--"]).arg(&gone.path).arg(head),
        };
        run.cancel(cancel).checked()?;
        crash_point();
        let w = self.workspaces()?.into_iter().find(|w| w.path == gone.path);
        let w = w.ok_or_else(|| Error::new(Kind::Git, "Git did not make the workspace."))?;
        self.open_workspace(&w)?.restore(&gone.saved, None, &IdCache::default(), cancel).map(|_| ())
    }
}

fn split_blocks(out: &[u8]) -> Vec<Vec<&[u8]>> {
    let mut v: Vec<Vec<&[u8]>> = vec![Vec::new()];
    for line in out.split(|b| *b == 0) {
        if line.is_empty() {
            v.push(Vec::new());
        } else if let Some(last) = v.last_mut() {
            last.push(line);
        }
    }
    v.retain(|b| !b.is_empty());
    v
}

fn is_empty(dir: &Path) -> bool {
    fs::read_dir(dir).map_or(true, |mut d| d.next().is_none())
}

/// Copies one ordinary file, with its permissions, and never over another.
fn copy_file(from: &Path, to: &Path, p: &RepoPath) -> Result<()> {
    let err = |e: std::io::Error| Error::io(&format!("\u{201c}{p}\u{201d} could not be copied"), &e);
    let mut src = crate::files::open_file(from, p).map_err(err)?;
    let mode = src.metadata().map_err(err)?.mode() & 0o777;
    let target = p.on_disk(to);
    // The copy is fresh, and git never makes links that lead out of it on
    // the way to an ignored file without the commit saying so.
    let parent = target.parent().unwrap_or(to);
    fs::create_dir_all(parent).map_err(err)?;
    let real = parent.canonicalize().map_err(err)?;
    if !real.starts_with(to) {
        return Err(Error::unsupported(format!("\u{201c}{p}\u{201d} leads out of the workspace.")));
    }
    let mut dst = fs::OpenOptions::new().write(true).create_new(true).mode(mode).open(&target).map_err(err)?;
    std::io::copy(&mut src, &mut dst).map_err(err)?;
    Ok(())
}
