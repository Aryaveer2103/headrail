use crate::common::*;
use perch_core::branch::{Branch, Changes, Merged};
use perch_core::conflict::Side;
use perch_core::repo::Operation;
use perch_core::{Cancel, Kind};

impl TestRepo {
    pub fn branch(&self, name: &str) -> Branch {
        self.repo()
            .branches()
            .unwrap()
            .into_iter()
            .find(|b| b.name == name)
            .unwrap_or_else(|| panic!("no branch {name}"))
    }
    fn switch(&self, name: &str, c: Changes) -> perch_core::Result<Option<perch_core::snapshot::Point>> {
        self.repo().switch(&self.branch(name), c, &self.cache, &Cancel::new(), &mut |_| {})
    }
    fn merge(&self, name: &str) -> perch_core::Result<Merged> {
        self.repo().merge(&self.branch(name), &self.cache, &Cancel::new(), &mut |_| {}).map(|(m, _)| m)
    }
    /// main has f=3, other has f=2, both from f=1.
    fn conflicting() -> Self {
        let t = Self::with(&[("f", "1\n"), ("g", "1\n")]);
        t.git(&["switch", "-qc", "other"]);
        t.write("f", "2\n");
        t.write("clean", "from other\n");
        t.git(&["rm", "-q", "g"]);
        t.commit_all("theirs");
        t.git(&["switch", "-q", "main"]);
        t.write("f", "3\n");
        t.write("g", "3\n");
        t.commit_all("ours");
        t
    }
}

#[test]
fn create_rename_delete_and_bring_back() {
    let t = TestRepo::with(&[("a", "1\n")]);
    let r = t.repo();
    t.write("a", "2\n");
    let c = Cancel::new();
    assert!(r.create_branch("feature/x", None, &t.cache, &c).unwrap().is_some());
    assert_eq!(t.read("a"), "2\n");
    t.commit_all("only here");
    for bad in ["-x", "a..b", "HEAD", "a b", "feature/x", ""] {
        assert_eq!(r.create_branch(bad, None, &t.cache, &c).unwrap_err().kind, Kind::Invalid, "{bad}");
    }
    r.rename_branch("feature/x", "y").unwrap();
    assert!(r.delete_branch(&t.branch("y")).is_err(), "it is checked out");
    t.switch("main", Changes::Bring).unwrap();
    assert!(!r.is_merged("y").unwrap());
    let tip = t.branch("y").commit;
    r.delete_branch(&t.branch("y")).unwrap();
    t.git(&["reflog", "expire", "--expire=now", "--all"]);
    t.git(&["gc", "-q", "--prune=now"]);
    r.bring_back_branch(&r.deleted_branches().unwrap()[0]).unwrap();
    assert_eq!(t.branch("y").commit, tip);
    assert!(r.deleted_branches().unwrap().is_empty());
    r.create_branch("z", Some("main"), &t.cache, &c).unwrap();
    assert!(r.is_merged("z").unwrap());
}

#[test]
fn a_branch_in_a_repo_without_commits() {
    let t = TestRepo::empty();
    t.write("a", "1");
    t.repo().create_branch("start", None, &t.cache, &Cancel::new()).unwrap();
    assert_eq!(t.status().branch(), Some("start"));
    assert_eq!(t.read("a"), "1");
}

#[test]
fn switching_brings_changes_or_stashes_them() {
    let t = TestRepo::with(&[("a", "1\n"), ("b", "1\n")]);
    t.git(&["branch", "other"]);
    t.write("a", "2\n");
    t.write("new", "n\n");
    let before = t.everything();
    t.switch("other", Changes::Bring).unwrap();
    assert_eq!(t.everything(), before);
    t.switch("main", Changes::Stash).unwrap();
    assert_eq!(t.names(), Vec::<String>::new());
    let r = t.repo();
    let s = r.stashes().unwrap();
    assert_eq!(s[0].title, "Changes on other");
    r.bring_back(&s[0], false, &t.cache, &Cancel::new()).unwrap();
    assert_eq!(t.everything(), before);
    assert!(r.stashes().unwrap().is_empty());
}

#[test]
fn a_switch_that_would_overwrite_does_nothing() {
    let t = TestRepo::with(&[("a", "1\n"), (".gitignore", "local.env\n")]);
    t.git(&["switch", "-qc", "other"]);
    t.write("a", "other\n");
    t.git(&["add", "-f", "a"]);
    t.write("local.env", "from other\n");
    t.git(&["add", "-f", "local.env"]);
    t.commit_all("x");
    t.git(&["switch", "-q", "main"]);
    // An ignored file is overwritten by plain git without a word.
    t.write("local.env", "my secret\n");
    assert_eq!(t.switch("other", Changes::Bring).unwrap_err().kind, Kind::WouldOverwrite);
    assert_eq!(t.read("local.env"), "my secret\n");
    assert_eq!(t.merge("other").unwrap_err().kind, Kind::WouldOverwrite);
    assert_eq!(t.read("local.env"), "my secret\n");

    t.write("a", "mine\n");
    assert_eq!(t.switch("other", Changes::Bring).unwrap_err().kind, Kind::WouldOverwrite);
    // Stashing first cannot help with the ignored file. The stash comes back.
    assert!(t.switch("other", Changes::Stash).is_err());
    assert_eq!((t.read("a"), t.status().branch()), ("mine\n".into(), Some("main")));
    assert!(t.repo().stashes().unwrap().is_empty());
}

#[test]
fn merging_without_conflicts() {
    let t = TestRepo::with(&[("a", "1\n")]);
    t.git(&["switch", "-qc", "other"]);
    t.write("b", "1\n");
    t.commit_all("b");
    t.git(&["switch", "-q", "main"]);
    t.write("c", "1\n");
    t.commit_all("c");
    t.write("dirty", "keep\n");
    assert_eq!(t.merge("other").unwrap(), Merged::Done);
    assert_eq!(t.merge("other").unwrap(), Merged::AlreadyUpToDate);
    assert_eq!(t.git(&["log", "-1", "--format=%s"]), "Merge other into main");
    assert_eq!(t.read("dirty"), "keep\n");
}

#[test]
fn conflicts_are_solved_and_committed() {
    let t = TestRepo::conflicting();
    let r = t.repo();
    let c = Cancel::new();
    assert_eq!(t.merge("other").unwrap(), Merged::Conflicts);
    let s = r.sides();
    assert_eq!((s.first.as_str(), s.second.as_str()), ("main (yours)", "other (theirs)"));
    assert!(r.has_conflict_marks(&t.file("f")).unwrap());
    assert_eq!(r.continue_operation(&c, &mut |_| {}).unwrap_err().kind, Kind::Conflict);
    r.choose_side(&t.file("f"), Side::Second, &t.cache, &c).unwrap();
    assert_eq!(t.read("f"), "2\n");
    r.choose_side(&t.file("g"), Side::Second, &t.cache, &c).unwrap();
    assert!(!t.path("g").exists());
    assert!(r.continue_operation(&c, &mut |_| {}).unwrap());
    assert_eq!(t.git(&["rev-list", "--count", "--merges", "HEAD"]), "1");
    assert_eq!(t.git(&["ls-tree", "--name-only", "HEAD"]), "clean\nf");
    assert!(t.names().is_empty() && r.operation().is_none());
}

#[test]
fn a_merge_can_be_committed_from_the_changes_view_with_everything_in_it() {
    let t = TestRepo::conflicting();
    t.merge("other").unwrap();
    t.write("f", "both\n");
    t.repo().mark_solved(&t.file("f")).unwrap();
    t.repo().choose_side(&t.file("g"), Side::First, &t.cache, &Cancel::new()).unwrap();
    // "clean" came from the other branch and must not be lost.
    t.commit_files(&["f"], "merged", false).unwrap();
    assert_eq!(t.git(&["ls-tree", "--name-only", "HEAD"]), "clean\nf\ng");
    assert_eq!(t.git(&["log", "-1", "--format=%P"]).split(' ').count(), 2);
}

#[test]
fn stopping_a_merge_can_be_undone() {
    let t = TestRepo::conflicting();
    let before = t.everything();
    t.merge("other").unwrap();
    t.write("f", "hours of work\n");
    let p = t.repo().abort_operation(&t.cache, &Cancel::new()).unwrap();
    assert_eq!(t.everything(), before);
    t.restore(&p);
    assert_eq!(t.read("f"), "hours of work\n");
}

#[test]
fn revert_and_cherry_pick() {
    let t = TestRepo::conflicting();
    let r = t.repo();
    let c = Cancel::new();
    let log = |b: &str| r.log(b, 0, 10, &c).unwrap();
    let ours = log("main")[0].clone();
    r.revert(&ours, &t.cache, &c, &mut |_| {}).unwrap();
    assert_eq!(t.read("f"), "1\n");
    let theirs = log("other")[0].clone();
    assert_eq!(r.cherry_pick(&theirs, &t.cache, &c, &mut |_| {}).unwrap().0, Merged::Done);
    assert_eq!(t.read("f"), "2\n");
    let e = r.cherry_pick(&theirs, &t.cache, &c, &mut |_| {}).unwrap_err();
    assert_eq!((e.kind, r.operation()), (Kind::Invalid, None));
    assert_eq!(r.revert(&ours, &t.cache, &c, &mut |_| {}).unwrap().0, Merged::Conflicts);
    assert_eq!(r.operation(), Some(Operation::Revert));
    r.abort_operation(&t.cache, &c).unwrap();
    assert_eq!(t.read("f"), "2\n");
}

#[test]
fn history_search_files_and_tags() {
    let t = TestRepo::with(&[("a.txt", "1\n2\n3\n4\n5\n")]);
    t.git(&["mv", "a.txt", "b.txt"]);
    t.write("n", "1\n");
    t.git(&["-c", "user.name=Zoë", "add", "-A"]);
    t.git(&["-c", "user.name=Zoë", "commit", "-qm", "Rename it\n\nBecause of [x]"]);
    let r = t.repo();
    let c = Cancel::new();
    let l = r.log("HEAD", 0, 10, &c).unwrap();
    assert_eq!((l.len(), l[0].author.as_str(), l[0].body.as_str()), (2, "Zoë", "Because of [x]"));
    let files = r.commit_files(&l[0], &c).unwrap();
    assert_eq!(files[0].old_path, Some("a.txt".into()));
    assert!(r.commit_diff(&l[0], &files[1], 1 << 20, &c).unwrap().text().is_some());
    assert_eq!(r.commit_files(&l[1], &c).unwrap().len(), 1, "the first commit has files too");
    for q in ["rename", "ZOË", "[X]", &l[0].id[..8]] {
        assert_eq!(r.search_log("HEAD", q, 50, &c).unwrap(), l[..1], "{q}");
    }
    r.create_tag("v1", &l[1].id, "").unwrap();
    r.create_tag("v2", &l[0].id, "notes").unwrap();
    assert!(r.create_tag("v1", &l[0].id, "").is_err() && r.create_tag("-d", &l[0].id, "").is_err());
    assert_eq!(r.log("HEAD", 1, 1, &c).unwrap()[0].tags, ["v1"]);
    r.delete_tag("v1").unwrap();
    assert!(!r.is_pushed(&l[0].id).unwrap());
}

#[test]
fn choosing_a_side_can_be_undone() {
    let t = TestRepo::conflicting();
    let (r, c) = (t.repo(), Cancel::new());
    assert_eq!(t.merge("other").unwrap(), Merged::Conflicts);
    let odd = |t: &TestRepo| t.status().files.iter().map(|f| (f.path.to_string(), f.change)).collect::<Vec<_>>();
    let (files, before) = (t.everything(), odd(&t));
    for name in ["f", "g"] {
        for side in [Side::First, Side::Second] {
            let p = r.choose_side(&t.file(name), side, &t.cache, &c).unwrap();
            assert_ne!(odd(&t), before);
            r.reopen_conflict(&name.into(), &p, &t.cache, &c).unwrap();
            assert_eq!(odd(&t), before, "{name}");
            assert_eq!(t.everything(), files, "{name}");
        }
    }
}
