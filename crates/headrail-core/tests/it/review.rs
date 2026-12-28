use crate::common::*;
use headrail_core::review::{Progress, ReviewFile, Reviewed, Summary, SummaryCache};
use headrail_core::snapshot::Point;
use headrail_core::status::Change;
use headrail_core::warnings::Rule;
use headrail_core::{Cancel, RepoPath};

fn look(t: &TestRepo, p: &Point, c: &mut SummaryCache) -> (Vec<ReviewFile>, Vec<Summary>) {
    let r = t.repo();
    let f = r.changed_since(p, &t.cache, &Cancel::new()).unwrap();
    let s = r.summaries(&f, c, &Cancel::new()).unwrap();
    (f, s)
}

fn lines(n: usize) -> Vec<String> {
    (0..n).map(|i| format!("line {i}\n")).collect()
}

#[test]
fn only_changes_after_the_checkpoint_are_shown() {
    let t = TestRepo::with(&[("mine", "1\n"), ("gone", "1\n"), ("same", "1\n"), (".gitignore", "x.log\n")]);
    t.write("mine", "my own edit\n");
    t.write("draft", "untracked\n");
    t.write("x.log", "1\n");
    let p = t.checkpoint();
    let mut c = SummaryCache::default();
    assert!(look(&t, &p, &mut c).0.is_empty());
    t.write("draft", "agent\n");
    t.write("new", "agent\n");
    t.write("x.log", "2\n");
    std::fs::remove_file(t.path("gone")).unwrap();
    // Committing in between must not hide anything.
    t.commit_all("the agent committed");
    let (f, s) = look(&t, &p, &mut c);
    let got: Vec<_> = f.iter().map(|f| (f.path.to_string(), f.change)).collect();
    assert_eq!(
        got,
        [("draft".into(), Change::Modified), ("gone".into(), Change::Deleted), ("new".into(), Change::New)]
    );
    assert_eq!((s[0].added, s[0].deleted), (1, 1));
}

#[test]
fn a_file_that_becomes_ignored_is_not_called_deleted() {
    let t = TestRepo::with(&[("a", "1\n")]);
    t.write("notes", "1\n");
    let p = t.checkpoint();
    t.write(".gitignore", "notes\n");
    let (f, _) = look(&t, &p, &mut Default::default());
    assert_eq!(f.iter().map(|f| f.path.to_string()).collect::<Vec<_>>(), [".gitignore"]);
}

#[test]
fn reviewed_blocks_stay_until_they_change() {
    let mut l = lines(60);
    let t = TestRepo::with(&[("f", &l.concat())]);
    let p = t.checkpoint();
    let mut c = SummaryCache::default();
    let state = t.path("../state");
    let path: RepoPath = "f".into();
    l[5] = "agent A\n".into();
    l[50] = "agent B\n".into();
    t.write("f", l.concat());
    let (_, s) = look(&t, &p, &mut c);
    assert_eq!(s[0].blocks.len(), 2);
    let mut r = Reviewed::load(&state, &t.repo(), "b");
    assert_eq!(r.progress(&path, &s[0].blocks), Progress::None);
    r.set(&path, &s[0].blocks, true);
    r.save().unwrap();
    let mut r = Reviewed::load(&state, &t.repo(), "b");
    assert_eq!(r.progress(&path, &s[0].blocks), Progress::All);

    // Lines added above move the block but do not change it.
    l.insert(25, "agent C\n".into());
    let last = l.len() - 10;
    assert_eq!(l[last], "agent B\n");
    t.write("f", l.concat());
    let (_, s) = look(&t, &p, &mut c);
    let on: Vec<bool> = s[0].blocks.iter().map(|b| r.is_reviewed(&path, b)).collect();
    assert_eq!(on, [true, false, true]);

    l[last] = "agent B again\n".into();
    t.write("f", l.concat());
    let (_, s) = look(&t, &p, &mut c);
    assert_eq!(s[0].blocks.iter().filter(|b| r.is_reviewed(&path, b)).count(), 1);
    assert!(r.keep_only(&[(&path, &s[0].blocks)]));
    // Going back to what was read once still needs another look.
    l[last] = "agent B\n".into();
    t.write("f", l.concat());
    let (_, s) = look(&t, &p, &mut c);
    assert_eq!(s[0].blocks.iter().filter(|b| r.is_reviewed(&path, b)).count(), 1);
}

#[test]
fn a_third_equal_block_is_never_reviewed_by_accident() {
    let l = vec!["same\n".to_owned(); 100];
    let t = TestRepo::with(&[("f", &l.concat())]);
    let p = t.checkpoint();
    let with = |at: &[usize]| {
        let mut l = l.clone();
        at.iter().rev().for_each(|i| l.insert(*i, "x\n".into()));
        t.write("f", l.concat());
        look(&t, &p, &mut Default::default()).1[0].blocks.clone()
    };
    let path: RepoPath = "f".into();
    let mut r = Reviewed::load(&t.path("../state"), &t.repo(), "b");
    r.set(&path, &with(&[20, 50]), true);
    assert_eq!(r.progress(&path, &with(&[20, 50, 80])), Progress::None);
}

#[test]
fn binary_and_mode_changes_can_be_reviewed_and_reset() {
    use std::os::unix::fs::PermissionsExt;
    let t = TestRepo::with(&[("b", "\0one"), ("run", "x\n")]);
    let p = t.checkpoint();
    let mut c = SummaryCache::default();
    let mut r = Reviewed::load(&t.path("../state"), &t.repo(), "b");
    t.write("b", "\0two");
    std::fs::set_permissions(t.path("run"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let (f, s) = look(&t, &p, &mut c);
    assert_eq!(f.len(), 2);
    assert_eq!(s[1].warnings[0].rule, Rule::PermissionsChanged);
    r.set(&f[0].path, &s[0].blocks, true);
    t.write("b", "\0three");
    let (f, s) = look(&t, &p, &mut c);
    assert_eq!(r.progress(&f[0].path, &s[0].blocks), Progress::None);
}

#[test]
fn compared_with_the_last_commit_when_there_is_no_checkpoint() {
    let t = TestRepo::with(&[("tests/a_test.go", "func TestA(t *testing.T) {}\n")]);
    std::fs::remove_file(t.path("tests/a_test.go")).unwrap();
    t.write("n", "1\n");
    let mut c = SummaryCache::default();
    let f: Vec<_> = t.status().files.iter().map(ReviewFile::from_status).collect();
    let s = t.repo().summaries(&f, &mut c, &Cancel::new()).unwrap();
    assert_eq!(s[1].warnings[0].rule, Rule::TestsDeleted);
    let before = s[0].blocks.clone();
    t.write("n", "2\n");
    let s = t.repo().summaries(&f, &mut c, &Cancel::new()).unwrap();
    assert_ne!(s[0].blocks, before);
}

#[test]
fn many_files_keep_their_order_and_a_stop_forgets_nothing() {
    let t = TestRepo::with(&[("a", "1\n")]);
    for i in 0..40 {
        t.write(format!("f{i:02}"), "x\n".repeat(i + 1));
    }
    let f: Vec<_> = t.status().files.iter().map(ReviewFile::from_status).collect();
    let mut c = SummaryCache::default();
    let s = t.repo().summaries(&f, &mut c, &Cancel::new()).unwrap();
    for (f, s) in f.iter().zip(&s) {
        let i: usize = f.path.to_string()[1..].parse().unwrap();
        assert_eq!(s.added, i + 1, "{}", f.path);
    }
    assert_eq!((s.len(), c.len()), (40, 40));
    // Stopped, because a file changed again. The others need not be read again.
    t.write("f07", "other\n");
    let stop = Cancel::new();
    stop.cancel();
    assert!(t.repo().summaries(&f, &mut c, &stop).is_err());
    assert_eq!(c.len(), 40);
    let s = t.repo().summaries(&f[..8], &mut c, &Cancel::new()).unwrap();
    assert_eq!((s[7].added, s.len(), c.len()), (1, 8, 8));
}

#[test]
fn damaged_progress_is_ignored() {
    let t = TestRepo::with(&[("a", "1\n")]);
    let state = t.path("../state");
    std::fs::create_dir_all(state.join("reviewed")).unwrap();
    let mut r = Reviewed::load(&state, &t.repo(), "b");
    r.set(&"a".into(), &["x".into()], true);
    r.save().unwrap();
    let other = Reviewed::load(&state, &t.repo(), "other");
    assert_eq!(other.progress(&"a".into(), &["x".into()]), Progress::None);
    let file = std::fs::read_dir(state.join("reviewed")).unwrap().next().unwrap().unwrap().path();
    std::fs::write(file, "{oops").unwrap();
    let r = Reviewed::load(&state, &t.repo(), "b");
    assert_eq!(r.progress(&"a".into(), &["x".into()]), Progress::None);
}
