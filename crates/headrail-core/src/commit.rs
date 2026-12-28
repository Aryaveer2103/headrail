//! Making commits from all files, some files, or single lines.
//!
//! The commit is built in a temporary index and made by `git commit`, so hooks
//! and signing work as usual. The working files are only ever read.

use crate::diff::{LineKind, TextDiff, with_selected};
use crate::error::{Error, Kind, Result};
use crate::git::{Cancel, OnLine};
use crate::path::{RepoPath, nul_list};
use crate::repo::Repo;
use crate::snapshot::{IdCache, Point, temp_index};
use crate::status::{Change, FileChange};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// One file for the commit.
pub struct Pick<'a> {
    pub file: &'a FileChange,
    /// `None` takes the whole file. Otherwise the diff that was on screen and,
    /// for each of its lines, whether it is wanted.
    pub lines: Option<(&'a TextDiff, &'a [bool])>,
}

impl Pick<'_> {
    /// Every changed line is wanted.
    pub(crate) fn is_whole(&self) -> bool {
        self.lines.is_none_or(|(d, on)| d.lines.iter().zip(on).all(|(l, on)| *on || l.kind == LineKind::Context))
    }
    /// At least one changed line is wanted.
    pub(crate) fn has_any(&self) -> bool {
        self.lines.is_none_or(|(d, on)| d.lines.iter().zip(on).any(|(l, on)| *on && l.kind != LineKind::Context))
    }
}

pub struct Committed {
    pub commit: String,
    /// Set when content that was staged elsewhere had to be replaced.
    pub recovery: Option<Point>,
}

pub(crate) type IndexState = BTreeMap<RepoPath, Vec<(u32, String, u8)>>;

impl Repo {
    pub fn commit(
        &self,
        picks: &[Pick<'_>],
        message: &str,
        amend: bool,
        cache: &IdCache,
        cancel: &Cancel,
        on_line: OnLine<'_>,
    ) -> Result<Committed> {
        if message.trim().is_empty() {
            return Err(Error::new(Kind::Invalid, "Write a short summary of the change first."));
        }
        let operation = self.operation();
        if operation.is_some() {
            if amend {
                return Err(Error::unsupported("Finish the merge first. The last commit can be changed after that."));
            }
            if picks.iter().any(|p| p.lines.is_some()) {
                return Err(Error::unsupported(
                    "A merge must be committed as a whole, so single lines cannot be left out.",
                ));
            }
        }
        for p in picks {
            if let Some(why) = p.file.unsupported {
                return Err(Error::unsupported(format!("\u{201c}{}\u{201d}: {why}", p.file.path)));
            }
        }
        let head = self.head()?;
        if amend && head.is_none() {
            return Err(Error::new(Kind::Invalid, "There is no commit to change yet."));
        }
        let head_tree = self.head_tree()?;
        let (_dir, index) = temp_index()?;
        let real = self.git_dir().join("index");
        if real.exists() {
            copy_index(&real, &index).map_err(|e| Error::io("The repo's index could not be read", &e))?;
        }

        // Files staged elsewhere stay out of this commit unless they are picked.
        let staged = self.staged(&index, &head_tree)?;
        if operation.is_none() {
            let back: IndexState = staged
                .iter()
                .map(|(p, s)| (p.clone(), if s.old.0 == 0 { vec![] } else { vec![(s.old.0, s.old.1.clone(), 0)] }))
                .collect();
            self.set_index(&index, &back)?;
        }

        self.put_into_index(&index, &picks.iter().collect::<Vec<_>>(), cancel)?;

        let tree = self.git().quiet(["write-tree"]).index(&index).checked()?.text();
        if tree == head_tree && !amend && operation.is_none() {
            return Err(Error::new(Kind::Invalid, "Nothing is chosen for this commit."));
        }

        // Something may be staged that is neither in the last commit nor in the
        // new one. Committing over it would lose it.
        let result = self.staged(&index, &head_tree)?;
        let picked: BTreeSet<&RepoPath> = picks.iter().map(|p| &p.file.path).collect();
        let lost = staged
            .iter()
            .any(|(p, s)| picked.contains(p) && s.new.0 != 0 && result.get(p).map_or(&s.old, |r| &r.new) != &s.new);
        let recovery = if lost {
            Some(self.save_recovery("Before a commit that replaced staged changes", &[], cache, cancel)?.0)
        } else {
            None
        };

        // The real index gets the picked files before the commit. If we crash
        // now they are merely staged. The other order could leave an index that
        // quietly undoes the commit.
        let before = self.index_state(&picked)?;
        let wanted = self.index_state_of(&index, &picked)?;
        self.set_index(&real, &wanted)?;
        crate::snapshot::crash_point();
        let mut args = vec!["commit", "--file=-"];
        if amend {
            args.extend(["--amend", "--allow-empty"]);
        }
        let done = self.git().user(args).index(&index).stdin(message.trim()).cancel(cancel).with_progress(on_line);
        crate::snapshot::crash_point();
        let commit = match done {
            Ok(_) => self.head()?.unwrap_or_default(),
            Err(e) => {
                // A cancel can arrive just after git finished.
                let now = self.head()?;
                if now == head {
                    self.set_index(&real, &before)?;
                    return Err(self.explain_commit(e));
                }
                now.unwrap_or_default()
            }
        };
        // Hooks may have changed what was committed.
        let mut names: BTreeSet<RepoPath> = picked.into_iter().cloned().collect();
        names.extend(self.staged_between(&head_tree, &format!("{commit}^{{tree}}"))?);
        let entries = self.tree_state(&commit, &names)?;
        self.set_index(&real, &entries)?;
        let _ = self.git().quiet(["update-index", "-q", "--refresh"]).output();
        Ok(Committed { commit, recovery })
    }

    /// Adds files, or single lines of them, to an index that is not the real one.
    pub(crate) fn put_into_index(&self, index: &Path, picks: &[&Pick<'_>], cancel: &Cancel) -> Result<()> {
        let (full, part): (Vec<&Pick<'_>>, Vec<&Pick<'_>>) = picks.iter().partition(|p| p.is_whole());
        // Deleted files first, so that a folder can take a file's place.
        let (gone, here): (Vec<_>, Vec<_>) = full.iter().map(|p| p.file).partition(|f| f.work_mode == 0);
        let list = nul_list(gone.iter().chain(&here).map(|f| &f.path));
        if !list.is_empty() {
            self.git()
                .quiet(["update-index", "--add", "--remove", "--replace", "-z", "--stdin"])
                .index(index)
                .stdin(list)
                .cancel(cancel)
                .checked()?;
        }
        let mut partial = IndexState::new();
        for p in &part {
            let Some((d, on)) = p.lines else { continue };
            let f = p.file;
            if on.len() != d.lines.len()
                || matches!(f.change, Change::Submodule | Change::Conflicted(_) | Change::TypeChanged)
            {
                return Err(Error::unsupported(format!(
                    "Single lines of \u{201c}{}\u{201d} cannot be chosen. Pick the whole file.",
                    f.path
                )));
            }
            if !p.has_any() {
                continue;
            }
            let base = if f.head_mode == 0 { Vec::new() } else { self.blob(&f.head_oid, crate::diff::HUGE)? };
            let content = with_selected(&base, d, |i| on[i])?;
            let oid = self.write_blob(&content)?;
            let mode = if f.head_mode != 0 { f.head_mode } else { new_mode(self, f)? };
            partial.insert(f.path.clone(), vec![(mode, oid, 0)]);
        }
        self.set_index(index, &partial)
    }

    fn explain_commit(&self, e: Error) -> Error {
        if !matches!(e.kind, Kind::Cancelled | Kind::IdentityMissing | Kind::DiskFull) {
            // Only asks where the hooks are. User mode, because quiet mode hides them.
            let hooks = self.git().user(["rev-parse", "--git-path", "hooks"]).output();
            let dir = match hooks {
                Ok(o) if o.ok() => self.root().join(o.text()),
                _ => self.common_dir().join("hooks"),
            };
            if ["pre-commit", "commit-msg", "prepare-commit-msg"].iter().any(|h| dir.join(h).exists()) {
                return Error::new(Kind::HookFailed, "A check that this repo runs before each commit said no. Its message is below. Your files are unchanged unless the check itself edited them.").with_details(e.details);
            }
        }
        e
    }

    pub(crate) fn write_blob(&self, content: &[u8]) -> Result<String> {
        Ok(self.git().quiet(["hash-object", "-w", "--stdin"]).stdin(content).checked()?.text())
    }

    /// What an index holds that differs from a tree.
    fn staged(&self, index: &Path, tree: &str) -> Result<BTreeMap<RepoPath, Staged>> {
        let out = self
            .git()
            .quiet([
                "diff-index",
                "--cached",
                "--raw",
                "--no-abbrev",
                "--no-renames",
                "--ignore-submodules=dirty",
                "-z",
                tree,
                "--",
            ])
            .index(index)
            .checked()?
            .stdout;
        let mut m = BTreeMap::new();
        let mut parts = out.split(|b| *b == 0);
        while let (Some(head), Some(path)) = (parts.next(), parts.next()) {
            let text = String::from_utf8_lossy(head);
            let w: Vec<&str> = text.trim_start_matches(':').split(' ').collect();
            if w.len() < 5 {
                continue;
            }
            let mode = |s: &str| u32::from_str_radix(s, 8).unwrap_or(0);
            m.insert(
                RepoPath::new(path),
                Staged { old: (mode(w[0]), w[2].to_owned()), new: (mode(w[1]), w[3].to_owned()) },
            );
        }
        Ok(m)
    }

    fn staged_between(&self, a: &str, b: &str) -> Result<Vec<RepoPath>> {
        let out = self.git().quiet(["diff-tree", "-r", "-z", "--name-only", "--no-renames", a, b]).checked()?.stdout;
        Ok(out.split(|b| *b == 0).filter(|p| !p.is_empty()).map(RepoPath::new).collect())
    }

    pub(crate) fn index_state(&self, paths: &BTreeSet<&RepoPath>) -> Result<IndexState> {
        self.index_state_of(&self.git_dir().join("index"), paths)
    }

    fn index_state_of(&self, index: &Path, paths: &BTreeSet<&RepoPath>) -> Result<IndexState> {
        let mut m: IndexState = paths.iter().map(|p| ((*p).clone(), Vec::new())).collect();
        for e in self.index_entries_of(Some(index))? {
            if let Some(v) = m.get_mut(&e.path) {
                v.push((e.mode, e.oid, e.stage));
            }
        }
        Ok(m)
    }

    fn tree_state(&self, commit: &str, paths: &BTreeSet<RepoPath>) -> Result<IndexState> {
        let tree = self.entries_of(commit)?;
        Ok(paths
            .iter()
            .map(|p| (p.clone(), tree.get(p).map(|e| (e.mode, e.oid.clone(), 0)).into_iter().collect()))
            .collect())
    }

    /// Makes an index hold exactly these entries for these paths.
    pub(crate) fn set_index(&self, index: &Path, state: &IndexState) -> Result<()> {
        if state.is_empty() {
            return Ok(());
        }
        let null = self.null_oid();
        let mut list = Vec::new();
        let mut add = |mode: u32, oid: &str, stage: u8, p: &RepoPath| {
            list.extend_from_slice(format!("{mode:o} {oid} {stage}\t").as_bytes());
            list.extend_from_slice(p.as_bytes());
            list.push(0);
        };
        // All removals first: a file may be replaced by a folder.
        for p in state.keys() {
            add(0, &null, 0, p);
        }
        for (p, entries) in state {
            for (mode, oid, stage) in entries {
                add(*mode, oid, *stage, p);
            }
        }
        for attempt in 0.. {
            let r = self.git().quiet(["update-index", "-z", "--index-info"]).index(index).stdin(list.clone()).checked();
            match r {
                Err(e) if e.kind == Kind::Locked && attempt < 20 => {
                    std::thread::sleep(std::time::Duration::from_millis(100))
                }
                r => return r.map(|_| ()),
            }
        }
        Ok(())
    }

    /// Takes the last commit back and keeps its changes in the files.
    /// Returns its message, to put back into the commit box.
    pub fn undo_last_commit(&self, cache: &IdCache, cancel: &Cancel) -> Result<(String, Point)> {
        if self.operation().is_some() {
            return Err(Error::unsupported("Finish or stop the merge first."));
        }
        let Some(head) = self.head()? else {
            return Err(Error::new(Kind::Invalid, "There is no commit to undo."));
        };
        let info = self.git().quiet(["show", "-s", "--format=%P%x00%B", &head]).checked()?.text();
        let (parents, message) = info.split_once('\0').unwrap_or(("", &info));
        if parents.contains(' ') {
            return Err(Error::unsupported(
                "The last commit is a merge. Headrail cannot take it back without losing that it was one. You can revert it in History instead.",
            ));
        }
        let (point, _) = self.save_recovery("Before undoing the last commit", &[], cache, cancel)?;
        if parents.is_empty() {
            self.git().user(["update-ref", "-d", "HEAD", &head]).checked()?;
        } else {
            self.git().user(["reset", "--soft", parents]).checked()?;
        }
        Ok((message.trim_end().to_owned(), point))
    }

    /// Who commits are signed with: name and email, if set.
    pub fn identity(&self) -> (Option<String>, Option<String>) {
        let o = self.git().quiet(["config", "-z", "--get-regexp", r"^user\.(name|email)$"]).output();
        let text = o.map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default();
        // The last one counts, and git knows an empty one as "not set".
        let get = |k: &str| {
            let v = text.split('\0').filter_map(|e| e.split_once('\n')).rfind(|(n, _)| *n == k);
            v.map(|(_, v)| v.to_owned()).filter(|v| !v.is_empty())
        };
        (get("user.name"), get("user.email"))
    }

    /// Saves name and email for all repos, or only for this one.
    pub fn set_identity(&self, name: &str, email: &str, everywhere: bool) -> Result<()> {
        let (name, email) = (name.trim(), email.trim());
        if name.is_empty() || !email.contains('@') {
            return Err(Error::new(Kind::Invalid, "Enter a name and an email address."));
        }
        let scope = if everywhere { "--global" } else { "--local" };
        self.git().quiet(["config", scope, "user.name", name]).checked()?;
        self.git().quiet(["config", scope, "user.email", email]).checked().map(|_| ())
    }
}

/// Copies an index and keeps its time. Git compares that time with each file to
/// notice edits made in the same clock tick, and a newer copy would hide them.
fn copy_index(from: &Path, to: &Path) -> std::io::Result<()> {
    let time = std::fs::metadata(from)?.modified()?;
    std::fs::copy(from, to)?;
    std::fs::OpenOptions::new().write(true).open(to)?.set_modified(time)
}

struct Staged {
    old: (u32, String),
    new: (u32, String),
}

fn new_mode(repo: &Repo, f: &FileChange) -> Result<u32> {
    if !f.untracked {
        return Ok(f.work_mode);
    }
    // Follow core.fileMode, which some file systems need.
    let s = crate::files::stat(repo.root(), &f.path)?
        .ok_or_else(|| Error::new(Kind::ChangedMeanwhile, format!("\u{201c}{}\u{201d} is no longer there.", f.path)))?;
    let trust = repo.git().quiet(["config", "--type=bool", "core.fileMode"]).output()?;
    Ok(if trust.text() == "false" && !s.is_symlink() { 0o100644 } else { s.git_mode() })
}
