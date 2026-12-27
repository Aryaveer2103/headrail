//! Review mode: what changed since a checkpoint, what was already read, and
//! what deserves a closer look. It works the same for any agent or none.

use crate::diff::{self, Content, Diff, TextDiff};
use crate::error::{Error, Result};
use crate::files;
use crate::git::Cancel;
use crate::path::RepoPath;
use crate::repo::{Repo, hex};
use crate::snapshot::{Entry, IdCache, Point, Scan};
use crate::status::{Change, FileChange};
use crate::warnings::{self, Warning};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReviewFile {
    pub path: RepoPath,
    pub change: Change,
    pub(crate) source: Source,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Source {
    /// Compared with a checkpoint, byte for byte.
    Point { old: Option<Entry>, new: Option<Entry> },
    /// Compared with the last commit.
    Commit(FileChange),
}

/// What the list needs to know about a file, without its content.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Summary {
    pub added: usize,
    pub deleted: usize,
    pub warnings: Vec<Warning>,
    /// One mark for each block, in order, or a single one for the whole file.
    pub blocks: Vec<String>,
}

/// Remembers summaries of files that did not change. Holds only the files of
/// the last call.
#[derive(Default)]
pub struct SummaryCache(HashMap<RepoPath, (String, Summary)>);

impl SummaryCache {
    pub fn len(&self) -> usize {
        self.0.len()
    }
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// Text up to this size is read for summaries.
const SUMMARY_LIMIT: usize = 2 * 1024 * 1024;

impl ReviewFile {
    pub fn from_status(f: &FileChange) -> Self {
        Self { path: f.path.clone(), change: f.change, source: Source::Commit(f.clone()) }
    }

    pub fn status(&self) -> Option<&FileChange> {
        match &self.source {
            Source::Commit(f) => Some(f),
            Source::Point { .. } => None,
        }
    }

    /// Different whenever the content or its base is different.
    fn signature(&self, root: &Path) -> String {
        match &self.source {
            Source::Point { old, new } => format!("{old:?}{new:?}"),
            Source::Commit(f) => format!("{f:?}{:?}", files::stat(root, &self.path)),
        }
    }
}

fn mark(parts: &[&[u8]]) -> String {
    let mut h = Sha256::new();
    for p in parts {
        h.update((p.len() as u64).to_le_bytes());
        h.update(p);
    }
    hex(&h.finalize())[..24].to_owned()
}

/// Marks for the blocks of a diff. A mark depends on the content of the block
/// and not on its place, so edits elsewhere in the file keep it.
pub fn block_marks(d: &Diff) -> Vec<String> {
    let mode = format!("{:o} {:o}", d.old_mode, d.new_mode);
    let Content::Text(t) = &d.content else {
        return vec![mark(&[b"file", mode.as_bytes(), format!("{:?}", d.content).as_bytes()])];
    };
    let mut v: Vec<String> = t.hunks.iter().map(|h| block_mark(t, h.lines.clone())).collect();
    // Equal blocks get their number and their count, so that reading one of two
    // never marks a third one that appears later.
    let mut count: HashMap<String, usize> = HashMap::new();
    v.iter().for_each(|m| *count.entry(m.clone()).or_default() += 1);
    let mut seen: HashMap<String, usize> = HashMap::new();
    for m in &mut v {
        let all = count[m.as_str()];
        if all > 1 {
            let n = seen.entry(m.clone()).or_default();
            *n += 1;
            *m = mark(&[m.as_bytes(), format!("{n} of {all}").as_bytes()]);
        }
    }
    if d.mode_changed() {
        v.push(mark(&[b"mode", mode.as_bytes()]));
    }
    v
}

fn block_mark(t: &TextDiff, lines: std::ops::Range<usize>) -> String {
    let mut buf = Vec::new();
    for i in lines {
        buf.push(match t.lines[i].kind {
            diff::LineKind::Context => b' ',
            diff::LineKind::Add => b'+',
            diff::LineKind::Delete => b'-',
        });
        buf.push(u8::from(t.lines[i].no_eol));
        buf.extend_from_slice(t.bytes(i));
        buf.push(b'\n');
    }
    mark(&[&buf])
}

impl Repo {
    /// Everything that is different from a checkpoint, also after new commits
    /// or on another branch.
    pub fn changed_since(&self, point: &Point, cache: &IdCache, cancel: &Cancel) -> Result<Vec<ReviewFile>> {
        Ok(self.changed_since_with(point, cache, cancel)?.0)
    }

    pub(crate) fn changed_since_with(
        &self,
        point: &Point,
        cache: &IdCache,
        cancel: &Cancel,
    ) -> Result<(Vec<ReviewFile>, Scan)> {
        let then = self.entries_of(&point.tree)?;
        // Files from the checkpoint count even if they are ignored by now.
        let known: Vec<RepoPath> = then.iter().filter(|(_, e)| e.mode != 0o160000).map(|(p, _)| p.clone()).collect();
        let now = self.scan(cache, &known, cancel)?;
        let mut v = Vec::new();
        for (p, new) in &now.entries {
            let old = then.get(p);
            if old == Some(new) || !p.is_safe() {
                continue;
            }
            let change = match old {
                _ if new.mode == 0o160000 => Change::Submodule,
                None => Change::New,
                Some(o) if o.mode & 0o170000 != new.mode & 0o170000 => Change::TypeChanged,
                Some(_) => Change::Modified,
            };
            v.push(ReviewFile {
                path: p.clone(),
                change,
                source: Source::Point { old: old.cloned(), new: Some(new.clone()) },
            });
        }
        for (p, old) in &then {
            if !now.entries.contains_key(p) {
                v.push(ReviewFile {
                    path: p.clone(),
                    change: Change::Deleted,
                    source: Source::Point { old: Some(old.clone()), new: None },
                });
            }
        }
        v.sort_by(|a, b| a.path.cmp(&b.path));
        Ok((v, now))
    }

    pub fn review_diff(&self, f: &ReviewFile, limit: usize, cancel: &Cancel) -> Result<Diff> {
        self.review_diff_with(f, limit, diff::CONTEXT, cancel)
    }

    /// The same with more or fewer unchanged lines around each change.
    pub(crate) fn review_diff_with(&self, f: &ReviewFile, limit: usize, context: u32, cancel: &Cancel) -> Result<Diff> {
        let (old, new) = match &f.source {
            Source::Commit(c) => return self.diff_file(c, limit, cancel),
            Source::Point { old, new } => (old, new),
        };
        let mut d = Diff {
            old_mode: old.as_ref().map_or(0, |e| e.mode),
            new_mode: new.as_ref().map_or(0, |e| e.mode),
            content: Content::TooLarge,
        };
        if d.old_mode == 0o160000 || d.new_mode == 0o160000 {
            let id = |e: &Option<Entry>| e.as_ref().map(|e| e.oid.clone()).unwrap_or_default();
            d.content = Content::Submodule { old: id(old), new: id(new) };
            return Ok(d);
        }
        let before = match old {
            None => Vec::new(),
            Some(e) => match self.blob(&e.oid, limit) {
                Ok(b) => b,
                Err(e) if e.kind == crate::Kind::Unsupported => return Ok(d),
                Err(e) => return Err(e),
            },
        };
        let after = match new {
            None => Vec::new(),
            Some(e) => {
                let at = |r: std::io::Result<Vec<u8>>| {
                    r.map_err(|e| Error::io(&format!("\u{201c}{}\u{201d} could not be read", f.path), &e))
                };
                if e.mode == 0o120000 {
                    use std::os::unix::ffi::OsStringExt;
                    at(std::fs::read_link(f.path.on_disk(self.root())).map(|t| t.into_os_string().into_vec()))?
                } else {
                    let mut b = Vec::new();
                    at(files::open_file(self.root(), &f.path)
                        .and_then(|h| h.take(limit as u64 + 1).read_to_end(&mut b))
                        .map(|_| b))?
                }
            }
        };
        cancel.check()?;
        if after.len() <= limit {
            d.content = diff::compare_with(&before, &after, context);
        }
        Ok(d)
    }

    /// Counts, warnings and marks for each file, reading only what changed.
    pub fn summaries(&self, list: &[ReviewFile], cache: &mut SummaryCache, cancel: &Cancel) -> Result<Vec<Summary>> {
        let threads = std::thread::available_parallelism().map_or(2, |n| n.get()).clamp(1, 6).min(list.len());
        let (next, known) = (AtomicUsize::new(0), &cache.0);
        let work = || {
            let mut done = Vec::new();
            while !cancel.is_cancelled()
                && let Some(f) = list.get(next.fetch_add(1, Ordering::Relaxed))
            {
                let sig = f.signature(self.root());
                if known.get(&f.path).is_none_or(|(same, _)| *same != sig) {
                    match self.summary(f, &sig, cancel) {
                        Ok(s) => done.push((f.path.clone(), (sig, s))),
                        Err(e) => return (done, Some(e)),
                    }
                }
            }
            (done, None)
        };
        let parts: Vec<_> = std::thread::scope(|s| {
            let all: Vec<_> = (0..threads).map(|_| s.spawn(work)).collect();
            all.into_iter().map(|t| t.join().unwrap_or_else(|p| std::panic::resume_unwind(p))).collect()
        });
        // What is done stays known, also when it was stopped. While an agent writes all
        // the time, a long list would never get to its end otherwise.
        let mut failed = None;
        for (done, e) in parts {
            cache.0.extend(done);
            failed = failed.or(e);
        }
        if let Some(e) = failed {
            return Err(e);
        }
        cancel.check()?;
        let now: HashSet<&RepoPath> = list.iter().map(|f| &f.path).collect();
        cache.0.retain(|p, _| now.contains(p));
        Ok(list.iter().filter_map(|f| cache.0.get(&f.path).map(|(_, s)| s.clone())).collect())
    }

    fn summary(&self, f: &ReviewFile, sig: &str, cancel: &Cancel) -> Result<Summary> {
        let whole =
            |warnings| Summary { added: 0, deleted: 0, warnings, blocks: vec![mark(&[b"whole", sig.as_bytes()])] };
        let d = match self.review_diff(f, SUMMARY_LIMIT, cancel) {
            Ok(d) => d,
            Err(e) if e.kind == crate::Kind::Cancelled => return Err(e),
            // For example a nested repo, or a file that vanished just now.
            Err(_) => return Ok(whole(warnings::check(&f.path, f.change, None))),
        };
        if !matches!(d.content, Content::Text(_)) {
            let w = warnings::check(&f.path, f.change, Some(&d));
            // The content is not in the diff, so the mark must cover it.
            return Ok(whole(w));
        }
        let t = d.text();
        Ok(Summary {
            added: t.map_or(0, TextDiff::added),
            deleted: t.map_or(0, TextDiff::deleted),
            warnings: warnings::check(&f.path, f.change, Some(&d)),
            blocks: block_marks(&d),
        })
    }
}

/// Which blocks the user has read. Kept in a small file outside the repo.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Reviewed {
    file: PathBuf,
    marks: BTreeMap<String, BTreeSet<String>>,
}

#[derive(Serialize, Deserialize)]
struct Saved {
    version: u32,
    files: BTreeMap<String, BTreeSet<String>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Progress {
    None,
    Some,
    All,
}

fn key(p: &RepoPath) -> String {
    hex(p.as_bytes())
}

/// Marks that nobody touched for longer than checkpoints live.
fn forget_old(dir: &Path) {
    let old = std::time::Duration::from_secs(90 * 24 * 3600);
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let age = e.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok());
        if age.is_some_and(|a| a > old) && e.path().extension().is_some_and(|x| x == "json") {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

impl Reviewed {
    /// Loads the marks for a repo compared with `base`, a commit or a word.
    /// Each base has its own marks, so looking at another one loses nothing.
    /// A damaged file counts as nothing reviewed.
    pub fn load(state_dir: &Path, repo: &Repo, base: &str) -> Self {
        let dir = state_dir.join("reviewed");
        forget_old(&dir);
        let base = &mark(&[base.as_bytes()])[..12];
        let file = dir.join(format!("{}-{base}.json", repo.id()));
        let marks = std::fs::read(&file)
            .ok()
            .and_then(|b| serde_json::from_slice::<Saved>(&b).ok())
            .filter(|s| s.version == 1)
            .map(|s| s.files)
            .unwrap_or_default();
        Self { file, marks }
    }

    pub fn save(&self) -> Result<()> {
        let err = |e: std::io::Error| Error::io("The review progress could not be saved", &e);
        let dir = self.file.parent().expect("the path has a folder");
        std::fs::create_dir_all(dir).map_err(err)?;
        let mut t = tempfile::NamedTempFile::new_in(dir).map_err(err)?;
        let json = serde_json::to_vec(&Saved { version: 1, files: self.marks.clone() }).map_err(|e| err(e.into()))?;
        t.write_all(&json).map_err(err)?;
        t.persist(&self.file).map_err(|e| err(e.error))?;
        Ok(())
    }

    pub fn is_reviewed(&self, p: &RepoPath, block: &str) -> bool {
        self.marks.get(&key(p)).is_some_and(|m| m.contains(block))
    }

    pub fn progress(&self, p: &RepoPath, blocks: &[String]) -> Progress {
        match blocks.iter().filter(|b| self.is_reviewed(p, b)).count() {
            0 => Progress::None,
            n if n == blocks.len() => Progress::All,
            _ => Progress::Some,
        }
    }

    pub fn set(&mut self, p: &RepoPath, blocks: &[String], on: bool) {
        let m = self.marks.entry(key(p)).or_default();
        for b in blocks {
            if on {
                m.insert(b.clone());
            } else {
                m.remove(b);
            }
        }
        if m.is_empty() {
            self.marks.remove(&key(p));
        }
    }

    /// Forgets marks of blocks that no longer exist. So a block that changes
    /// and later changes back must be read again. Returns whether any went.
    pub fn keep_only(&mut self, current: &[(&RepoPath, &[String])]) -> bool {
        let now: HashMap<String, &[String]> = current.iter().map(|(p, b)| (key(p), *b)).collect();
        let before: usize = self.marks.values().map(BTreeSet::len).sum();
        self.marks.retain(|p, m| {
            m.retain(|b| now.get(p).is_some_and(|l| l.contains(b)));
            !m.is_empty()
        });
        before != self.marks.values().map(BTreeSet::len).sum::<usize>()
    }
}
