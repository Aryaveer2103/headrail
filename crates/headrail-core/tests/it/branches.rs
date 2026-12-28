use crate::common::*;
use headrail_core::branch::{Branch, Changes, Merged};
use headrail_core::conflict::Side;
use headrail_core::repo::Operation;
use headrail_core::{Cancel, Kind};

impl TestRepo {
    pub fn branch(&self, name: &str) -> Branch {
        self.repo()
            .branches()
            .unwrap()
            .into_iter()
            .find(|b| b.name == name)
            .unwrap_or_else(|| panic!("no branch {name}"))
    }
    fn switch(&self, name: &str, c: Changes) -> headrail_core::Result<Option<headrail_core::snapshot::Point>> {
        self.repo().switch(&self.branch(name), c, &self.cache, &Cancel::new(), &mut |_| {})
    }
    fn merge(&self, name: &str) -> headrail_core::Result<Merged> {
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
        assert_eq!(
            r.search_log(headrail_core::history::Start::One("HEAD"), q, &Default::default(), 50, &c).unwrap(),
            l[..1],
            "{q}"
        );
    }
    r.create_tag("v1", &l[1].id, "").unwrap();
    r.create_tag("v2", &l[0].id, "notes").unwrap();
    assert!(r.create_tag("v1", &l[0].id, "").is_err() && r.create_tag("-d", &l[0].id, "").is_err());
    assert_eq!(r.log("HEAD", 1, 1, &c).unwrap()[0].tags, ["v1"]);
    r.delete_tag("v1").unwrap();
    assert!(!r.is_pushed(&l[0].id).unwrap());
    assert!(r.is_on_this_branch(&l[1].id).unwrap());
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

#[test]
fn the_graph_joins_every_commit_to_its_parents() {
    use headrail_core::graph::{Lanes, NameKind};
    let t = TestRepo::with(&[("a", "0\n")]);
    let (r, c) = (t.repo(), Cancel::new());
    // Four branches that grow and merge without any order.
    let mut x = 7_u32;
    let mut pick = |n: u32| {
        x = x.wrapping_mul(1_103_515_245).wrapping_add(12345);
        (x >> 16) % n
    };
    let tree = t.git(&["rev-parse", "HEAD^{tree}"]).trim().to_owned();
    let mut tips = vec![t.git(&["rev-parse", "HEAD"]).trim().to_owned(); 4];
    for i in 0..120 {
        let at = pick(4) as usize;
        let mut args = vec!["commit-tree".to_owned(), tree.clone(), "-m".into(), format!("n{i}"), "-p".into()];
        args.push(tips[at].clone());
        let other = &tips[pick(4) as usize];
        if pick(3) == 0 && *other != tips[at] {
            args.extend(["-p".into(), other.clone()]);
        }
        tips[at] = t.git(&args.iter().map(String::as_str).collect::<Vec<_>>()).trim().to_owned();
    }
    for (i, id) in tips.iter().enumerate() {
        t.git(&["update-ref", &format!("refs/heads/b{i}"), id]);
    }
    t.git(&["tag", "-a", "-m", "x", "v1", &tips[1]]);
    t.git(&["tag", "a-file", "HEAD:a"]);
    t.git(&["update-ref", "refs/remotes/origin/b2", &tips[2]]);
    t.git(&["update-ref", "refs/headrail/recovery/1-aaaaaaaa", &tree_commit(&t, &tree)]);

    let now = r.tips().unwrap();
    let names = |id: &str| now.names[id].iter().map(|n| (n.kind, n.name.as_str())).collect::<Vec<_>>();
    assert_eq!(names(&tips[1]), [(NameKind::Branch, "b1"), (NameKind::Tag, "v1")]);
    assert_eq!(names(&tips[2]), [(NameKind::Branch, "b2"), (NameKind::Server, "origin/b2")]);
    assert_eq!(names(now.head.as_ref().unwrap()), [(NameKind::Current, "main")]);
    assert!(now.has_other_branches());
    let one = TestRepo::with(&[("a", "0\n")]);
    one.git(&["update-ref", "refs/remotes/origin/main", "HEAD"]);
    assert!(!one.repo().tips().unwrap().has_other_branches());
    let all = r.log_all(&now, 0, 1000, &c).unwrap();
    assert_eq!(all.len(), 121, "all commits once, and nothing that Headrail keeps for itself");
    assert!(all.iter().all(|c| c.subject != "hidden"));
    let mut pages = Vec::new();
    while let Some(p) = Some(r.log_all(&now, pages.len(), 37, &c).unwrap()).filter(|p| !p.is_empty()) {
        pages.extend(p);
    }
    assert_eq!(pages, all);

    // Follow each line down: it must end at the parent, and only there.
    let mut lanes = Lanes::default();
    let mut open: Vec<(u16, Vec<String>)> = Vec::new();
    for commit in &all {
        let row = lanes.push(&commit.id, &commit.parents);
        let mut above: Vec<u16> = row.above.iter().map(|e| e.lane).collect();
        above.sort_unstable();
        let mut mine: Vec<u16> = open.iter().filter(|o| o.1.contains(&commit.id)).map(|o| o.0).collect();
        mine.sort_unstable();
        assert_eq!(above, mine, "{}", commit.subject);
        open.retain(|o| !o.1.contains(&commit.id));
        let mut past: Vec<u16> = row.past.iter().map(|e| e.lane).collect();
        past.sort_unstable();
        let mut rest: Vec<u16> = open.iter().map(|o| o.0).collect();
        rest.sort_unstable();
        assert_eq!(past, rest, "{}", commit.subject);
        assert_eq!(row.below.len(), commit.parents.len());
        for (e, p) in row.below.iter().zip(&commit.parents) {
            match open.iter_mut().find(|o| o.0 == e.lane) {
                Some(o) => assert!(o.1.contains(p), "two parents in one lane"),
                None => open.push((e.lane, vec![p.clone()])),
            }
        }
    }
    assert!(open.is_empty(), "lines without an end");
}

fn tree_commit(t: &TestRepo, tree: &str) -> String {
    t.git(&["commit-tree", tree, "-m", "hidden"]).trim().to_owned()
}

#[test]
fn recent_branches_know_how_far_the_server_is() {
    let t = TestRepo::with(&[("a", "1\n")]);
    let server = t.root.parent().unwrap().join("server.git");
    t.git(&["init", "-q", "--bare", server.to_str().unwrap()]);
    t.git(&["remote", "add", "origin", server.to_str().unwrap()]);
    t.git(&["push", "-qu", "origin", "main"]);
    t.git(&["branch", "plain", "--no-track"]);
    t.git(&["switch", "-qc", "both", "--track", "origin/main"]);
    t.write("a", "2\n");
    t.commit_all("mine");
    t.git(&["switch", "-q", "main"]);
    for i in 0..2 {
        t.write("b", format!("{i}\n"));
        t.commit_all("more");
    }
    t.git(&["push", "-q"]);
    let all = t.repo().recent_branches(9).unwrap();
    let of = |name: &str| all.iter().find(|n| n.branch.name == name).unwrap();
    assert_eq!((of("both").ahead, of("both").behind), (1, 2));
    assert_eq!((of("main").ahead, of("main").behind, of("main").branch.current), (0, 0, true));
    assert_eq!((of("plain").ahead, of("plain").behind, of("plain").branch.upstream.clone()), (0, 0, None));
    assert_eq!(t.repo().recent_branches(2).unwrap().len(), 2);
}

#[test]
fn one_side_for_one_place_leaves_the_rest_alone() {
    let ten = |a: &str, b: &str| format!("{a}\n1\n2\n3\n4\n5\n6\n7\n8\n9\n{b}\n");
    let t = TestRepo::with(&[("f", &ten("top", "end"))]);
    t.git(&["switch", "-qc", "other"]);
    t.write("f", ten("top other", "end other"));
    t.commit_all("theirs");
    t.git(&["switch", "-q", "main"]);
    t.write("f", ten("top main", "end main"));
    t.commit_all("ours");
    assert_eq!(t.merge("other").unwrap(), Merged::Conflicts);
    let (r, c) = (t.repo(), Cancel::new());
    let before = t.read("f");
    let diff = || r.diff_file(&t.file("f"), 1 << 20, &c).unwrap();
    let d = diff();
    let d = d.text().unwrap();
    assert_eq!(d.hunks.len(), 2);
    let (point, left) = r.choose_side_in(&t.file("f"), d, 1, Side::Second, &t.cache, &c).unwrap();
    assert_eq!(left, 1);
    let now = t.read("f");
    assert!(now.starts_with("<<<<<<< ") && now.ends_with("9\nend other\n"), "{now}");
    // What the user saw is old now, so nothing happens.
    let e = r.choose_side_in(&t.file("f"), d, 1, Side::First, &t.cache, &c).unwrap_err();
    assert_eq!((e.kind, t.read("f")), (Kind::ChangedMeanwhile, now));
    // It can be undone, and the file is still a conflict.
    r.restore(&point, Some(&["f".into()]), &t.cache, &c).unwrap();
    assert_eq!(t.read("f"), before);
    for left in [1, 0] {
        let d = diff();
        assert_eq!(r.choose_side_in(&t.file("f"), d.text().unwrap(), 0, Side::First, &t.cache, &c).unwrap().1, left);
    }
    assert_eq!(t.read("f"), ten("top main", "end main"));
    assert!(matches!(t.file("f").change, headrail_core::status::Change::Conflicted(_)));
}

#[test]
fn commits_are_found_by_the_files_they_changed() {
    use headrail_core::history::Start;
    let t = TestRepo::with(&[("src/Cart.ts", "1\n")]);
    t.write("a*b.txt", "1\n");
    t.commit_all("Second");
    t.write("axb.txt", "1\n");
    t.commit_all("Third");
    let (r, c) = (t.repo(), Cancel::new());
    let ids: Vec<String> = r.log("HEAD", 0, 9, &c).unwrap().into_iter().map(|c| c.id).collect();
    for start in [Start::One("HEAD"), Start::All(&ids[..1])] {
        let find = |text: &str| {
            let mut v: Vec<_> = r.search_files(start, text, 50, &c).unwrap().into_iter().collect();
            v.sort_by_key(|x| ids.iter().position(|i| i == x));
            v
        };
        assert_eq!(find("src/cart"), ids[2..]);
        assert_eq!(find("CART.TS"), ids[2..]);
        // A star in the text is a star, and nothing here is an option.
        assert_eq!(find("a*b"), ids[1..2]);
        assert_eq!(find(".txt"), ids[..2]);
        assert!(find("--all").is_empty() && find("x").is_empty() && find(":(top)").is_empty());
        let also = r.search_files(start, "cart", 50, &c).unwrap();
        let all = r.search_log(start, "third", &also, 50, &c).unwrap();
        assert_eq!(all.iter().map(|c| c.subject.as_str()).collect::<Vec<_>>(), ["Third", "first"]);
    }
}

#[test]
fn a_commit_knows_how_many_lines_changed_in_each_file() {
    let t = TestRepo::with(&[("a b.txt", "1\n2\n"), ("old.txt", "1\n2\n3\n4\n5\n6\n7\n8\n")]);
    t.write("a b.txt", "1\n3\n4\n");
    t.git(&["mv", "old.txt", "new\tname.txt"]);
    t.write("new\tname.txt", "1\n2\n3\n4\n5\n6\n7\n8\n9\n");
    t.write("pic.bin", [0u8, 1, 2, 0]);
    t.write("empty.txt", "");
    t.commit_all("Many");
    let (r, c) = (t.repo(), Cancel::new());
    let l = r.log("HEAD", 0, 2, &c).unwrap();
    let got = r.commit_counts(&l[0], &c).unwrap();
    let mut got: Vec<_> = got.into_iter().map(|(p, n)| (p.to_string(), n)).collect();
    got.sort();
    let want = [("a b.txt", (2, 1)), ("empty.txt", (0, 0)), ("new\tname.txt", (1, 0))];
    assert_eq!(got, want.map(|(p, n)| (headrail_core::RepoPath::new(p.as_bytes()).to_string(), n)));
    // The first commit has nothing before it.
    assert_eq!(r.commit_counts(&l[1], &c).unwrap().len(), 2);
}
