//! For every item of Recover: make the exact mess, fix it, undo the fix.

use crate::common::TestRepo;
use headrail_core::branch::{Branch, Merged};
use headrail_core::commit::Pick;
use headrail_core::fix::{Fixed, Target};
use headrail_core::snapshot::PointKind;
use headrail_core::trouble::{Fit, Look, Trouble};
use headrail_core::{Cancel, Kind, RepoPath, Result};

/// A repo with two commits on a server, and an empty branch "other".
fn repo() -> TestRepo {
    let t = TestRepo::with(&[("a.txt", "1\n2\n3\n4\n5\n6\n7\n8\n9\n"), ("b.txt", "b\n")]);
    t.write("c.txt", "c\n");
    t.commit_all("second");
    t.git(&["init", "-q", "--bare", "../server.git"]);
    t.git(&["remote", "add", "origin", "../server.git"]);
    t.git(&["push", "-qu", "origin", "main"]);
    t.git(&["branch", "other"]);
    t
}

/// Work that is not committed and must survive everything.
fn dirty(t: &TestRepo) {
    t.write("b.txt", "staged\n");
    t.git(&["add", "b.txt"]);
    t.write("b.txt", "staged\nand more\n");
    t.write("new file.txt", "new\n");
}

fn refs(t: &TestRepo) -> String {
    let all = t.git(&["for-each-ref", "--format=%(refname) %(objectname)"]);
    // Git itself notes the server's main branch on the first fetch.
    all.lines()
        .filter(|l| !l.starts_with("refs/headrail") && !l.starts_with("refs/remotes/origin/HEAD"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Everything that a user could notice.
#[derive(Debug, PartialEq)]
struct State {
    files: Vec<String>,
    index: String,
    status: String,
    head: String,
    refs: String,
    operation: Option<headrail_core::repo::Operation>,
}

fn state(t: &TestRepo) -> State {
    State {
        files: t.everything().iter().map(|e| format!("{e:?}")).collect(),
        index: t.git(&["ls-files", "-s"]),
        status: t.git(&["status", "--porcelain"]),
        head: std::fs::read_to_string(t.path(".git/HEAD")).unwrap(),
        refs: refs(t),
        operation: t.repo().operation(),
    }
}

fn look(t: &TestRepo) -> Look {
    t.repo().look_for_trouble(false, &Cancel::new()).unwrap()
}

fn fit(l: &Look, t: Trouble) -> Fit {
    l.findings.iter().find(|f| f.trouble == t).unwrap().fit
}

fn what(l: &Look, t: Trouble) -> &str {
    &l.findings.iter().find(|f| f.trouble == t).unwrap().what
}

fn short(l: &Look, t: Trouble) -> &str {
    &l.findings.iter().find(|f| f.trouble == t).unwrap().short
}

fn undo(t: &TestRepo, f: &Fixed) -> Result<()> {
    t.repo().undo_fix(f.undo.as_ref().unwrap(), &t.cache, &Cancel::new())
}

fn branch(t: &TestRepo, name: &str) -> Branch {
    t.repo().branches().unwrap().into_iter().find(|b| b.name == name).unwrap()
}

fn log(t: &TestRepo, from: &str) -> Vec<String> {
    t.git(&["log", "--format=%s", from]).lines().map(str::to_owned).collect()
}

fn work(t: &TestRepo) {
    t.write("a.txt", "one\n2\n3\n4\n5\n6\n7\n8\n9\n");
    t.commit_all("mine 1");
    t.write("d.txt", "d\n");
    t.commit_all("mine 2");
}

#[test]
fn nothing_is_wrong_and_headrail_says_so() {
    let t = repo();
    let l = look(&t);
    let likely: Vec<_> = l.findings.iter().filter(|f| f.fit == Fit::Likely).map(|f| f.trouble).collect();
    assert_eq!(likely, []);
    assert_eq!(l.findings.len(), Trouble::ALL.len());
    // A repo without any commit is no problem either.
    let l = look(&TestRepo::empty());
    assert!(l.findings.iter().all(|f| f.fit == Fit::No), "{:?}", l.findings);
}

#[test]
fn wrong_branch_to_a_new_one() {
    let t = repo();
    work(&t);
    dirty(&t);
    let (before, files) = (state(&t), t.everything());
    let l = look(&t);
    assert_eq!((fit(&l, Trouble::WrongBranch), l.own.len()), (Fit::Likely, 2));
    assert_eq!(short(&l, Trouble::WrongBranch), "main has 2 commits that aren\u{2019}t pushed");
    let f = t.repo().move_commits(2, &Target::New("feature/x"), &t.cache, &Cancel::new()).unwrap();
    assert_eq!(log(&t, "main"), ["second", "first"]);
    assert_eq!(log(&t, "HEAD"), ["mine 2", "mine 1", "second", "first"]);
    assert_eq!(t.git(&["branch", "--show-current"]), "feature/x");
    assert_eq!(t.everything(), files);
    assert_eq!(t.git(&["ls-files", "-s"]), before.index);
    undo(&t, &f).unwrap();
    assert_eq!(state(&t), before);
}

#[test]
fn wrong_branch_to_one_that_exists() {
    let t = repo();
    t.git(&["switch", "-q", "other"]);
    t.write("o.txt", "o\n");
    t.commit_all("theirs");
    t.git(&["switch", "-q", "main"]);
    work(&t);
    t.write("new file.txt", "new\n");
    t.write("b.txt", "changed\n");
    let before = state(&t);
    // Only the newest of the two.
    let f = t.repo().move_commits(1, &Target::Existing(&branch(&t, "other")), &t.cache, &Cancel::new()).unwrap();
    assert_eq!(log(&t, "main"), ["mine 1", "second", "first"]);
    assert_eq!(log(&t, "HEAD"), ["mine 2", "theirs", "second", "first"]);
    assert_eq!(
        (t.read("b.txt"), t.read("new file.txt"), t.read("o.txt")),
        ("changed\n".into(), "new\n".into(), "o\n".into())
    );
    assert!(!t.read("a.txt").starts_with("one"));
    undo(&t, &f).unwrap();
    assert_eq!(state(&t), before);
}

#[test]
fn wrong_branch_that_does_not_fit_changes_nothing() {
    let t = repo();
    t.git(&["switch", "-q", "other"]);
    t.write("a.txt", "eins\n2\n3\n4\n5\n6\n7\n8\n9\n");
    t.commit_all("theirs");
    t.git(&["switch", "-q", "main"]);
    work(&t);
    let before = state(&t);
    let go = |n| t.repo().move_commits(n, &Target::Existing(&branch(&t, "other")), &t.cache, &Cancel::new());
    let e = go(2).unwrap_err();
    assert_eq!(e.kind, Kind::Conflict);
    assert!(e.message.contains("a.txt") && e.message.contains("Nothing has changed"), "{}", e.message);
    // An uncommitted change is in the way of switching.
    t.git(&["switch", "-q", "other"]);
    t.write("b.txt", "theirs\n");
    t.commit_all("theirs too");
    t.git(&["switch", "-q", "main"]);
    t.write("b.txt", "not committed\n");
    let dirty = state(&t);
    let e = go(1).unwrap_err();
    assert_eq!(e.kind, Kind::WouldOverwrite, "{e:?}");
    assert_eq!(state(&t), dirty);
    // More than what is not pushed.
    assert_eq!(go(3).unwrap_err().kind, Kind::Unsupported);
    assert_eq!(go(0).unwrap_err().kind, Kind::Unsupported);
    assert_ne!(before, dirty);
}

#[test]
fn undo_says_no_after_something_else_happened() {
    let t = repo();
    work(&t);
    let f = t.repo().move_commits(1, &Target::New("x"), &t.cache, &Cancel::new()).unwrap();
    t.write("later.txt", "later\n");
    t.commit_all("later");
    let now = state(&t);
    assert_eq!(undo(&t, &f).unwrap_err().kind, Kind::ChangedMeanwhile);
    assert_eq!(state(&t), now);
    // The same after a push, or the server would keep another version.
    t.git(&["switch", "-q", "main"]);
    let f = t.repo().change_last(&[], "better", &t.cache, &Cancel::new(), &mut |_| {}).unwrap();
    t.git(&["push", "-q"]);
    let now = state(&t);
    let e = undo(&t, &f).unwrap_err();
    assert!(e.message.contains("pushed"), "{}", e.message);
    assert_eq!(state(&t), now);
}

#[test]
fn forgotten_file_and_wrong_message() {
    let t = repo();
    work(&t);
    dirty(&t);
    let before = state(&t);
    let l = look(&t);
    assert_eq!((fit(&l, Trouble::ForgotFile), fit(&l, Trouble::WrongMessage)), (Fit::Likely, Fit::Possible));
    assert_eq!(short(&l, Trouble::ForgotFile), "2 files changed and not committed");
    let file = t.file("new file.txt");
    let pick = [Pick { file: &file, lines: None }];
    let f = t.repo().change_last(&pick, "Right words", &t.cache, &Cancel::new(), &mut |_| {}).unwrap();
    assert_eq!(log(&t, "HEAD"), ["Right words", "mine 1", "second", "first"]);
    assert_eq!(t.git(&["show", "--format=", "--name-only"]), "d.txt\nnew file.txt");
    assert_eq!(t.read("b.txt"), "staged\nand more\n");
    undo(&t, &f).unwrap();
    assert_eq!(state(&t), before);
    let e = t.repo().change_last(&[], "mine 2", &t.cache, &Cancel::new(), &mut |_| {}).unwrap_err();
    assert_eq!(e.kind, Kind::Invalid);
    // Never one that others have.
    t.git(&["push", "-q"]);
    let l = look(&t);
    assert_eq!((fit(&l, Trouble::ForgotFile), l.can_amend), (Fit::No, false));
    assert_eq!(fit(&l, Trouble::WrongMessage), Fit::No);
    let e = t.repo().change_last(&[], "x", &t.cache, &Cancel::new(), &mut |_| {}).unwrap_err();
    assert_eq!(e.kind, Kind::Unsupported);
}

#[test]
fn commits_back_as_changes() {
    let t = repo();
    work(&t);
    dirty(&t);
    let before = state(&t);
    let f = t.repo().take_back(2, &t.cache, &Cancel::new()).unwrap();
    assert_eq!(f.messages, ["mine 2", "mine 1"]);
    assert_eq!(log(&t, "HEAD"), ["second", "first"]);
    assert_eq!(state(&t).files, before.files);
    assert!(t.names().contains(&"d.txt".to_owned()) && t.names().contains(&"a.txt".to_owned()));
    undo(&t, &f).unwrap();
    assert_eq!(state(&t), before);
}

#[test]
fn deleted_files_come_back() {
    let t = repo();
    dirty(&t);
    std::fs::remove_file(t.path("a.txt")).unwrap();
    std::fs::remove_file(t.path("c.txt")).unwrap();
    let before = state(&t);
    let l = look(&t);
    assert_eq!((fit(&l, Trouble::LostWork), l.deleted.len()), (Fit::Likely, 2));
    let f = t.repo().bring_back_files(&l.deleted, &t.cache, &Cancel::new()).unwrap();
    assert_eq!((t.read("c.txt"), t.read("b.txt")), ("c\n".into(), "staged\nand more\n".into()));
    undo(&t, &f).unwrap();
    assert_eq!(state(&t), before);
}

#[test]
fn discarded_work_comes_back() {
    let t = repo();
    t.write("a.txt", "hours of work\n");
    t.write("new.txt", "more hours\n");
    t.write("b.txt", "discarded too\n");
    let r = t.repo();
    r.discard_files(&[t.file("a.txt"), t.file("new.txt"), t.file("b.txt")], &t.cache, &Cancel::new()).unwrap();
    // Work that began after that must not be replaced without a word.
    t.write("b.txt", "newer\n");
    t.write("later.txt", "later\n");
    let before = state(&t);
    let l = look(&t);
    assert_eq!(fit(&l, Trouble::LostWork), Fit::Likely);
    let list = r.differs_from(&l.points[0], &t.cache, &Cancel::new()).unwrap();
    let names: Vec<(String, bool)> = list.iter().map(|(p, newer)| (p.to_string(), *newer)).collect();
    assert_eq!(names, [("a.txt".into(), false), ("b.txt".into(), true), ("new.txt".into(), false)]);
    let safe: Vec<RepoPath> = list.into_iter().filter(|(_, newer)| !newer).map(|(p, _)| p).collect();
    let f = r.bring_back_saved(&l.points[0], &safe, &t.cache, &Cancel::new()).unwrap();
    assert_eq!((t.read("a.txt"), t.read("new.txt")), ("hours of work\n".into(), "more hours\n".into()));
    assert_eq!((t.read("b.txt"), t.read("later.txt")), ("newer\n".into(), "later\n".into()));
    undo(&t, &f).unwrap();
    assert_eq!(state(&t), before);
}

#[test]
fn commits_lost_in_a_terminal_come_back() {
    let t = repo();
    work(&t);
    let tip = t.git(&["rev-parse", "HEAD"]);
    t.git(&["reset", "-q", "--hard", "HEAD~2"]);
    let before = state(&t);
    let l = look(&t);
    assert_eq!(fit(&l, Trouble::LostWork), Fit::Likely);
    assert_eq!(l.lost.iter().map(|c| &c.id).collect::<Vec<_>>(), [&tip]);
    let f = t.repo().bring_back_commit(&tip, "found").unwrap();
    assert_eq!(log(&t, "found"), ["mine 2", "mine 1", "second", "first"]);
    undo(&t, &f).unwrap();
    assert_eq!(state(&t), before);
}

#[test]
fn a_merged_branch_that_was_deleted_is_no_trouble() {
    let t = repo();
    t.git(&["switch", "-q", "-c", "done"]);
    t.commit_all("done");
    t.git(&["switch", "-q", "main"]);
    t.git(&["merge", "-q", "--no-ff", "-m", "Merge done", "done"]);
    t.git(&["branch", "-d", "done"]);
    let l = look(&t);
    // It can still be brought back, but nobody is told that something is wrong.
    assert_eq!(fit(&l, Trouble::DeletedBranch), Fit::Possible);
    assert_eq!(l.gone[0].name, "done");
    // One that is really lost comes first.
    t.git(&["switch", "-q", "-c", "lost"]);
    t.commit_all("lost");
    t.git(&["switch", "-q", "main"]);
    t.git(&["branch", "-D", "lost"]);
    let l = look(&t);
    assert_eq!(fit(&l, Trouble::DeletedBranch), Fit::Likely);
    assert_eq!(l.gone[0].name, "lost");
}

#[test]
fn deleted_branches_come_back() {
    let t = repo();
    for n in ["by-headrail", "by-git", "renamed", "still-here"] {
        t.git(&["switch", "-q", "-c", n]);
        t.commit_all(n);
        t.git(&["switch", "-q", "main"]);
    }
    t.repo().delete_branch(&branch(&t, "by-headrail")).unwrap();
    t.git(&["branch", "-D", "by-git"]);
    t.git(&["switch", "-q", "renamed"]);
    t.git(&["branch", "-m", "renamed", "new-name"]);
    t.git(&["switch", "-q", "main"]);
    let before = state(&t);
    let l = look(&t);
    assert_eq!(fit(&l, Trouble::DeletedBranch), Fit::Likely);
    let mut names: Vec<&str> = l.gone.iter().map(|g| g.name.as_str()).collect();
    names.sort_unstable();
    assert_eq!(names, ["by-git", "by-headrail"]);
    for g in &l.gone {
        let f = t.repo().bring_back_gone(g).unwrap();
        assert_eq!(log(&t, &g.name)[0], g.name);
        undo(&t, &f).unwrap();
        assert_eq!(state(&t), before);
    }
}

/// Somebody else pushes this file to main.
fn somebody_pushes(t: &TestRepo, file: &str, text: &str) {
    if !t.path("../else").exists() {
        t.git(&["clone", "-q", "../server.git", "../else"]);
    }
    std::fs::write(t.path("../else").join(file), text).unwrap();
    t.git(&["-C", "../else", "add", "-A"]);
    t.git(&["-C", "../else", "commit", "-qm", "by somebody"]);
    t.git(&["-C", "../else", "push", "-q"]);
}

#[test]
fn rejected_push() {
    let t = repo();
    work(&t);
    dirty(&t);
    somebody_pushes(&t, "e.txt", "e\n");
    let e = t.repo().push(&Cancel::new(), &mut |_| {}).unwrap_err();
    assert_eq!(e.kind, Kind::Diverged);
    let l = t.repo().look_for_trouble(true, &Cancel::new()).unwrap();
    assert_eq!(fit(&l, Trouble::PushRejected), Fit::Likely);
    // Git never merges while something is staged. Then nothing happens.
    let before = state(&t);
    let e = t.repo().combine_with_server(&t.cache, &Cancel::new(), &mut |_| {}).unwrap_err();
    assert_eq!(e.kind, Kind::WouldOverwrite);
    assert_eq!((state(&t).files, state(&t).index), (before.files, before.index));
    t.git(&["reset", "-q"]);
    let before = state(&t);
    let f = t.repo().combine_with_server(&t.cache, &Cancel::new(), &mut |_| {}).unwrap();
    assert!(!f.conflicts);
    assert_eq!((t.read("e.txt"), t.read("b.txt")), ("e\n".into(), "staged\nand more\n".into()));
    // Going back brings back everything but what we know of the server.
    undo(&t, &f).unwrap();
    let after = state(&t);
    assert_eq!((after.files, after.index, after.head), (before.files, before.index, before.head));
    assert_eq!(log(&t, "HEAD"), ["mine 2", "mine 1", "second", "first"]);
    // And once more, up to the end.
    t.repo().combine_with_server(&t.cache, &Cancel::new(), &mut |_| {}).unwrap();
    t.repo().push(&Cancel::new(), &mut |_| {}).unwrap();
    let e = t.repo().combine_with_server(&t.cache, &Cancel::new(), &mut |_| {}).unwrap_err();
    assert!(e.message.contains("another reason"), "{}", e.message);
}

#[test]
fn rejected_push_with_conflicts_or_own_old_commits() {
    let t = repo();
    work(&t);
    somebody_pushes(&t, "a.txt", "eins\n2\n3\n4\n5\n6\n7\n8\n9\n");
    let before = state(&t);
    let f = t.repo().combine_with_server(&t.cache, &Cancel::new(), &mut |_| {}).unwrap();
    assert!(f.conflicts && f.undo.is_none());
    // Being stuck there is the next item of the list.
    let l = look(&t);
    assert_eq!((l.findings[0].trouble, l.findings[0].fit), (Trouble::Stuck, Fit::Likely));
    assert!(l.findings[1..].iter().all(|f| f.fit == Fit::No));
    t.repo().get_unstuck(&t.cache, &Cancel::new()).unwrap();
    assert_eq!(state(&t).files, before.files);
    // The server has what we changed after pushing it.
    let t = repo();
    work(&t);
    t.git(&["push", "-q"]);
    t.git(&["commit", "-q", "--amend", "-m", "other words"]);
    let before = state(&t);
    let l = look(&t);
    assert_eq!(fit(&l, Trouble::PushRejected), Fit::No);
    assert!(what(&l, Trouble::PushRejected).contains("cannot know"), "{}", what(&l, Trouble::PushRejected));
    assert_eq!(
        t.repo().combine_with_server(&t.cache, &Cancel::new(), &mut |_| {}).unwrap_err().kind,
        Kind::Unsupported
    );
    assert_eq!(state(&t), before);
}

/// A rebase visits the commits of the server, and so does somebody who looks
/// at them. That does not make them ours.
#[test]
fn rejected_push_again_after_visiting_the_commits_of_the_server() {
    let t = repo();
    work(&t);
    t.git(&["config", "pull.rebase", "true"]);
    somebody_pushes(&t, "e.txt", "e\n");
    let before = state(&t);
    let f = t.repo().combine_with_server(&t.cache, &Cancel::new(), &mut |_| {}).unwrap();
    assert_eq!(log(&t, "HEAD"), ["mine 2", "mine 1", "by somebody", "second", "first"]);
    undo(&t, &f).unwrap();
    assert_eq!(state(&t).files, before.files);
    t.git(&["switch", "-q", "--detach", "origin/main"]);
    t.git(&["switch", "-q", "main"]);
    let l = look(&t);
    assert_eq!(fit(&l, Trouble::PushRejected), Fit::Likely, "{}", what(&l, Trouble::PushRejected));
    t.repo().combine_with_server(&t.cache, &Cancel::new(), &mut |_| {}).unwrap();
    t.repo().push(&Cancel::new(), &mut |_| {}).unwrap();
    // What was ours and is on the server still counts, also after all that.
    t.git(&["reset", "-q", "--hard", "HEAD~1"]);
    let l = look(&t);
    assert_eq!(fit(&l, Trouble::PushRejected), Fit::No);
    assert!(t.repo().combine_with_server(&t.cache, &Cancel::new(), &mut |_| {}).is_err());
}

/// main and other change the same line in two files, and each has a file more.
fn two_sides() -> TestRepo {
    let t = repo();
    t.git(&["switch", "-q", "other"]);
    t.write("a.txt", "theirs\n2\n3\n4\n5\n6\n7\n8\n9\n");
    t.write("c.txt", "theirs\n");
    t.write("their file.txt", "x\n");
    t.commit_all("theirs");
    t.git(&["switch", "-q", "main"]);
    t.write("a.txt", "ours\n2\n3\n4\n5\n6\n7\n8\n9\n");
    t.write("c.txt", "ours\n");
    t.write("our file.txt", "x\n");
    t.commit_all("ours");
    t
}

#[test]
fn stuck_in_a_merge_a_copy_or_a_rebase() {
    let start = |t: &TestRepo, how: &str| {
        let args: &[&str] = match how {
            "merge" => &["merge", "-q", "other", "-m", "My own words"],
            "cherry-pick" => &["cherry-pick", "other"],
            "revert" => &["revert", "--no-edit", "HEAD~1"],
            _ => &["rebase", "-q", "other"],
        };
        assert!(!t.try_git(args).0, "{how}");
    };
    for how in ["merge", "cherry-pick", "revert", "rebase"] {
        let t = two_sides();
        if how == "revert" {
            t.write("a.txt", "newer\n2\n3\n4\n5\n6\n7\n8\n9\n");
            t.commit_all("newer");
        }
        if how == "rebase" {
            // The second of three commits is the one that does not fit.
            t.git(&["reset", "-q", "--hard", "HEAD~1"]);
            for (f, c) in [("one.txt", "1\n"), ("c.txt", "ours\n"), ("three.txt", "3\n")] {
                t.write(f, c);
                t.commit_all(f);
            }
        }
        t.write("untracked.txt", "u\n");
        let calm = state(&t);
        start(&t, how);
        // Half of it is settled already.
        t.write("c.txt", "settled\n");
        t.git(&["add", "c.txt"]);
        t.write("a.txt", "half <<<<<<< done\n");
        let stuck = state(&t);
        assert_eq!(fit(&look(&t), Trouble::Stuck), Fit::Likely);
        let f = t.repo().get_unstuck(&t.cache, &Cancel::new()).unwrap();
        // git's --abort leaves files alone that were changed besides.
        assert_eq!(state(&t).refs, calm.refs, "{how}");
        assert_eq!((state(&t).operation, state(&t).head), (None, calm.head.clone()), "{how}");
        assert_eq!(state(&t).status, calm.status, "{how}");
        undo(&t, &f).unwrap_or_else(|e| panic!("{how}: {e:?}"));
        assert_eq!(state(&t), stuck, "{how}");
        if how == "merge" {
            assert!(std::fs::read_to_string(t.path(".git/MERGE_MSG")).unwrap().starts_with("My own words"));
        }
        // It really is alive again, and can be finished.
        t.write("a.txt", "done\n");
        t.git(&["add", "-A"]);
        assert!(t.repo().continue_operation(&Cancel::new(), &mut |_| {}).unwrap(), "{how}");
        assert_eq!(t.repo().operation(), None);
        t.git(&["fsck", "--strict"]);
    }
}

#[test]
fn stuck_with_no_simple_way_back() {
    let t = two_sides();
    t.write("x.txt", "x\n");
    t.commit_all("x");
    // An interactive rebase with other steps than picking commits.
    let (ok, _) = t.try_git(&["-c", "sequence.editor=sed -i '2s/pick/squash/'", "rebase", "-i", "other"]);
    assert!(!ok);
    let f = t.repo().get_unstuck(&t.cache, &Cancel::new()).unwrap();
    assert!(f.undo.is_none());
    assert_eq!(t.repo().operation(), None);
    // What was there is saved all the same.
    assert_eq!(t.repo().points().unwrap()[0].title, "Before stopping the rebase");
    t.git(&["bisect", "start", "-q"]);
    t.git(&["bisect", "bad"]);
    let l = look(&t);
    assert_eq!(fit(&l, Trouble::Stuck), Fit::No);
    assert!(what(&l, Trouble::Stuck).contains("git bisect reset"));
    assert_eq!(t.repo().get_unstuck(&t.cache, &Cancel::new()).unwrap_err().kind, Kind::Unsupported);
}

#[test]
fn on_no_branch() {
    let t = repo();
    t.git(&["switch", "-q", "--detach", "HEAD~1"]);
    dirty(&t);
    let before = state(&t);
    let l = look(&t);
    assert_eq!((fit(&l, Trouble::Detached), l.loose, l.came_from.as_deref()), (Fit::Likely, 0, Some("main")));
    let r = t.repo();
    let main = branch(&t, "main");
    let f = r.leave_detached(&Target::Existing(&main), &t.cache, &Cancel::new(), &mut |_| {}).unwrap();
    assert_eq!((t.git(&["branch", "--show-current"]), t.read("b.txt")), ("main".into(), "staged\nand more\n".into()));
    undo(&t, &f).unwrap();
    assert_eq!(state(&t), before);
    // With commits of its own only a new branch will do.
    t.write("loose.txt", "x\n");
    t.git(&["add", "loose.txt"]);
    t.git(&["commit", "-qm", "loose"]);
    let before = state(&t);
    let l = look(&t);
    assert_eq!(l.loose, 1);
    assert!(what(&l, Trouble::Detached).contains("1 commit here"), "{}", what(&l, Trouble::Detached));
    let e = r.leave_detached(&Target::Existing(&main), &t.cache, &Cancel::new(), &mut |_| {}).unwrap_err();
    assert_eq!(e.kind, Kind::Unsupported);
    let f = r.leave_detached(&Target::New("kept"), &t.cache, &Cancel::new(), &mut |_| {}).unwrap();
    assert_eq!(log(&t, "kept")[0], "loose");
    undo(&t, &f).unwrap();
    assert_eq!(state(&t), before);
}

#[test]
fn password_and_big_file_that_are_not_pushed() {
    let t = repo();
    t.write(".env", "KEY=1\n");
    t.write("d.txt", "d\n");
    t.commit_all("with .env");
    let big = std::fs::File::create(t.path("video [1].mp4")).unwrap();
    big.set_len(50_000_001).unwrap();
    t.commit_all("only the video");
    t.write("config.js", "const a = 1;\nconst apiKey = \"q8Zr4TnW2kLx9VbY7c\";\n");
    t.write("a.txt", "changed\n");
    t.commit_all("with a key");
    t.write(".env", "KEY=2\n");
    t.commit_all("again .env");
    dirty(&t);
    let before = state(&t);
    let l = look(&t);
    assert_eq!(fit(&l, Trouble::NotForGit), Fit::Likely);
    let found: Vec<(String, bool, bool)> =
        l.unsent_unwanted.iter().map(|u| (u.path.to_string(), u.secret, u.whole)).collect();
    assert_eq!(
        found,
        [(".env".into(), true, true), ("config.js".into(), true, false), ("video [1].mp4".into(), false, true)]
    );
    assert!(!format!("{:?}{:?}", l.unsent_unwanted, l.findings).contains("q8Zr4TnW2kLx9VbY7c"));
    let paths: Vec<RepoPath> = l.unsent_unwanted.iter().map(|u| u.path.clone()).collect();
    let f = t.repo().take_out(&paths, true, &t.cache, &Cancel::new()).unwrap();
    // The commit that held nothing else is gone.
    assert_eq!(log(&t, "HEAD"), ["with a key", "with .env", "second", "first"]);
    let objects = t.git(&["rev-list", "--objects", "main"]);
    assert!(!objects.contains(".env") && !objects.contains("video") && !objects.contains("config.js"), "{objects}");
    assert_eq!((t.read(".env"), t.path("video [1].mp4").exists()), ("KEY=2\n".into(), true));
    assert_eq!(t.read(".gitignore"), "/.env\n/config.js\n/video\\ \\[1\\].mp4\n");
    assert_eq!(t.git(&["status", "--porcelain"]), "MM b.txt\n?? .gitignore\n?? \"new file.txt\"");
    undo(&t, &f).unwrap();
    assert_eq!(state(&t), before);
}

#[test]
fn password_in_a_file_that_was_there_before() {
    let t = repo();
    t.write("a.txt", "1\npassword = \"hunter2hunter2\"\n");
    t.commit_all("oops");
    t.write("a.txt", "1\npassword = \"hunter2hunter2\"\nmore\n");
    t.commit_all("more");
    let l = look(&t);
    assert_eq!(l.unsent_unwanted.len(), 1);
    let before = state(&t);
    let f = t.repo().take_out(&[RepoPath::from("a.txt")], true, &t.cache, &Cancel::new()).unwrap();
    // It is an ordinary change again, where the line can be removed.
    assert_eq!(t.git(&["status", "--porcelain"]), " M a.txt");
    assert!(!t.path(".gitignore").exists());
    assert_eq!(log(&t, "HEAD"), ["second", "first"]);
    undo(&t, &f).unwrap();
    assert_eq!(state(&t), before);
}

#[test]
fn password_that_is_on_the_server() {
    let t = repo();
    t.write(".env", "KEY=1\n");
    t.write("old.js", "token = \"q8Zr4TnW2kLx9VbY7c\"\n");
    t.commit_all("oops");
    t.write("old.js", "token = process.env.TOKEN\n");
    t.commit_all("removed, but too late");
    t.git(&["push", "-q"]);
    dirty(&t);
    let l = look(&t);
    assert_eq!((fit(&l, Trouble::SentSecret), fit(&l, Trouble::NotForGit)), (Fit::Likely, Fit::No));
    let found: Vec<(String, bool)> = l.sent_unwanted.iter().map(|u| (u.path.to_string(), u.still_there)).collect();
    assert_eq!(found, [(".env".into(), true), ("old.js".into(), false)]);
    let before = state(&t);
    // Never by changing commits that others have.
    let env = [RepoPath::from(".env")];
    assert!(t.repo().take_out(&env, true, &t.cache, &Cancel::new()).is_err());
    assert_eq!(state(&t), before);
    let f = t.repo().stop_tracking(&env, &t.cache, &Cancel::new(), &mut |_| {}).unwrap();
    assert_eq!(log(&t, "HEAD")[0], "Stop tracking .env");
    assert_eq!(t.git(&["show", "--format=", "--name-status"]), "D\t.env");
    assert_eq!((t.read(".env"), t.read(".gitignore")), ("KEY=1\n".into(), "/.env\n".into()));
    assert_eq!(t.git(&["status", "--porcelain"]), "MM b.txt\n?? .gitignore\n?? \"new file.txt\"");
    // The commits on the server are still the start of ours.
    t.git(&["merge-base", "--is-ancestor", "origin/main", "main"]);
    undo(&t, &f).unwrap();
    assert_eq!(state(&t), before);
}

#[test]
fn bad_commit_on_the_server() {
    let t = repo();
    work(&t);
    t.git(&["push", "-q"]);
    t.write("new file.txt", "new\n");
    let before = state(&t);
    let l = look(&t);
    assert_eq!(fit(&l, Trouble::SentMistake), Fit::Possible);
    let f = t.repo().revert_sent(&l.sent[1], &t.cache, &Cancel::new(), &mut |_| {}).unwrap();
    assert!(t.read("a.txt").starts_with("1\n"));
    t.git(&["merge-base", "--is-ancestor", "origin/main", "main"]);
    undo(&t, &f).unwrap();
    assert_eq!(state(&t), before);
    // Merges work too, seen from this branch.
    t.git(&["switch", "-q", "other"]);
    t.write("o.txt", "o\n");
    t.git(&["add", "o.txt"]);
    t.git(&["commit", "-qm", "o"]);
    t.git(&["switch", "-q", "main"]);
    let r = t.repo().merge(&branch(&t, "other"), &t.cache, &Cancel::new(), &mut |_| {}).unwrap();
    assert_eq!(r.0, Merged::Done);
    t.git(&["push", "-q"]);
    let l = look(&t);
    t.repo().revert_sent(&l.sent[0], &t.cache, &Cancel::new(), &mut |_| {}).unwrap();
    assert!(!t.path("o.txt").exists());
}

/// Runs in its own process, which ends in the middle.
#[test]
#[ignore = "only started by the test below"]
fn crash_helper() {
    let Some(dir) = std::env::var_os("HEADRAIL_TEST_REPO") else { return };
    let r = headrail_core::Repo::open_ready(std::path::Path::new(&dir)).unwrap();
    let (cache, stop) = (Default::default(), Cancel::new());
    match std::env::var("HEADRAIL_TEST_FIX").unwrap().as_str() {
        "new" => r.move_commits(2, &Target::New("x"), &cache, &stop),
        "other" => {
            let b = r.branches().unwrap().into_iter().find(|b| b.name == "other").unwrap();
            r.move_commits(2, &Target::Existing(&b), &cache, &stop)
        }
        "back" => r.take_back(2, &cache, &stop),
        _ => r.take_out(&[RepoPath::from("d.txt")], true, &cache, &stop),
    }
    .unwrap();
}

#[test]
#[cfg_attr(not(debug_assertions), ignore = "release builds cannot be told to crash")]
fn a_crash_halfway_loses_nothing() {
    for fix in ["new", "other", "back", "out"] {
        let mut finished = false;
        for after in 1..8 {
            let t = repo();
            t.git(&["switch", "-q", "other"]);
            t.write("o.txt", "o\n");
            t.commit_all("theirs");
            t.git(&["switch", "-q", "main"]);
            work(&t);
            let tip = t.git(&["rev-parse", "HEAD"]);
            t.write("b.txt", "not committed\n");
            t.write("new file.txt", "new\n");
            finished = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--ignored", "--exact", "trouble::crash_helper", "--test-threads=1"])
                .env("HEADRAIL_TEST_REPO", &t.root)
                .env("HEADRAIL_TEST_FIX", fix)
                .env("HEADRAIL_TEST_CRASH_AFTER", after.to_string())
                .output()
                .unwrap()
                .status
                .success();
            let at = format!("{fix} after {after}");
            assert_eq!(t.read("b.txt"), "not committed\n", "{at}");
            assert_eq!(t.read("new file.txt"), "new\n", "{at}");
            // The old commits are on a branch or held by the recovery point.
            let held = t.git(&["for-each-ref", "--contains", &tip]);
            assert!(!held.is_empty(), "{at}");
            assert!(t.repo().points().unwrap().iter().any(|p| p.meta.kind == PointKind::Recovery), "{at}");
            assert_eq!(t.repo().operation(), None, "{at}");
            t.git(&["fsck", "--strict"]);
            if finished {
                break;
            }
        }
        assert!(finished, "{fix} never got to its end");
    }
}

/// What somebody gets who types the commands that Headrail shows: the same files,
/// branches, messages and authors. Only times and ids can differ.
fn result(t: &TestRepo, dir: &str) -> Vec<String> {
    let git = |args: &[&str]| t.git(&[&["-C", dir][..], args].concat());
    let mut v = vec![
        std::fs::read_to_string(t.path(dir).join(".git/HEAD")).unwrap(),
        git(&["status", "--porcelain"]),
        git(&["ls-files", "-s"]),
    ];
    for b in git(&["for-each-ref", "--format=%(refname)", "refs/heads"]).lines() {
        v.push(format!(
            "{b}\n{}",
            git(&["log", "--format=%T %an %p|%B", b, "--"])
                .lines()
                .map(|l| {
                    // How many parents, not which: those are ids.
                    l.split_once('|').map_or_else(
                        || l.to_owned(),
                        |(a, m)| {
                            format!(
                                "{} {m}",
                                a.split(' ').enumerate().map(|(i, x)| if i == 0 { x } else { "." }).collect::<String>()
                            )
                        },
                    )
                })
                .collect::<Vec<_>>()
                .join("\n")
        ));
    }
    let list = std::process::Command::new("sh")
        .args(["-c", "find . -path ./.git -prune -o -type f -print0 | sort -z | xargs -0 md5sum"])
        .current_dir(t.path(dir))
        .output()
        .unwrap();
    v.push(String::from_utf8(list.stdout).unwrap());
    v
}

#[test]
fn the_commands_that_are_shown_do_the_same() {
    use headrail_core::plan::Plan;
    type Mess = fn(&TestRepo);
    type Do = fn(&TestRepo, &Look) -> (Plan, Result<Fixed>);
    let mine: Mess = |t| {
        t.git(&["switch", "-q", "other"]);
        t.write("o.txt", "o\n");
        t.commit_all("theirs");
        t.git(&["switch", "-q", "main"]);
        work(t);
        t.write("e.txt", "e\n");
        t.commit_all("mine 3\n\nWith more words.");
    };
    let c = Cancel::new;
    let _ = c;
    let all: &[(&str, Mess, bool, Do)] = &[
        ("move new", mine, true, |t, l| {
            (
                l.plan_move(2, "it-s/new", None),
                t.repo().move_commits(2, &Target::New("it-s/new"), &t.cache, &Cancel::new()),
            )
        }),
        ("move one", mine, false, |t, l| {
            let b = branch(t, "other");
            (
                l.plan_move(1, "other", Some(&b)),
                t.repo().move_commits(1, &Target::Existing(&b), &t.cache, &Cancel::new()),
            )
        }),
        ("move three", mine, false, |t, l| {
            let b = branch(t, "other");
            (
                l.plan_move(3, "other", Some(&b)),
                t.repo().move_commits(3, &Target::Existing(&b), &t.cache, &Cancel::new()),
            )
        }),
        ("message", mine, true, |t, l| {
            let m = "It's $HOME \"now\"\n\nTwo\nlines `here`.";
            (l.plan_amend(&[], m), t.repo().change_last(&[], m, &t.cache, &Cancel::new(), &mut |_| {}))
        }),
        ("files", mine, true, |t, l| {
            t.write("sub dir/it's.txt", "x\n");
            let files = [t.file("sub dir/it's.txt"), t.file("b.txt")];
            let picks: Vec<Pick<'_>> = files.iter().map(|file| Pick { file, lines: None }).collect();
            let m = l.last.as_ref().unwrap().message();
            let plan = l.plan_amend(&[&files[0].path, &files[1].path], &m);
            (plan, t.repo().change_last(&picks, &m, &t.cache, &Cancel::new(), &mut |_| {}))
        }),
        ("back", mine, true, |t, l| (l.plan_take_back(2), t.repo().take_back(2, &t.cache, &Cancel::new()))),
        (
            "missing",
            |t| {
                std::fs::remove_file(t.path("a.txt")).unwrap();
                t.git(&["rm", "-q", "c.txt"]);
            },
            false,
            |t, l| (l.plan_files(), t.repo().bring_back_files(&l.deleted, &t.cache, &Cancel::new())),
        ),
        (
            "lost",
            |t| {
                work(t);
                t.git(&["reset", "-q", "--hard", "HEAD~2"]);
            },
            true,
            |t, l| (l.plan_branch(&l.lost[0], "found"), t.repo().bring_back_commit(&l.lost[0].id, "found")),
        ),
        (
            "gone",
            |t| {
                t.git(&["branch", "-q", "old", "HEAD~1"]);
                t.repo().delete_branch(&branch(t, "old")).unwrap();
            },
            true,
            |t, l| (l.plan_gone(&l.gone[0]), t.repo().bring_back_gone(&l.gone[0])),
        ),
        (
            "combine",
            |t| {
                work(t);
                somebody_pushes(t, "z.txt", "z\n");
                t.git(&["fetch", "-q"]);
            },
            false,
            |t, l| (l.plan_combine(), t.repo().combine_with_server(&t.cache, &Cancel::new(), &mut |_| {})),
        ),
        (
            "combine by rebase",
            |t| {
                work(t);
                t.git(&["config", "pull.rebase", "true"]);
                somebody_pushes(t, "z.txt", "z\n");
                t.git(&["fetch", "-q"]);
            },
            false,
            |t, l| (l.plan_combine(), t.repo().combine_with_server(&t.cache, &Cancel::new(), &mut |_| {})),
        ),
        (
            "stuck",
            |t| {
                t.git(&["switch", "-q", "other"]);
                t.write("a.txt", "theirs\n");
                t.commit_all("theirs");
                t.git(&["switch", "-q", "main"]);
                t.write("a.txt", "ours\n");
                t.commit_all("ours");
                assert!(!t.try_git(&["merge", "-q", "other"]).0);
            },
            false,
            |t, l| (l.plan_stuck(), t.repo().get_unstuck(&t.cache, &Cancel::new())),
        ),
        (
            "loose",
            |t| {
                t.git(&["switch", "-q", "--detach"]);
                work(t);
            },
            true,
            |t, l| {
                (
                    l.plan_attach("kept", None),
                    t.repo().leave_detached(&Target::New("kept"), &t.cache, &Cancel::new(), &mut |_| {}),
                )
            },
        ),
        (
            "no branch",
            |t| drop(t.git(&["switch", "-q", "--detach", "HEAD~1"])),
            false,
            |t, l| {
                let b = branch(t, "main");
                (
                    l.plan_attach("main", Some(&b)),
                    t.repo().leave_detached(&Target::Existing(&b), &t.cache, &Cancel::new(), &mut |_| {}),
                )
            },
        ),
        (
            "revert",
            |t| {
                work(t);
                t.git(&["push", "-q"]);
            },
            false,
            |t, l| (l.plan_revert(&l.sent[1]), t.repo().revert_sent(&l.sent[1], &t.cache, &Cancel::new(), &mut |_| {})),
        ),
    ];
    for (name, mess, also_dirty, go) in all {
        let t = repo();
        mess(&t);
        if *also_dirty {
            dirty(&t);
        }
        let l = look(&t);
        // The files that a case adds have to be in both.
        if *name == "files" {
            t.write("sub dir/it's.txt", "x\n");
        }
        assert!(
            std::process::Command::new("cp")
                .args(["-a", ".", "../typed"])
                .current_dir(&t.root)
                .status()
                .unwrap()
                .success()
        );
        let (plan, fixed) = go(&t, &l);
        fixed.unwrap_or_else(|e| panic!("{name}: {e:?}"));
        assert!(!plan.commands.is_empty(), "{name}");
        for c in &plan.commands {
            let o = std::process::Command::new("sh").args(["-c", c]).current_dir(t.path("../typed")).output().unwrap();
            assert!(o.status.success(), "{name}: {c}: {}", String::from_utf8_lossy(&o.stderr));
        }
        assert_eq!(result(&t, "../typed"), result(&t, "."), "{name}: {:?}", plan.commands);
        // The picture ends with what is really there. Only times change ids.
        if let Some(top) = plan.after.iter().find(|x| x.names.iter().any(|n| n.1)) {
            let head = t.git(&["log", "-1", "--format=%h %s"]);
            assert!(head.ends_with(&top.text) && head.starts_with(&top.id), "{name}: {top:?} is not {head}");
            let on = t.git(&["branch", "--show-current"]);
            assert!(top.names.contains(&(on.clone(), true)), "{name}: {top:?} is not {on}");
        }
    }
}

#[test]
fn a_plan_shows_the_commits_now_and_after() {
    let t = repo();
    work(&t);
    let l = look(&t);
    let say = |v: &[headrail_core::plan::Line]| -> Vec<String> {
        let one = |x: &headrail_core::plan::Line| {
            let names: Vec<String> =
                x.names.iter().map(|n| if n.1 { format!("[{}]", n.0) } else { n.0.clone() }).collect();
            format!(
                "{}{} {} {}",
                if x.aside { "  " } else { "" },
                if x.id.is_empty() { "new" } else { "*" },
                x.text,
                names.join(" ")
            )
        };
        v.iter().map(|x| one(x).trim_end().to_owned()).collect()
    };
    let p = l.plan_move(2, "x", None);
    assert_eq!(say(&p.now), ["* mine 2 [main]", "* mine 1", "* second other origin/main", "* first"]);
    assert_eq!(say(&p.after), ["  * mine 2 [x]", "  * mine 1", "* second main other", "* first"]);
    assert_eq!(p.commands[0], "git switch -c x");
    let p = l.plan_take_back(1);
    assert_eq!(say(&p.after), ["* mine 1 [main]", "* second other origin/main"]);
    let p = l.plan_amend(&[], "Other words");
    assert_eq!(say(&p.after)[..2], ["new Other words [main]", "* mine 1"]);
    // Nothing is claimed about what nobody can know.
    assert_eq!(l.plan_combine(), Default::default());
    assert_eq!(l.plan_move(9, "x", None), Default::default());
}
