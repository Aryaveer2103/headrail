//! Diffs, and exact file contents built from a choice of lines.

use crate::error::{Error, Kind, Result};
use crate::git::{Cancel, Run};
use crate::path::RepoPath;
use crate::repo::Repo;
use crate::status::{Change, FileChange};
use imara_diff::intern::InternedInput;
use imara_diff::{Algorithm, Sink};
use std::ops::Range;

/// Diffs with more output than this are not shown until asked for.
pub const LARGE: usize = 8 * 1024 * 1024;
/// And above this, never.
pub const HUGE: usize = 128 * 1024 * 1024;
pub(crate) const CONTEXT: u32 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LineKind {
    Context,
    Add,
    Delete,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Line {
    pub kind: LineKind,
    /// The file ends here without a line break.
    pub no_eol: bool,
    start: u32,
    len: u32,
    /// Line numbers start at 1. Zero means the line is not on that side.
    pub old: u32,
    pub new: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hunk {
    pub old_start: u32,
    pub old_count: u32,
    pub new_start: u32,
    pub new_count: u32,
    pub lines: Range<usize>,
    heading: Range<u32>,
}

impl Hunk {
    /// As git writes it: `@@ -5,6 +5,8 @@`.
    pub fn place(&self) -> String {
        format!("@@ -{},{} +{},{} @@", self.old_start, self.old_count, self.new_start, self.new_count)
    }
}

/// Lines point into one buffer, so file contents are held once.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TextDiff {
    buf: Vec<u8>,
    pub lines: Vec<Line>,
    pub hunks: Vec<Hunk>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Content {
    Text(TextDiff),
    Binary,
    Submodule {
        old: String,
        new: String,
    },
    TooLarge,
    /// No visible difference, for example only the permissions changed.
    Same,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diff {
    pub old_mode: u32,
    pub new_mode: u32,
    pub content: Content,
}

impl Diff {
    pub fn text(&self) -> Option<&TextDiff> {
        match &self.content {
            Content::Text(t) => Some(t),
            _ => None,
        }
    }
    pub fn mode_changed(&self) -> bool {
        self.old_mode != 0 && self.new_mode != 0 && self.old_mode != self.new_mode
    }
}

impl TextDiff {
    /// The line without its line break. A `\r` is kept.
    pub fn bytes(&self, line: usize) -> &[u8] {
        let l = &self.lines[line];
        &self.buf[l.start as usize..(l.start + l.len) as usize]
    }
    pub fn heading(&self, hunk: usize) -> &[u8] {
        let h = &self.hunks[hunk].heading;
        &self.buf[h.start as usize..h.end as usize]
    }
    pub fn added(&self) -> usize {
        self.lines.iter().filter(|l| l.kind == LineKind::Add).count()
    }
    pub fn deleted(&self) -> usize {
        self.lines.iter().filter(|l| l.kind == LineKind::Delete).count()
    }
    pub fn hunk_of(&self, line: usize) -> usize {
        self.hunks.partition_point(|h| h.lines.end <= line)
    }
}

/// Reads the output of `git diff --patch` for one file.
pub fn parse_patch(out: Vec<u8>) -> Result<Diff> {
    let mut d = Diff { old_mode: 0, new_mode: 0, content: Content::Same };
    let mut t = TextDiff::default();
    let mut binary = false;
    let (mut old, mut new) = (0u32, 0u32);
    let (mut old_left, mut new_left) = (0u32, 0u32);
    let mut pos = 0usize;
    let bad = || Error::new(Kind::Git, "Git gave a diff that Headrail does not understand.");
    if out.len() > u32::MAX as usize {
        return Ok(Diff { content: Content::TooLarge, ..d });
    }
    while pos < out.len() {
        let end = out[pos..].iter().position(|b| *b == b'\n').map_or(out.len(), |i| pos + i);
        let line = &out[pos..end];
        if old_left > 0 || new_left > 0 {
            let kind = match line.first() {
                Some(b'+') => LineKind::Add,
                Some(b'-') => LineKind::Delete,
                Some(b' ') => LineKind::Context,
                Some(b'\\') => {
                    t.lines.last_mut().ok_or_else(bad)?.no_eol = true;
                    pos = end + 1;
                    continue;
                }
                _ => return Err(bad()),
            };
            let (o, n) = (kind != LineKind::Add, kind != LineKind::Delete);
            t.lines.push(Line {
                kind,
                no_eol: false,
                start: pos as u32 + 1,
                len: (end - pos - 1) as u32,
                old: if o { old } else { 0 },
                new: if n { new } else { 0 },
            });
            if o {
                old += 1;
                old_left = old_left.checked_sub(1).ok_or_else(bad)?;
            }
            if n {
                new += 1;
                new_left = new_left.checked_sub(1).ok_or_else(bad)?;
            }
            t.hunks.last_mut().ok_or_else(bad)?.lines.end = t.lines.len();
        } else if line.starts_with(b"\\") {
            if let Some(l) = t.lines.last_mut() {
                l.no_eol = true;
            }
        } else if line.starts_with(b"@@ -") {
            let text = String::from_utf8_lossy(line);
            let mut words = text[4..].split(' ');
            let range = |w: Option<&str>| -> Option<(u32, u32)> {
                let w = w?.trim_start_matches('+');
                match w.split_once(',') {
                    Some((a, b)) => Some((a.parse().ok()?, b.parse().ok()?)),
                    None => Some((w.parse().ok()?, 1)),
                }
            };
            let (os, oc) = range(words.next()).ok_or_else(bad)?;
            let (ns, nc) = range(words.next()).ok_or_else(bad)?;
            let close = line[4..].windows(2).position(|w| w == b"@@").ok_or_else(bad)? + 6;
            let head = (pos + (close + 1).min(line.len())) as u32..end as u32;
            (old, new, old_left, new_left) = (os, ns, oc, nc);
            let at = t.lines.len();
            t.hunks.push(Hunk {
                old_start: os,
                old_count: oc,
                new_start: ns,
                new_count: nc,
                lines: at..at,
                heading: head,
            });
        } else if t.hunks.is_empty() {
            let mode = |l: &[u8]| {
                l.rsplit(|b| *b == b' ')
                    .next()
                    .and_then(|m| std::str::from_utf8(m).ok())
                    .and_then(|m| u32::from_str_radix(m, 8).ok())
                    .unwrap_or(0)
            };
            if line.starts_with(b"old mode ") || line.starts_with(b"deleted file mode ") {
                d.old_mode = mode(line);
            } else if line.starts_with(b"new mode ") || line.starts_with(b"new file mode ") {
                d.new_mode = mode(line);
            } else if line.starts_with(b"index ") && line.iter().filter(|b| **b == b' ').count() == 2 {
                d.old_mode = mode(line);
                d.new_mode = d.old_mode;
            } else if line.starts_with(b"Binary files ") || line.starts_with(b"GIT binary patch") {
                binary = true;
            }
        }
        pos = end + 1;
    }
    if old_left > 0 || new_left > 0 {
        return Err(bad());
    }
    if binary {
        d.content = Content::Binary;
    } else if d.old_mode == 0o160000 || d.new_mode == 0o160000 {
        let id = |k| {
            t.lines
                .iter()
                .position(|l| l.kind == k)
                .map(|i| {
                    String::from_utf8_lossy(
                        &out[t.lines[i].start as usize..(t.lines[i].start + t.lines[i].len) as usize],
                    )
                    .trim_start_matches("Subproject commit ")
                    .to_owned()
                })
                .unwrap_or_default()
        };
        d.content = Content::Submodule { old: id(LineKind::Delete), new: id(LineKind::Add) };
    } else if !t.lines.is_empty() {
        t.buf = out;
        d.content = Content::Text(t);
    }
    Ok(d)
}

/// The same test git uses: a NUL byte near the start.
pub fn looks_binary(b: &[u8]) -> bool {
    b[..b.len().min(8000)].contains(&0)
}

/// Compares two versions of a file held in memory.
pub fn compare(old: &[u8], new: &[u8]) -> Content {
    compare_with(old, new, CONTEXT)
}

/// The same with this many unchanged lines around each change.
pub(crate) fn compare_with(old: &[u8], new: &[u8], around: u32) -> Content {
    if old == new {
        return Content::Same;
    }
    if looks_binary(old) || looks_binary(new) {
        return Content::Binary;
    }
    if old.len() + new.len() > HUGE {
        return Content::TooLarge;
    }
    struct Changes(Vec<(Range<u32>, Range<u32>)>);
    impl Sink for Changes {
        type Out = Self;
        fn process_change(&mut self, before: Range<u32>, after: Range<u32>) {
            self.0.push((before, after));
        }
        fn finish(self) -> Self {
            self
        }
    }
    let (a, b) = (split_lines(old), split_lines(new));
    let mut input = InternedInput::default();
    input.update_before(a.iter().copied());
    input.update_after(b.iter().copied());
    let changes = imara_diff::diff(Algorithm::Histogram, &input, Changes(Vec::new())).0;

    let mut t = TextDiff::default();
    let push = |t: &mut TextDiff, kind, raw: &[u8], old, new| {
        let (text, eol) = match raw.strip_suffix(b"\n") {
            Some(s) => (s, true),
            None => (raw, false),
        };
        let start = t.buf.len() as u32;
        t.buf.extend_from_slice(text);
        t.lines.push(Line { kind, no_eol: !eol, start, len: text.len() as u32, old, new });
    };
    let mut i = 0;
    while i < changes.len() {
        let mut j = i;
        while j + 1 < changes.len() && changes[j + 1].0.start - changes[j].0.end <= around * 2 {
            j += 1;
        }
        let first = t.lines.len();
        let lead = changes[i].0.start.min(around);
        let (mut o, mut n) = (changes[i].0.start - lead, changes[i].1.start - lead);
        let (os, ns) = (o, n);
        let context = |t: &mut TextDiff, to: u32, o: &mut u32, n: &mut u32| {
            while *o < to {
                push(t, LineKind::Context, a[*o as usize], *o + 1, *n + 1);
                *o += 1;
                *n += 1;
            }
        };
        for (before, after) in &changes[i..=j] {
            context(&mut t, before.start, &mut o, &mut n);
            for k in before.clone() {
                push(&mut t, LineKind::Delete, a[k as usize], k + 1, 0);
            }
            for k in after.clone() {
                push(&mut t, LineKind::Add, b[k as usize], 0, k + 1);
            }
            (o, n) = (before.end, after.end);
        }
        context(&mut t, (o + around).min(a.len() as u32), &mut o, &mut n);
        // Like git, an empty side starts at the line before it.
        let start = |from: u32, to: u32| if from == to { from } else { from + 1 };
        t.hunks.push(Hunk {
            old_start: start(os, o),
            old_count: o - os,
            new_start: start(ns, n),
            new_count: n - ns,
            lines: first..t.lines.len(),
            heading: 0..0,
        });
        i = j + 1;
    }
    Content::Text(t)
}

/// Splits after each `\n` and keeps it.
pub(crate) fn split_lines(b: &[u8]) -> Vec<&[u8]> {
    b.split_inclusive(|c| *c == b'\n').collect()
}

struct Builder(Vec<u8>);

impl Builder {
    /// Adds a line, and first ends the one before it if it had no line break.
    fn line(&mut self, text: &[u8], ending: &[u8]) {
        if self.0.last().is_some_and(|b| *b != b'\n') {
            self.0.push(b'\n');
        }
        self.0.extend_from_slice(text);
        self.0.extend_from_slice(ending);
    }
    fn raw(&mut self, line: &[u8]) {
        let text = line.strip_suffix(b"\n").unwrap_or(line);
        self.line(text, &line[text.len()..]);
    }
}

fn changed_since() -> Error {
    Error::new(
        Kind::ChangedMeanwhile,
        "The file changed while you were looking at it, so nothing was done. Look at the new diff and try again.",
    )
}

/// The old file with only the chosen changes made to it.
///
/// `base` must be the exact old content. Anything that does not match the diff
/// is an error, never a guess.
pub fn with_selected(base: &[u8], d: &TextDiff, chosen: impl Fn(usize) -> bool) -> Result<Vec<u8>> {
    let lines = split_lines(base);
    let mut out = Builder(Vec::with_capacity(base.len()));
    let mut at = 0usize;
    for h in &d.hunks {
        let start = if h.old_count == 0 { h.old_start as usize } else { h.old_start as usize - 1 };
        if start < at || start > lines.len() {
            return Err(changed_since());
        }
        lines[at..start].iter().for_each(|l| out.raw(l));
        at = start;
        for i in h.lines.clone() {
            let l = &d.lines[i];
            let text = d.bytes(i);
            if l.kind == LineKind::Add {
                if chosen(i) {
                    out.line(text, if l.no_eol { b"" } else { b"\n" });
                }
                continue;
            }
            let raw = *lines.get(at).ok_or_else(changed_since)?;
            if raw.strip_suffix(b"\n").unwrap_or(raw) != text {
                return Err(changed_since());
            }
            if l.kind == LineKind::Context || !chosen(i) {
                out.raw(raw);
            }
            at += 1;
        }
    }
    lines[at..].iter().for_each(|l| out.raw(l));
    Ok(out.0)
}

/// The working file with the chosen changes taken back.
///
/// `work` is the file as it is on disk. Git may show it with different line
/// endings, so a `\r` that the diff does not have is accepted and kept.
pub fn without_selected(work: &[u8], d: &TextDiff, chosen: impl Fn(usize) -> bool) -> Result<Vec<u8>> {
    let lines = split_lines(work);
    let mut out = Builder(Vec::with_capacity(work.len()));
    let mut at = 0usize;
    let mut hidden_cr = false;
    for h in &d.hunks {
        let start = if h.new_count == 0 { h.new_start as usize } else { h.new_start as usize - 1 };
        if start < at || start > lines.len() {
            return Err(changed_since());
        }
        lines[at..start].iter().for_each(|l| out.raw(l));
        at = start;
        // Does the file on disk have line endings that git hides from us?
        for (k, i) in h.lines.clone().filter(|i| d.lines[*i].kind != LineKind::Delete).enumerate() {
            let raw = *lines.get(at + k).ok_or_else(changed_since)?;
            let text = raw.strip_suffix(b"\n").unwrap_or(raw);
            if text != d.bytes(i) {
                if text.strip_suffix(b"\r") != Some(d.bytes(i)) {
                    return Err(changed_since());
                }
                hidden_cr = true;
            }
        }
        for i in h.lines.clone() {
            let l = &d.lines[i];
            if l.kind == LineKind::Delete {
                if chosen(i) {
                    let ending: &[u8] = match (l.no_eol, hidden_cr) {
                        (true, _) => b"",
                        (false, true) => b"\r\n",
                        (false, false) => b"\n",
                    };
                    out.line(d.bytes(i), ending);
                }
                continue;
            }
            if l.kind == LineKind::Context || !chosen(i) {
                out.raw(lines[at]);
            }
            at += 1;
        }
    }
    lines[at..].iter().for_each(|l| out.raw(l));
    Ok(out.0)
}

const FLAGS: [&str; 8] = [
    "--patch",
    "--no-ext-diff",
    "--no-textconv",
    "--no-color",
    "--no-renames",
    "--submodule=short",
    "--ignore-submodules=dirty",
    "--unified=3",
];

fn patch_of(run: Run<'_>, limit: usize) -> Result<Diff> {
    let o = match run.limit(limit).read_files() {
        Err(e) if e.kind == Kind::Unsupported => {
            return Ok(Diff { old_mode: 0, new_mode: 0, content: Content::TooLarge });
        }
        o => o?,
    };
    // `--no-index` gives 1 when the files differ.
    if o.code > 1 || o.code < 0 {
        return Err(Error::from_git("git diff", &o.stderr, ""));
    }
    parse_patch(o.stdout)
}

impl Repo {
    /// What changed in one working file since the last commit.
    pub fn diff_file(&self, f: &FileChange, limit: usize, cancel: &Cancel) -> Result<Diff> {
        if let Some(why) = f.unsupported {
            return Err(Error::unsupported(why));
        }
        let mut d = if f.untracked {
            // "./" because git reads a lone "-" as standard input.
            let mut p = std::ffi::OsString::from("./");
            p.push(f.path.as_os_str());
            patch_of(
                self.git().quiet(["diff", "--no-index"]).args(FLAGS).args(["--", "/dev/null"]).arg(p).cancel(cancel),
                limit,
            )?
        } else if f.removed_from_index && f.change != Change::Deleted {
            patch_of(
                self.git()
                    .quiet(["diff"])
                    .args(FLAGS)
                    .arg(&f.head_oid)
                    .arg("--")
                    .arg(f.path.as_os_str())
                    .cancel(cancel),
                limit,
            )?
        } else {
            let tree = self.head_tree()?;
            patch_of(
                self.git().quiet(["diff"]).args(FLAGS).arg(tree).arg("--").arg(f.path.as_os_str()).cancel(cancel),
                limit,
            )?
        };
        if d.content == Content::Same && d.old_mode == 0 && d.new_mode == 0 {
            (d.old_mode, d.new_mode) = (f.head_mode, f.work_mode);
        }
        Ok(d)
    }

    /// How many lines each changed file gained and lost, in the same order.
    /// `None` for files without lines to count, such as pictures, and for new
    /// files over `limit`.
    pub fn line_counts(
        &self,
        files: &[FileChange],
        limit: usize,
        cancel: &Cancel,
    ) -> Result<Vec<Option<(usize, usize)>>> {
        let mut known = std::collections::HashMap::new();
        if files.iter().any(|f| !f.untracked) {
            let run = self.git().quiet(["diff", "--numstat", "-z"]).args(&FLAGS[1..]).arg(self.head_tree()?).arg("--");
            let o = run.cancel(cancel).read_files()?;
            if o.code != 0 {
                return Err(Error::from_git("git diff", &o.stderr, ""));
            }
            for line in o.stdout.split(|b| *b == 0) {
                let mut part = line.splitn(3, |b| *b == b'\t');
                let mut n = || std::str::from_utf8(part.next()?).ok()?.trim().parse::<usize>().ok();
                let both = n().zip(n());
                if let (Some(both), Some(path)) = (both, part.next()) {
                    known.insert(path.to_vec(), both);
                }
            }
        }
        files
            .iter()
            .map(|f| {
                if f.removed_from_index && f.change != Change::Deleted {
                    // Git calls this one deleted, and it is not.
                    return Ok(None);
                }
                if !f.untracked {
                    return Ok(known.get(f.path.as_bytes()).copied());
                }
                cancel.check()?;
                Ok(self.lines_of_new(f, limit).map(|n| (n, 0)))
            })
            .collect()
    }

    fn lines_of_new(&self, f: &FileChange, limit: usize) -> Option<usize> {
        use std::io::Read;
        if f.unsupported.is_some() {
            return None;
        }
        if f.work_mode == 0o120000 {
            return Some(1);
        }
        let mut b = Vec::new();
        crate::files::open_file(self.root(), &f.path).ok()?.take(limit as u64 + 1).read_to_end(&mut b).ok()?;
        if b.len() > limit || looks_binary(&b) {
            return None;
        }
        let whole = b.iter().filter(|c| **c == b'\n').count();
        Some(whole + usize::from(b.last().is_some_and(|c| *c != b'\n')))
    }

    /// The content of a stored file.
    pub fn blob(&self, oid: &str, limit: usize) -> Result<Vec<u8>> {
        Ok(self.git().quiet(["cat-file", "blob", oid]).limit(limit).checked()?.stdout)
    }

    pub fn blob_at(&self, commit: &str, path: &RepoPath, limit: usize) -> Result<Vec<u8>> {
        let mut spec = std::ffi::OsString::from(format!("{commit}:"));
        spec.push(path.as_os_str());
        Ok(self.git().quiet(["cat-file", "blob"]).arg(spec).limit(limit).checked()?.stdout)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(old: &str, new: &str) -> TextDiff {
        match compare(old.as_bytes(), new.as_bytes()) {
            Content::Text(t) => t,
            c => panic!("{c:?}"),
        }
    }

    /// A small deterministic generator, so failures can be repeated.
    struct Rng(u64);
    impl Rng {
        fn next(&mut self, n: u64) -> u64 {
            self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (self.0 >> 33) % n
        }
        fn file(&mut self) -> String {
            let n = self.next(14);
            let mut s: String =
                (0..n).map(|_| ["a", "b", "", "c\r", "d", "e"][self.next(6) as usize].to_owned() + "\n").collect();
            if self.next(3) == 0 {
                s.pop();
            }
            s
        }
    }

    #[test]
    fn choosing_all_or_nothing_gives_exactly_one_side() {
        let mut r = Rng(7);
        for _ in 0..20_000 {
            let (a, b) = (r.file(), r.file());
            let Content::Text(d) = compare(a.as_bytes(), b.as_bytes()) else {
                continue;
            };
            let s = |v: Vec<u8>| String::from_utf8(v).unwrap();
            assert_eq!(s(with_selected(a.as_bytes(), &d, |_| true).unwrap()), b, "{a:?} {b:?}");
            assert_eq!(s(with_selected(a.as_bytes(), &d, |_| false).unwrap()), a);
            assert_eq!(s(without_selected(b.as_bytes(), &d, |_| true).unwrap()), a, "{a:?} {b:?}");
            assert_eq!(s(without_selected(b.as_bytes(), &d, |_| false).unwrap()), b);
        }
    }

    #[test]
    fn committing_some_lines_and_discarding_the_others_agree() {
        // Taking changes X from the old file must equal removing not-X from the new one.
        let mut r = Rng(99);
        for _ in 0..20_000 {
            let (a, b) = (r.file(), r.file());
            let Content::Text(d) = compare(a.as_bytes(), b.as_bytes()) else {
                continue;
            };
            let mask = r.next(1 << 30);
            let pick = |i: usize| mask >> (i % 30) & 1 == 1;
            let x = with_selected(a.as_bytes(), &d, pick).unwrap();
            let y = without_selected(b.as_bytes(), &d, |i| !pick(i)).unwrap();
            let trim = |v: &[u8]| v.strip_suffix(b"\n").unwrap_or(v).to_vec();
            assert_eq!(trim(&x), trim(&y), "{a:?} {b:?} {mask:b}");
        }
    }

    #[test]
    fn a_missing_last_line_break_never_joins_lines() {
        let d = text("a", "a\nb\n");
        let only_b = d.lines.iter().position(|l| l.kind == LineKind::Add && l.new == 2).unwrap();
        assert_eq!(with_selected(b"a", &d, |i| i == only_b).unwrap(), b"a\nb\n");
    }

    #[test]
    fn a_file_that_moved_on_is_refused() {
        let d = text("a\nb\nc\n", "a\nX\nc\n");
        assert_eq!(with_selected(b"a\nZ\nc\n", &d, |_| true).unwrap_err().kind, Kind::ChangedMeanwhile);
        assert_eq!(without_selected(b"a\nY\nc\n", &d, |_| true).unwrap_err().kind, Kind::ChangedMeanwhile);
        assert_eq!(without_selected(b"a\n", &d, |_| true).unwrap_err().kind, Kind::ChangedMeanwhile);
    }

    #[test]
    fn hidden_windows_line_endings_are_kept_when_discarding() {
        let d = text("a\nb\nc\n", "a\nX\nc\n");
        assert_eq!(without_selected(b"a\r\nX\r\nc\r\n", &d, |_| true).unwrap(), b"a\r\nb\r\nc\r\n");
    }

    #[test]
    fn reads_what_git_writes() {
        let p = b"diff --git a/x b/x\nindex 1..2 100644\n--- a/x\n+++ b/x\n@@ -1,2 +1,2 @@ fn main() {\n a\n--- b\n\\ No newline at end of file\n+++ c\n@@ -9 +9,0 @@\n-gone\n".to_vec();
        let d = parse_patch(p).unwrap();
        let t = d.text().unwrap();
        assert_eq!((d.old_mode, d.new_mode), (0o100644, 0o100644));
        assert_eq!(t.heading(0), b"fn main() {");
        assert_eq!((t.bytes(1), t.bytes(2)), (&b"-- b"[..], &b"++ c"[..]));
        assert!(t.lines[1].no_eol);
        assert_eq!((t.hunk_of(2), t.hunk_of(3)), (0, 1));
        assert_eq!((t.added(), t.deleted()), (1, 2));
    }
}
