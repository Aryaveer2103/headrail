//! Checkpoints and recovery points: a copy of every file, kept by git.
//!
//! A point is a commit under `refs/headrail/`, so `git gc` keeps it. Until
//! 0.1.0-alpha the app was called Perch and used `refs/perch/`. Those points
//! stay where they are and count like the others.
//!
//! Files are
//! stored exactly as they are on disk, without git's line-ending or other
//! conversions. Making one changes no branch, index or working file.
//!
//! Not saved: ignored files, the insides of submodules and nested repos, and
//! files that cannot be read. Points list what they could not save.

use crate::error::{Error, Kind, Result};
use crate::files::{self, Looker, Replacement, Stat};
use crate::git::Cancel;
use crate::object;
use crate::path::{RepoPath, nul_list};
use crate::repo::{Repo, hex};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::io::Read;
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PointKind {
    /// Made by the user, usually before an agent starts.
    Checkpoint,
    /// Made by Headrail before it does something risky.
    Recovery,
}

impl PointKind {
    fn folder(self) -> &'static str {
        match self {
            Self::Checkpoint => "checkpoint",
            Self::Recovery => "recovery",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Point {
    pub reference: String,
    pub commit: String,
    pub tree: String,
    pub title: String,
    pub meta: Meta,
}

impl Point {
    /// Saved by itself when an agent started.
    pub fn is_automatic(&self) -> bool {
        self.meta.kind == PointKind::Checkpoint && self.meta.agent.is_some()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Meta {
    pub kind: PointKind,
    /// Milliseconds since 1970.
    pub created: u64,
    pub branch: Option<String>,
    pub head: Option<String>,
    /// The agent that was about to start, when nobody pressed a button.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// What the user wants to have done in a copy of the repo, in their words.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<String>,
    /// The branch that was open when Headrail made a copy of the repo.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    /// The working folder, because worktrees share their refs.
    pub worktree: String,
    /// LFS files that were unchanged. The point holds git's small pointer and
    /// the content stays in the LFS store.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    lfs: Vec<String>,
    /// The permissions of files, because git only remembers if one can be run.
    #[serde(default)]
    modes: Modes,
    /// Files that only their owner may read, in points made before `modes`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    private: Vec<String>,
    /// What could not be saved.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub not_saved: Vec<String>,
    /// A commit whose folders 0 to 3 hold the index, when it had staged changes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub index: Option<String>,
}

/// Why a point was made, if there is more to say than its title.
#[derive(Debug, Default)]
pub(crate) struct About {
    pub agent: Option<String>,
    pub task: Option<String>,
    pub from: Option<String>,
}

impl Meta {
    /// Holds nothing yet.
    pub(crate) fn blank() -> Self {
        Self {
            kind: PointKind::Recovery,
            created: 0,
            branch: None,
            head: None,
            agent: None,
            task: None,
            from: None,
            worktree: String::new(),
            lfs: Vec::new(),
            modes: Modes::default(),
            private: Vec::new(),
            not_saved: Vec::new(),
            index: None,
        }
    }
}

/// Most files have the same permissions, so only the others are listed.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Modes {
    /// Of ordinary files, and of files that can be run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    usual: Option<[u32; 2]>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    others: BTreeMap<u32, Vec<String>>,
}

impl Modes {
    fn of<'a>(files: impl Iterator<Item = (&'a RepoPath, &'a Stat)> + Clone) -> Self {
        let files = files.filter(|(_, s)| s.is_file());
        let runs = |mode: u32| usize::from(mode & 0o100 != 0);
        let mut count = [BTreeMap::new(), BTreeMap::new()];
        for (_, s) in files.clone() {
            *count[runs(s.mode)].entry(s.permissions()).or_insert(0usize) += 1;
        }
        let most = |i: usize, or: u32| count[i].iter().max_by_key(|(_, n)| **n).map_or(or, |(mode, _)| *mode);
        let usual = [most(0, 0o644), most(1, 0o755)];
        let mut others: BTreeMap<u32, Vec<String>> = BTreeMap::new();
        for (p, s) in files.filter(|(_, s)| s.permissions() != usual[runs(s.mode)]) {
            others.entry(s.permissions()).or_default().push(encode(p));
        }
        Self { usual: Some(usual), others }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub mode: u32,
    pub oid: String,
}

pub type Entries = BTreeMap<RepoPath, Entry>;

/// The state of all files at one moment.
pub struct Scan {
    pub entries: Entries,
    pub stats: HashMap<RepoPath, Stat>,
    lfs: BTreeSet<RepoPath>,
    not_saved: Vec<RepoPath>,
    /// Files only looked at because the caller asked for them.
    extra: BTreeSet<RepoPath>,
}

/// Remembers file ids between scans. Holds one entry per file in the repo and
/// forgets files that are gone.
#[derive(Default)]
pub struct IdCache(Mutex<HashMap<RepoPath, (Stat, String)>>);

#[derive(Debug)]
pub struct Restored {
    /// The state from just before, to undo this.
    pub recovery: Point,
    pub written: usize,
    pub deleted: usize,
    /// Files that could not be restored, and why.
    pub skipped: Vec<(RepoPath, String)>,
}

fn now_ns() -> i128 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos() as i128)
}

fn encode(p: &RepoPath) -> String {
    match std::str::from_utf8(p.as_bytes()) {
        Ok(s) if !s.starts_with("hex:") => s.to_owned(),
        _ => format!("hex:{}", hex(p.as_bytes())),
    }
}

pub(crate) fn encode_path(p: &std::path::Path) -> String {
    encode(&RepoPath::new(p.as_os_str().as_bytes()))
}

pub(crate) fn decode(s: &str) -> RepoPath {
    match s.strip_prefix("hex:") {
        Some(h) => {
            let b: Vec<u8> =
                (0..h.len() / 2).filter_map(|i| u8::from_str_radix(h.get(i * 2..i * 2 + 2)?, 16).ok()).collect();
            RepoPath::new(&b)
        }
        None => RepoPath::from(s),
    }
}

/// Quotes a path for commands that read one path per line.
fn c_quote(p: &RepoPath) -> Vec<u8> {
    let mut v = vec![b'"'];
    for &b in p.as_bytes() {
        match b {
            b'"' | b'\\' => v.extend([b'\\', b]),
            0x20..=0x7e => v.push(b),
            _ => v.extend(format!("\\{b:03o}").bytes()),
        }
    }
    v.extend(b"\"\n");
    v
}

pub(crate) fn temp_index() -> Result<(tempfile::TempDir, PathBuf)> {
    let d = tempfile::Builder::new()
        .prefix("headrail-")
        .tempdir()
        .map_err(|e| Error::io("A temporary folder could not be made", &e))?;
    let p = d.path().join("index");
    Ok((d, p))
}

pub(crate) struct IndexEntry {
    pub mode: u32,
    pub oid: String,
    pub stage: u8,
    pub path: RepoPath,
}

impl Repo {
    pub(crate) fn index_entries(&self) -> Result<Vec<IndexEntry>> {
        self.index_entries_of(None)
    }

    pub(crate) fn index_entries_of(&self, index: Option<&std::path::Path>) -> Result<Vec<IndexEntry>> {
        let mut run = self.git().quiet(["ls-files", "-s", "-z"]);
        if let Some(i) = index {
            run = run.index(i);
        }
        let out = run.checked()?.stdout;
        let mut v = Vec::new();
        for rec in out.split(|b| *b == 0).filter(|r| !r.is_empty()) {
            let tab = rec.iter().position(|b| *b == b'\t');
            let parts: Vec<_> =
                tab.map(|t| rec[..t].split(|b| *b == b' ').map(String::from_utf8_lossy).collect()).unwrap_or_default();
            let [mode, oid, stage] = &parts[..] else {
                return Err(Error::new(Kind::Git, "Git gave a file list that Headrail does not understand."));
            };
            v.push(IndexEntry {
                mode: u32::from_str_radix(mode, 8).unwrap_or(0),
                oid: oid.clone().into_owned(),
                stage: stage.parse().unwrap_or(0),
                path: RepoPath::new(&rec[tab.unwrap_or(0) + 1..]),
            });
        }
        Ok(v)
    }

    /// Reads the exact state of every file that is not ignored, plus `extra`.
    pub fn scan(&self, cache: &IdCache, extra: &[RepoPath], cancel: &Cancel) -> Result<Scan> {
        let index = self.index_entries()?;
        let others = self.git().quiet(["ls-files", "-z", "-o", "--exclude-standard"]).cancel(cancel).checked()?.stdout;
        let mut in_index: HashMap<&RepoPath, &IndexEntry> = HashMap::new();
        let mut scan = Scan {
            entries: Entries::new(),
            stats: HashMap::new(),
            lfs: BTreeSet::new(),
            not_saved: Vec::new(),
            extra: BTreeSet::new(),
        };
        let mut paths: BTreeSet<RepoPath> = BTreeSet::new();
        for e in &index {
            if e.mode == 0o160000 {
                if e.stage == 0 {
                    scan.entries.insert(e.path.clone(), Entry { mode: e.mode, oid: e.oid.clone() });
                }
                scan.not_saved.push(e.path.clone());
            } else {
                paths.insert(e.path.clone());
                in_index.insert(&e.path, e);
            }
        }
        for p in others.split(|b| *b == 0).filter(|p| !p.is_empty()) {
            match p.strip_suffix(b"/") {
                Some(nested) => scan.not_saved.push(RepoPath::new(nested)),
                None => drop(paths.insert(RepoPath::new(p))),
            }
        }
        for p in extra {
            if !scan.entries.contains_key(p) && paths.insert(p.clone()) {
                scan.extra.insert(p.clone());
            }
        }

        let mut look = Looker::new(self.root());
        let mut work: Vec<(RepoPath, Stat)> = Vec::with_capacity(paths.len());
        for p in paths {
            match look.stat(&p)? {
                Some(s) if s.is_file() || s.is_symlink() => work.push((p, s)),
                _ => drop(scan.extra.remove(&p)),
            }
        }
        let known = std::mem::take(&mut *cache.0.lock().unwrap_or_else(|e| e.into_inner()));
        let next = AtomicUsize::new(0);
        let threads = std::thread::available_parallelism().map_or(2, |n| n.get()).clamp(1, 6);
        type Id = Option<(Stat, String, i128)>;
        let ids: Vec<Mutex<Id>> = work.iter().map(|_| Mutex::new(None)).collect();
        std::thread::scope(|s| {
            for _ in 0..threads.min(work.len() / 64 + 1) {
                s.spawn(|| {
                    loop {
                        let i = next.fetch_add(1, Ordering::Relaxed);
                        let Some((p, st)) = work.get(i) else { break };
                        if cancel.is_cancelled() {
                            break;
                        }
                        let id = match known.get(p) {
                            Some((old, oid)) if old == st => Some((*st, oid.clone(), i128::MIN)),
                            _ => self.id_on_disk(p, *st),
                        };
                        *ids[i].lock().unwrap_or_else(|e| e.into_inner()) = id;
                    }
                });
            }
        });
        if cancel.is_cancelled() {
            *cache.0.lock().unwrap_or_else(|e| e.into_inner()) = known;
            return Err(Error::cancelled());
        }
        drop(known);
        let mut fresh = HashMap::with_capacity(work.len());
        let mut differs = Vec::new();
        for ((p, _), id) in work.into_iter().zip(ids) {
            let Some((stat, oid, read_at)) = id.into_inner().unwrap_or_else(|e| e.into_inner()) else {
                scan.extra.remove(&p);
                scan.not_saved.push(p);
                continue;
            };
            // A write in the same clock tick would not show in the times, so
            // files touched just before we read them are read again next time.
            if read_at == i128::MIN || stat.latest() + 50_000_000 < read_at {
                fresh.insert(p.clone(), (stat, oid.clone()));
            }
            if stat.is_file() && in_index.get(&p).is_some_and(|e| e.oid != oid) {
                differs.push(p.clone());
            }
            scan.entries.insert(p.clone(), Entry { mode: stat.git_mode(), oid });
            scan.stats.insert(p, stat);
        }
        *cache.0.lock().unwrap_or_else(|e| e.into_inner()) = fresh;
        self.use_lfs_pointers(&mut scan, &in_index, &differs)?;
        Ok(scan)
    }

    fn id_on_disk(&self, p: &RepoPath, first: Stat) -> Option<(Stat, String, i128)> {
        let mut st = first;
        for _ in 0..5 {
            let at = now_ns();
            let oid = if st.is_symlink() {
                let t = fs::read_link(p.on_disk(self.root())).ok()?;
                Some(object::id(self.is_sha256(), "blob", t.as_os_str().as_bytes()))
            } else {
                let mut f = files::open_file(self.root(), p).ok()?;
                object::id_of_file(self.is_sha256(), &mut f, st.size).ok()
            };
            let after = files::stat(self.root(), p).ok()??;
            if after == st
                && let Some(oid) = oid
            {
                return Some((st, oid, at));
            }
            st = after;
        }
        None
    }

    /// Unchanged LFS files are kept as their pointer, so that a checkpoint
    /// does not copy gigabytes that the LFS store already has.
    fn use_lfs_pointers(
        &self,
        scan: &mut Scan,
        index: &HashMap<&RepoPath, &IndexEntry>,
        differs: &[RepoPath],
    ) -> Result<()> {
        let store = self.common_dir().join("lfs/objects");
        if differs.is_empty() || !store.is_dir() {
            return Ok(());
        }
        let out =
            self.git().quiet(["check-attr", "-z", "--stdin", "filter"]).stdin(nul_list(differs)).checked()?.stdout;
        let fields: Vec<&[u8]> = out.split(|b| *b == 0).collect();
        for f in fields.as_chunks::<3>().0.iter().filter(|f| f[2] == b"lfs") {
            let p = RepoPath::new(f[0]);
            let (Some(stat), Some(e)) = (scan.stats.get(&p), index.get(&p)) else {
                continue;
            };
            let Some(sum) = sha256_of(self, &p) else {
                continue;
            };
            let pointer = format!("version https://git-lfs.github.com/spec/v1\noid sha256:{sum}\nsize {}\n", stat.size);
            if object::id(self.is_sha256(), "blob", pointer.as_bytes()) == e.oid && lfs_object(&store, &sum).is_file() {
                if let Some(entry) = scan.entries.get_mut(&p) {
                    entry.oid.clone_from(&e.oid);
                }
                scan.lfs.insert(p);
            }
        }
        Ok(())
    }

    /// Saves the state of all files.
    pub fn save_point(&self, kind: PointKind, title: &str, cache: &IdCache, cancel: &Cancel) -> Result<Point> {
        let scan = self.scan(cache, &[], cancel)?;
        self.store(kind, title, About::default(), &scan, cancel)
    }

    /// Saves everything before a risky action. Fails if one of `touched`, the
    /// files that the action will change, could not be saved.
    pub fn save_recovery(
        &self,
        title: &str,
        touched: &[RepoPath],
        cache: &IdCache,
        cancel: &Cancel,
    ) -> Result<(Point, Scan)> {
        let wrap = |e: Error| match e.kind {
            Kind::Cancelled => e,
            _ => Error::new(
                Kind::RecoveryFailed,
                format!("Headrail could not save a recovery point, so it changed nothing. {e}"),
            )
            .with_details(e.details),
        };
        // An agent may be writing right now. Between two writes there is room.
        let mut tries = 0;
        let (scan, point) = loop {
            tries += 1;
            let scan = self.scan(cache, touched, cancel).map_err(wrap)?;
            self.all_saved(&scan, touched)?;
            match self.store(PointKind::Recovery, title, About::default(), &scan, cancel) {
                Ok(p) => break (scan, p),
                Err(e) if e.kind == Kind::ChangedMeanwhile && tries < 5 => {
                    std::thread::sleep(std::time::Duration::from_millis(20 * tries));
                }
                Err(e) => return Err(wrap(e)),
            }
        };
        self.prune_recovery(&point);
        Ok((point, scan))
    }

    fn all_saved(&self, scan: &Scan, touched: &[RepoPath]) -> Result<()> {
        if let Some(p) = touched.iter().find(|p| scan.not_saved.contains(p)) {
            return Err(Error::new(
                Kind::RecoveryFailed,
                format!("Headrail could not save a copy of \u{201c}{p}\u{201d}, so it changed nothing."),
            ));
        }
        Ok(())
    }

    pub(crate) fn store(
        &self,
        kind: PointKind,
        title: &str,
        about: About,
        scan: &Scan,
        cancel: &Cancel,
    ) -> Result<Point> {
        let index = self.index_entries()?;
        let have: BTreeSet<&str> = index.iter().map(|e| e.oid.as_str()).collect();
        let mut regular = Vec::new();
        for (p, e) in &scan.entries {
            if have.contains(e.oid.as_str()) || e.mode == 0o160000 {
                continue;
            }
            if e.mode == 0o120000 {
                let target = fs::read_link(p.on_disk(self.root()))
                    .map_err(|e| Error::io(&format!("\u{201c}{p}\u{201d} could not be read"), &e))?;
                let id = self
                    .git()
                    .quiet(["hash-object", "-w", "--stdin"])
                    .stdin(target.as_os_str().as_bytes())
                    .checked()?
                    .text();
                // An empty stdin cannot happen: symlink targets are never empty.
                if id != e.oid {
                    return Err(moved_on(p));
                }
            } else {
                regular.push((p, e));
            }
        }
        if !regular.is_empty() {
            let list: Vec<u8> = regular.iter().flat_map(|(p, _)| c_quote(p)).collect();
            let out = self
                .git()
                .quiet(["hash-object", "-w", "--no-filters", "--stdin-paths"])
                .stdin(list)
                .cancel(cancel)
                .checked()?
                .text();
            let mut ids = out.lines();
            for (p, e) in &regular {
                if ids.next() != Some(e.oid.as_str()) {
                    return Err(moved_on(p));
                }
            }
        }
        cancel.check()?;
        let head = self.head()?;
        let tree =
            self.write_tree(scan.entries.iter().map(|(p, e)| (e.mode, e.oid.as_str(), p.as_bytes().to_vec())))?;
        let staged = !self
            .git()
            .quiet(["diff-index", "--cached", "--quiet", "--ignore-submodules=dirty"])
            .arg(self.head_tree()?)
            .arg("--")
            .output()?
            .ok();
        let index_commit = if staged {
            let t =
                self.write_tree(index.iter().map(|e| {
                    (e.mode, e.oid.as_str(), [format!("{}/", e.stage).as_bytes(), e.path.as_bytes()].concat())
                }))?;
            Some(self.commit_tree(&t, &[], "Index saved by Headrail")?)
        } else {
            None
        };
        let created = (now_ns() / 1_000_000) as u64;
        let branch = self.git().quiet(["symbolic-ref", "--quiet", "--short", "HEAD"]).output()?;
        let meta = Meta {
            kind,
            created,
            branch: branch.ok().then(|| branch.text()),
            head: head.clone(),
            agent: about.agent,
            task: about.task,
            from: about.from,
            worktree: encode_path(self.root()),
            lfs: scan.lfs.iter().map(encode).collect(),
            modes: Modes::of(scan.entries.keys().filter_map(|p| Some((p, scan.stats.get(p)?)))),
            private: Vec::new(),
            not_saved: scan.not_saved.iter().map(encode).collect(),
            index: index_commit.clone(),
        };
        let title = title.lines().next().unwrap_or("").trim();
        let title = if title.is_empty() { "Saved point" } else { title };
        let json = serde_json::to_string(&meta).map_err(|e| Error::new(Kind::Io, e.to_string()))?;
        let parents: Vec<&str> = head.iter().chain(&index_commit).map(String::as_str).collect();
        let commit = self.commit_tree(&tree, &parents, &format!("{title}\n\nheadrail: {json}"))?;
        self.flush_to_disk()?;
        let reference = format!("refs/headrail/{}/{}-{}", kind.folder(), created, &commit[..8]);
        self.git().quiet(["update-ref", "--", &reference, &commit, &self.null_oid()]).checked()?;
        Ok(Point { reference, commit, tree, title: title.to_owned(), meta })
    }

    pub(crate) fn write_tree<'a>(&self, entries: impl Iterator<Item = (u32, &'a str, Vec<u8>)>) -> Result<String> {
        let (_dir, index) = temp_index()?;
        let mut list = Vec::new();
        for (mode, oid, path) in entries {
            list.extend_from_slice(format!("{mode:o} {oid} 0\t").as_bytes());
            list.extend_from_slice(&path);
            list.push(0);
        }
        if list.is_empty() {
            return Ok(self.git().quiet(["mktree"]).stdin(Vec::new()).checked()?.text());
        }
        self.git().quiet(["update-index", "-z", "--index-info"]).index(&index).stdin(list).checked()?;
        Ok(self.git().quiet(["write-tree"]).index(&index).checked()?.text())
    }

    pub(crate) fn commit_tree(&self, tree: &str, parents: &[&str], message: &str) -> Result<String> {
        let mut r = self.git().quiet(["commit-tree", tree]);
        for p in parents {
            r = r.args(["-p", p]);
        }
        for who in ["AUTHOR", "COMMITTER"] {
            r = r.env(format!("GIT_{who}_NAME"), "Headrail").env(format!("GIT_{who}_EMAIL"), "headrail@localhost");
        }
        Ok(r.args(["-F", "-"]).stdin(message).checked()?.text())
    }

    /// A recovery point must survive a power cut.
    fn flush_to_disk(&self) -> Result<()> {
        let d = fs::File::open(self.common_dir()).map_err(|e| Error::io("The repo could not be read", &e))?;
        // SAFETY: plain system call on an open descriptor.
        if unsafe { libc::syncfs(d.as_raw_fd()) } != 0 {
            return Err(Error::io("The disk did not accept the data", &std::io::Error::last_os_error()));
        }
        Ok(())
    }

    /// All points of this working folder, newest first.
    pub fn points(&self) -> Result<Vec<Point>> {
        let here = encode_path(self.root());
        let mut v = self.all_points()?;
        v.retain(|p| p.meta.worktree == here);
        Ok(v)
    }

    /// Also those of the other worktrees of this repo.
    pub(crate) fn all_points(&self) -> Result<Vec<Point>> {
        let out = self
            .git()
            .quiet([
                "for-each-ref",
                "--format=%(refname)%00%(objectname)%00%(tree)%00%(contents)%00",
                "refs/headrail/",
                "refs/perch/",
            ])
            .checked()?
            .stdout;
        let f: Vec<_> = out.split(|b| *b == 0).map(String::from_utf8_lossy).collect();
        let mut v: Vec<Point> = f
            .as_chunks::<4>()
            .0
            .iter()
            .filter_map(|c| {
                let (title, rest) = c[3].split_once('\n')?;
                let rest = rest.trim();
                let json = rest.strip_prefix("headrail: ").or_else(|| rest.strip_prefix("perch: "))?;
                let meta: Meta = serde_json::from_str(json).ok()?;
                Some(Point {
                    reference: c[0].trim_start().to_owned(),
                    commit: c[1].to_string(),
                    tree: c[2].to_string(),
                    title: title.to_owned(),
                    meta,
                })
            })
            .collect();
        v.sort_by(|a, b| (b.meta.created, &b.reference).cmp(&(a.meta.created, &a.reference)));
        Ok(v)
    }

    pub fn delete_point(&self, p: &Point) -> Result<()> {
        self.git().quiet(["update-ref", "-d", "--", &p.reference, &p.commit]).checked().map(|_| ())
    }

    /// Drops recovery points older than 60 days, but always keeps the last 20.
    /// Checkpoints made by the user are only ever deleted by the user.
    fn prune_recovery(&self, newest: &Point) {
        let old = newest.meta.created.saturating_sub(60 * 24 * 3600 * 1000);
        for p in self.points().unwrap_or_default().iter().filter(|p| p.meta.kind == PointKind::Recovery).skip(20) {
            if p.meta.created < old {
                let _ = self.delete_point(p);
            }
        }
    }

    pub fn entries_of(&self, tree: &str) -> Result<Entries> {
        let out = self.git().quiet(["ls-tree", "-r", "-z", tree]).checked()?.stdout;
        let mut m = Entries::new();
        for rec in out.split(|b| *b == 0).filter(|r| !r.is_empty()) {
            let Some(tab) = rec.iter().position(|b| *b == b'\t') else {
                continue;
            };
            let head = String::from_utf8_lossy(&rec[..tab]);
            let mut w = head.split(' ');
            let (Some(mode), _, Some(oid)) = (w.next(), w.next(), w.next()) else {
                continue;
            };
            m.insert(
                RepoPath::new(&rec[tab + 1..]),
                Entry { mode: u32::from_str_radix(mode, 8).unwrap_or(0), oid: oid.to_owned() },
            );
        }
        Ok(m)
    }

    /// Puts files back as they were at `point`: all of them, or only `paths`.
    /// The current state is saved first. Branches, commits and the index stay
    /// as they are, and so do ignored files.
    pub fn restore(
        &self,
        point: &Point,
        paths: Option<&[RepoPath]>,
        cache: &IdCache,
        cancel: &Cancel,
    ) -> Result<Restored> {
        let wanted = |p: &RepoPath| paths.is_none_or(|l| l.contains(p));
        let then = self.entries_of(&point.tree)?;
        // Files that are ignored now can still be in the way, so save them too.
        let targets: Vec<RepoPath> =
            then.iter().filter(|(p, e)| wanted(p) && e.mode != 0o160000).map(|(p, _)| p.clone()).collect();
        let title = match paths {
            None => format!("Before going back to \u{201c}{}\u{201d}", point.title),
            Some([one]) => format!("Before restoring {}", one.file_name()),
            Some(l) => format!("Before restoring {} files", l.len()),
        };
        let (recovery, now) = self.save_recovery(&title, &targets, cache, cancel)?;
        let mut done = Restored { recovery, written: 0, deleted: 0, skipped: Vec::new() };

        let writes: Vec<(&RepoPath, &Entry)> =
            then.iter().filter(|(p, e)| wanted(p) && e.mode != 0o160000 && now.entries.get(*p) != Some(*e)).collect();
        let deletes: Vec<&RepoPath> = now
            .entries
            .iter()
            .filter(|(p, e)| wanted(p) && e.mode != 0o160000 && !then.contains_key(*p) && !now.extra.contains(*p))
            .map(|(p, _)| p)
            .collect();
        let under = |a: &RepoPath, b: &RepoPath| {
            a.as_bytes().strip_prefix(b.as_bytes()).is_some_and(|r| r.first() == Some(&b'/'))
        };
        let write_set: BTreeSet<&RepoPath> = writes.iter().map(|(p, _)| *p).collect();
        let in_the_way = |d: &RepoPath| {
            write_set.range(RepoPath::new(&[d.as_bytes(), b"/"].concat())..).next().is_some_and(|w| under(w, d))
                || d.as_bytes()
                    .iter()
                    .enumerate()
                    .any(|(i, b)| *b == b'/' && write_set.contains(&RepoPath::new(&d.as_bytes()[..i])))
        };
        let (first, last): (Vec<_>, Vec<_>) = deletes.into_iter().partition(|d| in_the_way(d));
        for p in first {
            cancel.check()?;
            files::remove(self.root(), p, now.stats.get(p))?;
            crash_point();
            done.deleted += 1;
        }
        self.write_files(&writes, &point.meta, &now, &mut done, cancel)?;
        // Files that the restored ignore rules hide existed before the
        // checkpoint, or do not matter to it. Leave them.
        let last: Vec<RepoPath> = last.into_iter().cloned().collect();
        let keep: BTreeSet<RepoPath> = self.ignored(&last)?.into_iter().collect();
        for p in last.iter().filter(|p| !keep.contains(*p)) {
            cancel.check()?;
            files::remove(self.root(), p, now.stats.get(p))?;
            crash_point();
            done.deleted += 1;
        }
        Ok(done)
    }

    fn write_files(
        &self,
        writes: &[(&RepoPath, &Entry)],
        meta: &Meta,
        now: &Scan,
        done: &mut Restored,
        cancel: &Cancel,
    ) -> Result<()> {
        let lfs: BTreeSet<RepoPath> = meta.lfs.iter().map(|s| decode(s)).collect();
        let private: BTreeSet<RepoPath> = meta.private.iter().map(|s| decode(s)).collect();
        let others: HashMap<RepoPath, u32> =
            meta.modes.others.iter().flat_map(|(mode, l)| l.iter().map(|p| (decode(p), *mode & 0o777))).collect();
        let replace = |p: &RepoPath, e: &Entry| -> Result<Replacement> {
            let r = Replacement::new(self.root(), p, e.mode)?;
            let runs = e.mode == 0o100755;
            let mode = if private.contains(p) {
                Some(if runs { 0o700 } else { 0o600 })
            } else {
                others.get(p).copied().or(meta.modes.usual.map(|u| u[usize::from(runs)] & 0o777))
            };
            if let Some(mode) = mode.filter(|_| e.mode != 0o120000) {
                r.set_permissions(mode)?;
            }
            Ok(r)
        };
        let (large, plain): (Vec<_>, Vec<_>) = writes.iter().partition(|(p, _)| lfs.contains(*p));
        for (p, e) in large {
            let pointer = String::from_utf8_lossy(&self.blob(&e.oid, 4096)?).into_owned();
            let sum = pointer.lines().find_map(|l| l.strip_prefix("oid sha256:")).unwrap_or("");
            let src = lfs_object(&self.common_dir().join("lfs/objects"), sum);
            let Ok(mut f) = fs::File::open(&src) else {
                done.skipped.push((
                    (*p).clone(),
                    "Its content is no longer in the LFS store. Run \u{201c}git lfs pull\u{201d} to get it.".into(),
                ));
                continue;
            };
            let mut r = replace(p, e)?;
            let mut buf = vec![0u8; 128 * 1024];
            loop {
                match f.read(&mut buf).map_err(|e| Error::io("The LFS store could not be read", &e))? {
                    0 => break,
                    n => r.write(&buf[..n])?,
                }
            }
            r.finish(now.stats.get(p))?;
            done.written += 1;
        }
        if plain.is_empty() {
            return Ok(());
        }
        // One git process sends all contents one after another.
        let list: String = plain.iter().map(|(_, e)| format!("{}\n", e.oid)).collect();
        let mut header = Vec::new();
        let mut left: Option<u64> = None;
        let mut current: Option<Replacement> = None;
        let mut link = Vec::new();
        let mut at = 0usize;
        let mut problem: Option<Error> = None;
        let root = self.root();
        let mut feed = |mut b: &[u8]| -> Result<()> {
            while !b.is_empty() {
                match left {
                    None => {
                        let nl = b.iter().position(|c| *c == b'\n');
                        header.extend_from_slice(&b[..nl.unwrap_or(b.len())]);
                        let Some(nl) = nl else { return Ok(()) };
                        b = &b[nl + 1..];
                        let text = String::from_utf8_lossy(&header).into_owned();
                        header.clear();
                        let size = text.split(' ').nth(2).and_then(|s| s.parse().ok());
                        left = Some(size.ok_or_else(|| {
                            Error::new(Kind::Git, "A saved file is missing from the repo.").with_details(text.clone())
                        })?);
                        let (p, e) = plain[at];
                        match replace(p, e) {
                            Ok(r) => current = Some(r),
                            Err(e) if e.kind == Kind::DiskFull => return Err(e),
                            Err(e) => done.skipped.push(((*p).clone(), e.message)),
                        }
                    }
                    Some(0) => {
                        // The line break after the content.
                        b = &b[1..];
                        left = None;
                        let (p, e) = plain[at];
                        at += 1;
                        if let Some(r) = current.take() {
                            let saved = now.stats.get(p);
                            let target = p.on_disk(root);
                            if fs::symlink_metadata(&target).is_ok_and(|m| m.is_dir()) {
                                done.skipped
                                    .push(((*p).clone(), "A folder with ignored files is in its place.".into()));
                            } else {
                                if e.mode == 0o120000 {
                                    r.finish_symlink(&link, saved)?
                                } else {
                                    r.finish(saved)?
                                }
                                crash_point();
                                done.written += 1;
                            }
                        }
                        link.clear();
                        cancel.check()?;
                    }
                    Some(n) => {
                        let take = (b.len() as u64).min(n) as usize;
                        if plain[at].1.mode == 0o120000 {
                            link.extend_from_slice(&b[..take]);
                        } else if let Some(r) = &mut current {
                            r.write(&b[..take])?;
                        }
                        b = &b[take..];
                        left = Some(n - take as u64);
                    }
                }
            }
            Ok(())
        };
        self.git().quiet(["cat-file", "--batch"]).stdin(list).stream(&mut |b| match feed(b) {
            Ok(()) => true,
            Err(e) => {
                problem = Some(e);
                false
            }
        })?;
        match problem {
            Some(e) => Err(e),
            None if at < plain.len() => Err(Error::new(
                Kind::Git,
                "Git stopped before all files were restored. Your recovery point has everything from before.",
            )),
            None => Ok(()),
        }
    }
}

fn moved_on(p: &RepoPath) -> Error {
    Error::new(
        Kind::ChangedMeanwhile,
        format!("\u{201c}{p}\u{201d} changed while it was being saved. Wait a moment and try again."),
    )
}

fn lfs_object(store: &std::path::Path, sum: &str) -> PathBuf {
    if sum.len() != 64 || !sum.bytes().all(|b| b.is_ascii_hexdigit()) {
        return store.join("none");
    }
    store.join(&sum[..2]).join(&sum[2..4]).join(sum)
}

fn sha256_of(repo: &Repo, p: &RepoPath) -> Option<String> {
    let mut f = files::open_file(repo.root(), p).ok()?;
    let mut h = Sha256::new();
    std::io::copy(&mut f, &mut h).ok()?;
    Some(hex(&h.finalize()))
}

/// Lets tests stop the whole process after a number of file changes, to prove
/// that a crash halfway loses nothing. Does nothing in release builds.
pub(crate) fn crash_point() {
    #[cfg(debug_assertions)]
    {
        static LEFT: std::sync::OnceLock<Option<AtomicUsize>> = std::sync::OnceLock::new();
        let left =
            LEFT.get_or_init(|| std::env::var("HEADRAIL_TEST_CRASH_AFTER").ok()?.parse().ok().map(AtomicUsize::new));
        if let Some(n) = left
            && n.fetch_sub(1, Ordering::SeqCst) == 1
        {
            // As sudden as a power cut, and the desktop does not report it as a crash.
            // SAFETY: raise only sends a signal to this process.
            unsafe { libc::raise(libc::SIGKILL) };
        }
    }
}
