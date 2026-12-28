//! What a fix will do, before it is done: the commits now and after it, and
//! git commands that do the same.
//!
//! The commands are shown to people who want to learn or check them. The tests
//! run each of them in a shell and compare the result with that of the fix. A
//! fix that no simple commands can do has none here.

use crate::branch::Branch;
use crate::graph::NameKind;
use crate::history::Commit;
use crate::path::RepoPath;
use crate::repo::Operation;
use crate::trouble::{Gone, Look};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    /// A commit that the fix is about.
    Touched,
    /// A commit that stays as it is.
    Same,
    /// Not a commit but a file.
    File,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line {
    pub mark: Mark,
    /// On another branch than the lines below it.
    pub aside: bool,
    /// Empty for a commit that does not exist yet.
    pub id: String,
    pub text: String,
    /// Names of branches, and whether it is the current one.
    pub names: Vec<(String, bool)>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Plan {
    pub now: Vec<Line>,
    pub after: Vec<Line>,
    /// Ready for a shell.
    pub commands: Vec<String>,
}

/// More would push the button out of the window.
const MOST: usize = 5;

/// Writes a command so that every shell takes each part as it is.
pub fn command(args: &[&str]) -> String {
    let quoted = |a: &&str| {
        let plain = |c: char| c.is_alphanumeric() || "-_./=:@,+%~^".contains(c);
        if !a.is_empty() && !a.starts_with('~') && a.chars().all(plain) {
            (*a).to_owned()
        } else {
            format!("'{}'", a.replace('\'', "'\\''"))
        }
    };
    std::iter::once("git".to_owned()).chain(args.iter().map(quoted)).collect::<Vec<_>>().join(" ")
}

/// Paths as arguments. `None` if one of them is not text.
fn paths(list: &[&RepoPath]) -> Option<Vec<String>> {
    // Git takes some signs at the start or in the middle for a pattern.
    let plain = |p: &str| !p.starts_with(':') && !p.contains(['*', '?', '[', '\\', '\n']);
    list.iter().map(|p| std::str::from_utf8(p.as_bytes()).ok().filter(|p| plain(p)).map(str::to_owned)).collect()
}

fn with_paths(start: &[&str], list: &[String]) -> String {
    let all: Vec<&str> = start.iter().copied().chain(["--"]).chain(list.iter().map(String::as_str)).collect();
    command(&all)
}

fn line(mark: Mark, c: &Commit) -> Line {
    Line { mark, aside: false, id: c.short().to_owned(), text: c.subject.clone(), names: Vec::new() }
}

/// A commit that only the fix will make.
fn made(text: impl Into<String>) -> Line {
    Line { mark: Mark::Touched, aside: false, id: String::new(), text: text.into(), names: Vec::new() }
}

fn few(mut list: Vec<Line>) -> Vec<Line> {
    if list.len() > MOST {
        let more = list.len() - (MOST - 1);
        list.truncate(MOST - 1);
        list.push(Line { mark: list[0].mark, aside: list[0].aside, ..made(format!("and {more} more")) });
    }
    list
}

impl Look {
    fn branch(&self) -> String {
        self.status.branch().unwrap_or("HEAD").to_owned()
    }

    /// The branches at a commit, without those that the fix moves.
    fn names_at(&self, c: &Commit, but: &[&str]) -> Vec<(String, bool)> {
        let all = self.names.get(&c.id).into_iter().flatten();
        let mut v: Vec<_> = all
            .filter(|n| !(n.kind != NameKind::Server && but.contains(&n.name.as_str())))
            .map(|n| (n.name.clone(), n.kind == NameKind::Current))
            .collect();
        if v.len() > 2 {
            v.truncate(2);
        }
        v
    }

    fn known(&self, mark: Mark, c: &Commit) -> Line {
        Line { names: self.names_at(c, &[]), ..line(mark, c) }
    }

    /// Up to two commits from the one at this place on, as they are.
    fn below(&self, at: usize) -> Vec<Line> {
        // Along the branch, not into what was merged.
        let first = self.recent.get(at);
        let next = first.and_then(|c| c.parents.first()).and_then(|p| self.recent.iter().find(|c| c.id == *p));
        first.into_iter().chain(next).map(|c| self.known(Mark::Same, c)).collect()
    }

    /// The newest `n` commits and what is below them.
    fn as_it_is(&self, n: usize) -> Vec<Line> {
        let top = self.recent.iter().take(n).map(|c| self.known(Mark::Touched, c)).collect();
        [few(top), self.below(n)].concat()
    }

    /// The branch goes back to the commit at this place.
    fn back_to(&self, at: usize) -> Vec<Line> {
        let mut v = self.below(at);
        if let Some(l) = v.first_mut() {
            l.names.retain(|n| n.0 != format!("origin/{}", self.branch()));
            l.names.insert(0, (self.branch(), true));
        }
        v
    }

    /// `None` stands for a new branch.
    pub fn plan_move(&self, n: usize, to: &str, existing: Option<&Branch>) -> Plan {
        let Some(base) = self.own.get(n.wrapping_sub(1)).and_then(|c| c.parents.first()) else {
            return Plan::default();
        };
        let (from, base) = (self.branch(), &base[..7.min(base.len())]);
        let mut moved: Vec<Line> = self.own[..n]
            .iter()
            .map(|c| Line { aside: true, ..if existing.is_some() { made(&c.subject) } else { line(Mark::Touched, c) } })
            .collect();
        moved[0].names = vec![(to.to_owned(), true)];
        let mut rest = self.back_to(n);
        if let Some(l) = rest.first_mut() {
            l.names.iter_mut().for_each(|n| n.1 = false);
        }
        let mut commands = match existing {
            None => vec![command(&["switch", "-c", to])],
            Some(_) => {
                let which = if n == 1 { from.clone() } else { format!("{from}~{n}..{from}") };
                vec![command(&["switch", to]), command(&["cherry-pick", &which])]
            }
        };
        commands.push(command(&["branch", "-f", &from, base]));
        Plan { now: self.as_it_is(n), after: [few(moved), rest].concat(), commands }
    }

    /// The last commit gets more files or another message.
    pub fn plan_amend(&self, files: &[&RepoPath], message: &str) -> Plan {
        let subject = message.lines().next().unwrap_or("").trim();
        let mut after = made(subject);
        after.names = vec![(self.branch(), true)];
        let old = self.last.as_ref().map_or_else(String::new, crate::history::Commit::message);
        let say: Vec<&str> = if message.trim() == old.trim() { vec!["--no-edit"] } else { vec!["-m", message.trim()] };
        let base = [&["commit", "--amend"][..], &say].concat();
        let commands = match paths(files) {
            None => Vec::new(),
            Some(p) if p.is_empty() => vec![command(&[&base[..], &["--only"]].concat())],
            Some(p) => vec![with_paths(&["add"], &p), with_paths(&[&base[..], &["--only"]].concat(), &p)],
        };
        Plan { now: self.as_it_is(1), after: [vec![after], self.below(1)].concat(), commands }
    }

    pub fn plan_take_back(&self, n: usize) -> Plan {
        let Some(base) = self.own.get(n.wrapping_sub(1)).and_then(|c| c.parents.first()) else {
            return Plan::default();
        };
        let commands = vec![command(&["reset", "--soft", &base[..7.min(base.len())]])];
        Plan { now: self.as_it_is(n), after: self.back_to(n), commands }
    }

    /// Files that are missing in the folder.
    pub fn plan_files(&self) -> Plan {
        let list: Vec<&RepoPath> = self.deleted.iter().map(|f| &f.path).collect();
        let commands = paths(&list)
            .filter(|p| p.len() <= 20)
            .map(|p| with_paths(&["restore", "--source=HEAD", "--staged", "--worktree"], &p));
        let row = |p: &RepoPath, id: &str| Line { mark: Mark::File, id: id.to_owned(), ..made(p.to_string()) };
        Plan {
            now: few(list.iter().map(|p| row(p, "missing")).collect()),
            after: few(list.iter().map(|p| row(p, "")).collect()),
            commands: commands.into_iter().collect(),
        }
    }

    /// A commit that no branch has gets one.
    pub fn plan_branch(&self, c: &Commit, name: &str) -> Plan {
        let after = Line { names: vec![(name.to_owned(), false)], ..line(Mark::Touched, c) };
        let commands = vec![command(&["branch", name, c.short()])];
        Plan { now: vec![line(Mark::Touched, c)], after: vec![after], commands }
    }

    pub fn plan_gone(&self, g: &Gone) -> Plan {
        let c = Line { id: g.commit[..7.min(g.commit.len())].to_owned(), ..made(&g.subject) };
        let after = Line { names: vec![(g.name.clone(), false)], ..c.clone() };
        let commands = vec![command(&["branch", "--no-track", &g.name, &c.id])];
        Plan { now: vec![c], after: vec![after], commands }
    }

    /// Before Headrail asked the server, it cannot know what is there.
    pub fn plan_combine(&self) -> Plan {
        let Some(up) = self.status.upstream.as_ref().filter(|_| !self.theirs.is_empty() && !self.own.is_empty()) else {
            return Plan::default();
        };
        let n = (up.ahead as usize).min(self.recent.len());
        let (branch, theirs) = (self.branch(), up.name.clone());
        let mut their: Vec<Line> = self.theirs.iter().map(|c| line(Mark::Same, c)).collect();
        their[0].names = vec![(theirs.clone(), false)];
        let their = few(their);
        let aside = |l: &Line| Line { aside: true, ..l.clone() };
        let mut now = self.as_it_is(n);
        now.truncate(now.len().saturating_sub(1));
        let at = now.len().saturating_sub(1);
        let now = [their.iter().map(aside).collect(), now[..at].to_vec(), now[at..].to_vec()].concat();
        let base = now.last().cloned().into_iter();
        let (after, last) = if self.pull_rebases {
            let mut ours: Vec<Line> = self.recent.iter().take(n).map(|c| made(&c.subject)).collect();
            ours[0].names = vec![(branch, true)];
            ([few(ours), their].concat(), command(&["rebase", &theirs]))
        } else {
            let message = format!("Merge {theirs} into {branch}");
            let mut merge = made(&message);
            merge.names = vec![(branch, true)];
            let mut ours: Vec<Line> = self.recent.iter().take(n).map(|c| line(Mark::Same, c)).collect();
            ours = few(ours);
            (
                [vec![merge], their.iter().map(aside).collect(), ours].concat(),
                command(&["merge", "-m", &message, &theirs]),
            )
        };
        let remote = theirs.split_once('/').map_or("origin", |r| r.0);
        Plan { now, after: after.into_iter().chain(base).collect(), commands: vec![command(&["fetch", remote]), last] }
    }

    pub fn plan_stuck(&self) -> Plan {
        let (name, step) = match self.status.operation {
            Some(Operation::Merge) => ("merge", "Merge, not finished"),
            Some(Operation::Rebase) => ("rebase", "Rebase, not finished"),
            Some(Operation::CherryPick) => ("cherry-pick", "Cherry-pick, not finished"),
            Some(Operation::Revert) => ("revert", "Revert, not finished"),
            _ => return Plan::default(),
        };
        let commands = vec![command(&[name, "--abort"])];
        // During a rebase the branch is somewhere else than HEAD.
        if name == "rebase" {
            return Plan { commands, ..Plan::default() };
        }
        let here = self.below(0);
        Plan { now: [vec![made(step)], here.clone()].concat(), after: here, commands }
    }

    pub fn plan_attach(&self, to: &str, existing: Option<&Branch>) -> Plan {
        let mut now = self.as_it_is(self.loose);
        if let Some(l) = now.first_mut() {
            l.names.insert(0, ("HEAD".into(), true));
        }
        if let Some(b) = existing {
            let after = Line {
                mark: Mark::Same,
                id: b.commit[..7.min(b.commit.len())].to_owned(),
                names: vec![(b.name.clone(), true)],
                ..made(&b.subject)
            };
            return Plan { now, after: vec![after], commands: vec![command(&["switch", to])] };
        }
        let mut after = now.clone();
        if let Some(l) = after.first_mut() {
            l.names[0].0 = to.to_owned();
        }
        Plan { now, after, commands: vec![command(&["switch", "-c", to])] }
    }

    pub fn plan_revert(&self, c: &Commit) -> Plan {
        let mut after = made(format!("Revert \"{}\"", c.subject));
        after.names = vec![(self.branch(), true)];
        let mark = |l: Line| if l.id == c.short() { Line { mark: Mark::Touched, ..l } } else { l };
        let mut now: Vec<Line> = self.recent.iter().take(MOST).map(|c| self.known(Mark::Same, c)).map(mark).collect();
        if !now.iter().any(|l| l.id == c.short()) {
            now.truncate(MOST - 1);
            now.push(line(Mark::Touched, c));
        }
        let mut rest = now.clone();
        rest.iter_mut().for_each(|l| l.names.retain(|n| !n.1));
        let merge: &[&str] = if c.is_merge() { &["-m", "1"] } else { &[] };
        let commands = vec![command(&[&["revert", "--no-edit"][..], merge, &[c.short()]].concat())];
        Plan { now, after: [vec![after], rest].concat(), commands }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shell_gets_every_part_as_it_is() {
        assert_eq!(command(&["switch", "-c", "fix/a-1"]), "git switch -c fix/a-1");
        assert_eq!(
            command(&["add", "--", "a b.txt", "it's", "$HOME", ""]),
            "git add -- 'a b.txt' 'it'\\''s' '$HOME' ''"
        );
        assert_eq!(command(&["add", "~x"]), "git add '~x'");
        assert_eq!(paths(&[&"a*".into()]), None);
        assert_eq!(paths(&[&":x".into()]), None);
    }
}
