//! The lines of the commit graph: which lane each commit is in, and how the
//! lanes run through its row.
//!
//! Rows are worked out from the newest to the oldest and never change again,
//! so the list can be read page by page.

use crate::error::Result;
use crate::git::Cancel;
use crate::history::Commit;
use crate::repo::Repo;
use std::collections::{HashMap, HashSet};

/// How many colours there are before they repeat.
pub const COLORS: u8 = 6;

/// This many lanes stay open next to each other for the same commit.
const STRAIGHT: usize = 6;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct End {
    pub lane: u16,
    pub color: u8,
}

/// One row of the picture.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    /// Where the dot is.
    pub dot: End,
    pub is_merge: bool,
    /// Lines from the top edge to the dot.
    pub above: Box<[End]>,
    /// Lines from the dot to the bottom edge.
    pub below: Box<[End]>,
    /// Lines that only pass by.
    pub past: Box<[End]>,
}

impl Row {
    /// How many lanes the row needs.
    pub fn width(&self) -> u16 {
        let all = self.above.iter().chain(&self.below).chain(&self.past).chain([&self.dot]);
        all.map(|e| e.lane + 1).max().unwrap_or(1)
    }
}

struct Lane {
    wants: String,
    color: u8,
}

/// The lanes at the bottom of the last row.
#[derive(Default)]
pub struct Lanes {
    open: Vec<Option<Lane>>,
    next: u8,
}

impl Lanes {
    /// Commits must come newest first, and never after one of their parents.
    pub fn push(&mut self, id: &str, parents: &[String]) -> Row {
        let end = |lane: usize, color| End { lane: lane.min(usize::from(u16::MAX)) as u16, color };
        let waiting: Vec<usize> = (0..self.open.len()).filter(|i| self.wants(*i, id)).collect();
        let at = waiting.first().copied().unwrap_or_else(|| self.free(0));
        let color = match &self.open[at] {
            Some(l) => l.color,
            None => self.color(at),
        };
        let above: Vec<End> = waiting.iter().filter_map(|i| self.open[*i].as_ref().map(|l| end(*i, l.color))).collect();
        for i in waiting {
            self.open[i] = None;
        }
        let past: Vec<End> =
            self.open.iter().enumerate().filter_map(|(i, l)| l.as_ref().map(|l| end(i, l.color))).collect();
        let mut below: Vec<End> = Vec::new();
        for (n, p) in parents.iter().enumerate() {
            // The first parent goes on in the same lane, so that a branch stays
            // one straight line until the commit where it started. Far to the
            // right there is no room for that, and it joins a lane that goes
            // to the same commit.
            let upto = match n {
                0 if at < STRAIGHT => 0,
                0 => at,
                _ => self.open.len(),
            };
            let there = (0..upto).find(|i| self.wants(*i, p));
            let to = there.unwrap_or_else(|| {
                let i = if n == 0 { at } else { self.free(at + 1) };
                let color = if n == 0 { color } else { self.color(i) };
                self.open[i] = Some(Lane { wants: p.clone(), color });
                i
            });
            let e = end(to, self.open[to].as_ref().map_or(color, |l| l.color));
            if !below.contains(&e) {
                below.push(e);
            }
        }
        while self.open.last().is_some_and(Option::is_none) {
            self.open.pop();
        }
        Row {
            dot: end(at, color),
            is_merge: parents.len() > 1,
            above: above.into(),
            below: below.into(),
            past: past.into(),
        }
    }

    fn wants(&self, lane: usize, id: &str) -> bool {
        self.open[lane].as_ref().is_some_and(|l| l.wants == id)
    }

    /// The first empty lane from `from` on, or before that, or a new one.
    fn free(&mut self, from: usize) -> usize {
        let empty = |i: &usize| self.open[*i].is_none();
        let n = self.open.len();
        if let Some(i) = (from.min(n)..n).find(empty).or_else(|| (0..from.min(n)).find(empty)) {
            return i;
        }
        self.open.push(None);
        self.open.len() - 1
    }

    /// The next colour that no lane beside this one has.
    fn color(&mut self, lane: usize) -> u8 {
        let near = |i: Option<usize>| i.and_then(|i| self.open.get(i)?.as_ref().map(|l| l.color));
        let taken = [near(lane.checked_sub(1)), near(Some(lane + 1))];
        while taken.contains(&Some(self.next % COLORS)) {
            self.next += 1;
        }
        let c = self.next % COLORS;
        self.next = (c + 1) % COLORS;
        c
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum NameKind {
    /// The branch that is checked out.
    Current,
    Branch,
    Tag,
    Server,
}

/// A branch or tag that points at a commit.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Name {
    pub kind: NameKind,
    pub name: String,
}

/// All places to start from, as they were at one moment. All pages of a list
/// use the same ones, so the pages always fit together.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Tips {
    /// The commit that is checked out.
    pub head: Option<String>,
    pub commits: Vec<String>,
    pub names: HashMap<String, Vec<Name>>,
}

impl Tips {
    /// Whether there is any branch besides the current one, here or on a server.
    pub fn has_other_branches(&self) -> bool {
        let all = || self.names.values().flatten();
        let current = all().find(|n| n.kind == NameKind::Current).map(|n| n.name.as_str());
        all().any(|n| match n.kind {
            NameKind::Branch => true,
            NameKind::Server => n.name.split_once('/').map(|(_, b)| b) != current,
            NameKind::Current | NameKind::Tag => false,
        })
    }
}

impl Repo {
    /// Every branch and tag, here and on servers. Not what Headrail and git keep
    /// for themselves, such as recovery points and stashes.
    pub fn tips(&self) -> Result<Tips> {
        let out = self
            .git()
            .quiet([
                "for-each-ref",
                "--format=%(objectname)%00%(*objectname)%00%(objecttype)%00%(*objecttype)%00%(HEAD)%00%(symref)%00%(refname)",
                "refs/heads/",
                "refs/tags/",
                "refs/remotes/",
            ])
            .checked()?
            .stdout;
        let mut t = Tips::default();
        let mut seen = HashSet::new();
        if let Some(head) = self.head()? {
            seen.insert(head.clone());
            t.commits.push(head.clone());
            t.head = Some(head);
        }
        for l in String::from_utf8_lossy(&out).lines() {
            let f: Vec<&str> = l.splitn(7, '\0').collect();
            let &[id, inner, kind, inner_kind, current, link, full] = &f[..] else { continue };
            let id = match (kind, inner_kind) {
                ("commit", _) => id,
                ("tag", "commit") => inner,
                // A tag can name a file or another tag. Those have no place here.
                _ => continue,
            };
            if !link.is_empty() {
                continue;
            }
            let (kind, name) = if let Some(n) = full.strip_prefix("refs/heads/") {
                (if current == "*" { NameKind::Current } else { NameKind::Branch }, n)
            } else if let Some(n) = full.strip_prefix("refs/tags/") {
                (NameKind::Tag, n)
            } else if let Some(n) = full.strip_prefix("refs/remotes/") {
                (NameKind::Server, n)
            } else {
                continue;
            };
            t.names.entry(id.to_owned()).or_default().push(Name { kind, name: name.to_owned() });
            if seen.insert(id.to_owned()) {
                t.commits.push(id.to_owned());
            }
        }
        t.names.values_mut().for_each(|v| v.sort());
        Ok(t)
    }

    /// One page of the commits of all branches, newest first.
    pub fn log_all(&self, tips: &Tips, skip: usize, count: usize, cancel: &Cancel) -> Result<Vec<Commit>> {
        if tips.commits.is_empty() {
            return Ok(Vec::new());
        }
        self.log_from(crate::history::Start::All(&tips.commits), skip, count, cancel)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Draws rows as text: `*` the dot, `|` passing by, and the lanes that
    /// lines go to from the dot.
    fn draw(list: &[(&str, &[&str])]) -> Vec<String> {
        let mut l = Lanes::default();
        list.iter()
            .map(|(id, parents)| {
                let r = l.push(id, &parents.iter().map(|p| (*p).to_owned()).collect::<Vec<_>>());
                let mut s = vec![b' '; usize::from(r.width())];
                r.past.iter().for_each(|e| s[usize::from(e.lane)] = b'|');
                s[usize::from(r.dot.lane)] = b'*';
                let lanes = |v: &[End]| v.iter().map(|e| e.lane.to_string()).collect::<Vec<_>>().join(",");
                let picture = String::from_utf8(s).unwrap().trim_end().to_owned();
                format!("{picture} {}>{}", lanes(&r.above), lanes(&r.below))
            })
            .collect()
    }

    #[test]
    fn one_line_stays_one_line() {
        assert_eq!(draw(&[("c", &["b"]), ("b", &["a"]), ("a", &[])]), ["* >0", "* 0>0", "* 0>"]);
    }

    #[test]
    fn a_branch_and_its_merge() {
        // m joins b into c; both started at a.
        let rows = draw(&[("m", &["c", "b"]), ("c", &["a"]), ("b", &["a"]), ("a", &[])]);
        assert_eq!(rows, ["* >0,1", "*| 0>0", "|* 1>1", "* 0,1>"]);
    }

    #[test]
    fn branches_that_are_not_merged() {
        let rows = draw(&[("x", &["a"]), ("y", &["a"]), ("z", &["y"]), ("a", &[])]);
        assert_eq!(rows, ["* >0", "|* >1", "||* >2", "* | 0,1>"]);
        // Many of them at once do not each keep a lane.
        let names: Vec<String> = (0..30).map(|i| i.to_string()).collect();
        let many: Vec<(&str, &[&str])> =
            names.iter().map(|n| (n.as_str(), &["a"][..])).chain([("a", &[][..])]).collect();
        assert_eq!(draw(&many)[29..], ["|||||| * >0", "* 0,1,2,3,4,5>"].map(|s| s.replace("| *", "|*")));
        // An octopus, and two parents that are the same.
        assert_eq!(draw(&[("o", &["a", "b", "c"]), ("t", &["d", "d"])]), ["* >0,1,2", "|||* >3"]);
    }

    #[test]
    fn neighbours_never_share_a_colour() {
        let mut l = Lanes::default();
        for i in 0..200 {
            let parents: Vec<String> = [i * 7 % 13 + i + 1, i * 5 % 11 + i + 1].map(|p| p.to_string()).to_vec();
            let r = l.push(&i.to_string(), &parents);
            assert!(r.dot.color < COLORS);
            for w in l.open.windows(2) {
                if let [Some(a), Some(b)] = w {
                    assert_ne!(a.color, b.color, "row {i}");
                }
            }
        }
    }
}
