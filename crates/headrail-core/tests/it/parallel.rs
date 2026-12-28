//! Several copies of a repo, with small scripts in the place of agents.

use crate::common::TestRepo;
use headrail_core::parallel::{Glance, Sides, Workspace, folder_for, running_in};
use headrail_core::review::SummaryCache;
use headrail_core::snapshot::{IdCache, PointKind};
use headrail_core::{Cancel, Kind, Repo, RepoPath, Result};
use std::path::{Path, PathBuf};
use std::process::Command;

fn repo() -> TestRepo {
    let t = TestRepo::with(&[("a.txt", "1\n2\n3\n4\n5\n"), ("b.txt", "b\n"), ("old.txt", "old\n")]);
    t.write(".gitignore", ".env\nbuild/\n");
    t.commit_all("ignore");
    t
}

fn folder(t: &TestRepo) -> PathBuf {
    folder_for(&t.repo(), &t.root.parent().unwrap().join("data"))
}

fn try_make(t: &TestRepo, names: &[&str], copy: &[&str]) -> Result<Vec<Workspace>> {
    let names: Vec<String> = names.iter().map(|n| (*n).to_owned()).collect();
    let copy: Vec<RepoPath> = copy.iter().map(|p| RepoPath::from(*p)).collect();
    t.repo().make_workspaces(&folder(t), &names, "", &copy, &Cancel::new(), &mut |_| {})
}

fn make(t: &TestRepo, names: &[&str]) -> Vec<Workspace> {
    try_make(t, names, &[]).unwrap()
}

/// Runs a script in a copy, as an agent in a terminal would.
fn agent(w: &Workspace, script: &str) -> bool {
    let me = ["-c", "user.name=Agent", "-c", "user.email=agent@example.com"].join(" ");
    let script = script.replace("git ", &format!("git {me} "));
    Command::new("sh")
        .args(["-ec", &script])
        .current_dir(&w.path)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .status()
        .unwrap()
        .success()
}

fn look(r: &Repo, w: &Workspace) -> Glance {
    r.look_at(w, &IdCache::default(), &mut SummaryCache::default(), &Cancel::new()).unwrap()
}

fn names(g: &Glance) -> Vec<String> {
    g.files.iter().map(|f| f.path.to_string()).collect()
}

fn read(w: &Path, p: &str) -> String {
    std::fs::read_to_string(w.join(p)).unwrap()
}

/// Everything about the repo itself that the copies must not touch.
fn state(t: &TestRepo) -> String {
    let files = std::fs::read_dir(&t.root).unwrap().flatten().filter(|e| e.path().is_file());
    let mut files: Vec<String> =
        files.map(|e| format!("{:?} {:?}", e.file_name(), std::fs::read(e.path()).unwrap())).collect();
    files.sort();
    format!("{files:?} {} {}", t.git(&["rev-parse", "HEAD"]), t.git(&["status", "--porcelain", "--branch"]))
}

#[test]
fn four_agents_and_none_touches_the_repo() {
    let t = repo();
    t.write("b.txt", "not committed\n");
    let before = state(&t);
    let w = make(&t, &["one", "Two words", "commits", "crashes"]);
    assert_eq!(w.iter().map(Workspace::name).collect::<Vec<_>>(), ["one", "Two-words", "commits", "crashes"]);
    assert!(w.iter().all(|w| w.is_ours() && !w.is_main && !w.path.starts_with(&t.root)));
    let r = t.repo();
    for x in &w {
        let g = look(&r, x);
        assert!(g.files.is_empty() && g.commits == 0 && g.last_change.is_none(), "{x:?}");
        assert_eq!(read(&x.path, "b.txt"), "b\n", "they start from the last commit");
    }
    assert!(agent(&w[0], "echo one > a.txt; echo n > new.txt; rm old.txt"));
    assert!(agent(&w[1], "sed -i s/5/five/ a.txt"));
    assert!(agent(&w[2], "echo c >> b.txt; git add -A; git commit -qm mine; echo more >> b.txt"));
    assert!(!agent(&w[3], "echo half > a.txt; exit 3"));
    let g: Vec<Glance> = w.iter().map(|w| look(&r, w)).collect();
    assert_eq!(names(&g[0]), ["a.txt", "new.txt", "old.txt"]);
    assert_eq!((g[0].added(), g[0].deleted()), (2, 6));
    assert_eq!((names(&g[1]), g[1].added()), (vec!["a.txt".to_owned()], 1));
    assert_eq!((names(&g[2]), g[2].commits, g[2].added()), (vec!["b.txt".to_owned()], 1, 2));
    assert_eq!(names(&g[3]), ["a.txt"]);
    assert!(g.iter().all(|g| g.last_change.is_some()));
    assert_eq!(state(&t), before);
    assert_eq!(r.points().unwrap().len(), 0, "their checkpoints belong to them");
}

/// The task is a note for the user. Nothing in the copy gets to see it.
#[test]
fn a_copy_knows_its_task_and_where_it_started() {
    let t = repo();
    let r = t.repo();
    let made = r
        .make_workspaces(&folder(&t), &["a".into()], "  Add gift\n cards ", &[], &Cancel::new(), &mut |_| {})
        .unwrap()
        .remove(0);
    let head = t.git(&["rev-parse", "HEAD"]);
    assert_eq!(made.task(), Some("Add gift cards"));
    assert_eq!(made.from(), Some((Some("main"), head.trim())));
    assert!(made.made().is_some_and(|s| s > 1_700_000_000));
    assert!(look(&r, &made).files.is_empty());
    // A second one without a task, from no branch.
    t.git(&["switch", "-q", "--detach"]);
    let other = make(&t, &["b"]).remove(0);
    assert_eq!((other.task(), other.from()), (None, Some((None, head.trim()))));
}

/// The points of a removed copy stay, so that it can come back. A new copy in the same
/// place has to start from its own.
#[test]
fn a_new_copy_in_the_place_of_a_removed_one() {
    let t = repo();
    let r = t.repo();
    let make = |task: &str| {
        r.make_workspaces(&folder(&t), &["a".into()], task, &[], &Cancel::new(), &mut |_| {}).unwrap().remove(0)
    };
    let old = make("Old task");
    agent(&old, "echo old > old.txt");
    let gone = r.remove_workspace(&old, &IdCache::default(), &Cancel::new()).unwrap();
    t.write("later.txt", "later\n");
    t.git(&["add", "-A"]);
    t.git(&["commit", "-qm", "Later"]);

    let new = make("New task");
    let head = t.git(&["rev-parse", "HEAD"]);
    assert_eq!((new.task(), new.from().unwrap().1), (Some("New task"), head.trim()));
    let g = look(&r, &new);
    assert_eq!((names(&g), g.commits), (vec![], 0));
    agent(&new, "echo new > new.txt");
    assert_eq!(names(&look(&r, &new)), ["new.txt"]);

    // One that fails keeps what belongs to the removed one.
    r.remove_workspace(&new, &IdCache::default(), &Cancel::new()).unwrap();
    let points = |r: &Repo| r.points().unwrap().len();
    let before = points(&r);
    t.git(&["branch", "parallel/b"]);
    assert!(try_make(&t, &["a", "b"], &[]).is_err());
    assert_eq!(points(&r), before);
    let last = r.removed_workspaces().unwrap().remove(0);
    assert_ne!(last.saved.commit, gone.saved.commit);
    r.bring_back_workspace(&last, &Cancel::new()).unwrap();
    let back = r.workspaces().unwrap().remove(0);
    assert_eq!((back.task(), names(&look(&r, &back))), (Some("New task"), vec!["new.txt".to_owned()]));
}

#[test]
fn the_diff_of_a_copy_shows_what_is_around_a_change() {
    let t = repo();
    let lines: String = (1..=100).map(|n| format!("{n}\n")).collect();
    t.write("long.txt", &lines);
    t.commit_all("long");
    let r = t.repo();
    let w = make(&t, &["a"]).remove(0);
    std::fs::write(w.path.join("long.txt"), lines.replace("\n50\n", "\nfifty\n")).unwrap();
    let g = look(&r, &w);
    let f = &g.files[0];
    let count = |d: headrail_core::diff::Diff| match d.content {
        headrail_core::diff::Content::Text(t) => t.lines.len(),
        other => panic!("{other:?}"),
    };
    assert_eq!(count(r.workspace_diff(&w, f, 1 << 20, &Cancel::new()).unwrap()), 25 + 2 + 25);
    let inside = r.open_workspace(&w).unwrap();
    assert_eq!(count(inside.review_diff(f, 1 << 20, &Cancel::new()).unwrap()), 3 + 2 + 3);
}

#[test]
fn compare_two_that_changed_the_same_file() {
    let t = repo();
    let w = make(&t, &["x", "y"]);
    agent(&w[0], "echo X >> a.txt; echo same > s.txt; echo only > x.txt; ln -s a.txt link");
    agent(&w[1], "echo Y >> a.txt; echo same > s.txt; rm old.txt");
    let r = t.repo();
    let c = Repo::compare_workspaces(&look(&r, &w[0]), &look(&r, &w[1]));
    let sides: Vec<_> = c.iter().map(|c| (c.path.to_string(), c.sides)).collect();
    let want = [
        ("a.txt", Sides::Different),
        ("link", Sides::OnlyFirst),
        ("old.txt", Sides::OnlySecond),
        ("s.txt", Sides::Same),
        ("x.txt", Sides::OnlyFirst),
    ];
    assert_eq!(sides, want.map(|(p, s)| (p.to_owned(), s)));
    let lines = |i: usize| {
        let d = r.compare_file((&w[0], &w[1]), &c[i], 1 << 20, &Cancel::new()).unwrap();
        let t = d.text().unwrap();
        (t.added(), t.deleted())
    };
    assert_eq!(lines(0), (1, 1));
    assert_eq!(lines(1), (0, 1));
    assert_eq!(lines(2), (0, 1), "the second one has no old.txt");
}

#[test]
fn keep_one_next_to_own_changes_and_undo() {
    let t = repo();
    let w = make(&t, &["x"]);
    agent(
        &w[0],
        "sed -i s/5/five/ a.txt; mkdir d; printf new > 'd/a b.txt'; rm old.txt; git add a.txt; git commit -qm x",
    );
    // The user went on meanwhile: another place in the same file, and a commit.
    t.write("a.txt", "one\n2\n3\n4\n5\n");
    t.write("c.txt", "c\n");
    t.git(&["add", "c.txt"]);
    let (r, before) = (t.repo(), state(&t));
    let kept = r.keep_workspace(&w[0], &IdCache::default(), &Cancel::new()).unwrap();
    assert_eq!(kept.files.iter().map(ToString::to_string).collect::<Vec<_>>(), ["a.txt", "d/a b.txt", "old.txt"]);
    assert_eq!(t.read("a.txt"), "one\n2\n3\n4\nfive\n");
    assert_eq!(t.read("d/a b.txt"), "new");
    assert!(!t.root.join("old.txt").exists());
    assert_eq!(t.git(&["log", "--format=%s", "-1"]).trim(), "ignore", "never commits");
    assert_eq!(t.git(&["diff", "--cached", "--name-only"]).trim(), "c.txt", "what was staged stays so");
    r.restore(&kept.before, Some(&kept.files), &IdCache::default(), &Cancel::new()).unwrap();
    assert_eq!(state(&t), before);
}

#[test]
fn keep_nothing_that_does_not_fit() {
    let t = repo();
    let w = make(&t, &["x", "empty"]);
    let (r, c) = (t.repo(), Cancel::new());
    let keep = |i: usize| r.keep_workspace(&w[i], &IdCache::default(), &c).unwrap_err();
    assert_eq!(keep(1).kind, Kind::Invalid);
    agent(&w[0], "echo agent > a.txt; echo new > new.txt; echo built > .env2");
    t.write("a.txt", "mine\n");
    let before = state(&t);
    let e = keep(0);
    assert!(e.kind == Kind::WouldOverwrite && e.message.contains("a.txt"), "{e}");
    assert_eq!(state(&t), before);
    // A new file there, an ignored one here.
    t.git(&["checkout", "-q", "a.txt"]);
    std::fs::write(t.root.join(".git/info/exclude"), "new.txt\n").unwrap();
    t.write("new.txt", "precious\n");
    agent(&w[0], "git add -f new.txt");
    let e = keep(0);
    assert!(e.message.contains("new.txt"), "{e}");
    assert_eq!((t.read("new.txt").as_str(), t.read("b.txt").as_str()), ("precious\n", "b\n"));
}

#[test]
fn remove_and_bring_back() {
    let t = repo();
    let w = make(&t, &["x", "still", "done"]);
    agent(&w[0], "echo staged > b.txt; git add b.txt; echo half > new.txt; chmod 600 new.txt");
    agent(&w[2], "echo c > c.txt; git add -A; git commit -qm finished");
    let (r, cache, c) = (t.repo(), IdCache::default(), Cancel::new());
    let g = look(&r, &w[0]);
    assert_eq!(r.unfinished(&w[0], &g, &c).unwrap(), ["2 changed files."]);
    let before = state(&t);
    let gone = r.remove_workspace(&w[0], &cache, &c).unwrap();
    r.remove_workspace(&w[2], &cache, &c).unwrap();
    assert!(!w[0].path.exists() && !w[2].path.exists() && w[1].path.exists());
    assert_eq!(state(&t), before);
    let branches = t.git(&["branch", "--format=%(refname:short)", "--list", "parallel/*"]);
    assert_eq!(branches.split_whitespace().collect::<Vec<_>>(), ["parallel/done", "parallel/still"]);
    // Everything is still there after git has tidied up.
    t.git(&["gc", "-q", "--prune=now"]);
    let list = r.removed_workspaces().unwrap();
    assert_eq!(list.len(), 2);
    r.bring_back_workspace(list.iter().find(|x| x.path == gone.path).unwrap(), &c).unwrap();
    let all = r.workspaces().unwrap();
    let back = all.iter().find(|x| x.path == w[0].path).unwrap();
    assert_eq!((back.branch.as_deref(), back.is_ours()), (Some("parallel/x"), true));
    assert_eq!((read(&back.path, "b.txt").as_str(), read(&back.path, "new.txt").as_str()), ("staged\n", "half\n"));
    assert_eq!(names(&look(&r, back)), ["b.txt", "new.txt"]);
    assert_eq!(r.removed_workspaces().unwrap().len(), 1);
    let done = list.iter().find(|x| x.path == w[2].path).unwrap();
    r.bring_back_workspace(done, &c).unwrap();
    assert_eq!(read(&w[2].path, "c.txt"), "c\n");
    assert!(r.bring_back_workspace(done, &c).is_err(), "never over something that is there");
}

#[test]
fn worktrees_of_other_tools() {
    let t = repo();
    let other = t.root.parent().unwrap().join("other tool");
    let o = other.to_str().unwrap();
    t.git(&["worktree", "add", "-q", "--detach", o]);
    t.write("b.txt", "later\n");
    t.commit_all("later");
    let r = t.repo();
    let find = || r.workspaces().unwrap().into_iter().find(|w| w.path == other).unwrap();
    let w = find();
    assert!(!w.is_ours() && !w.is_main && w.branch.is_none());
    agent(&w, "echo z > z.txt; git add -A; git commit -qm lonely; echo zz >> z.txt");
    let w = find();
    let g = look(&r, &w);
    assert_eq!((names(&g), g.commits), (vec!["z.txt".to_owned()], 1), "not what changed in the repo since");
    t.git(&["worktree", "lock", o]);
    assert!(r.remove_workspace(&find(), &IdCache::default(), &Cancel::new()).is_err() && other.exists());
    t.git(&["worktree", "unlock", o]);
    let lonely = w.head.clone().unwrap();
    r.remove_workspace(&find(), &IdCache::default(), &Cancel::new()).unwrap();
    assert!(!other.exists());
    assert!(t.git(&["for-each-ref", "--contains", &lonely]).contains("headrail-deleted"), "its commits are kept");

    // From inside a copy, the repo itself is in the list and stays.
    let w = make(&t, &["x"]).remove(0);
    let inside = r.open_workspace(&w).unwrap();
    let main = inside.workspaces().unwrap().remove(0);
    assert!(main.is_main && main.path == t.root);
    assert!(inside.remove_workspace(&main, &IdCache::default(), &Cancel::new()).is_err() && t.root.exists());
}

#[test]
fn ignored_files_only_when_asked() {
    let t = repo();
    t.write(".env", "KEY=1\n");
    t.write("build/big.o", "x");
    std::os::unix::fs::symlink("/etc/passwd", t.root.join("build2")).unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(t.root.join(".env"), std::fs::Permissions::from_mode(0o600)).unwrap();
    let r = t.repo();
    let list = r.ignored_files(&Cancel::new()).unwrap();
    assert_eq!(list.iter().map(|i| (i.path.to_string(), i.secret)).collect::<Vec<_>>(), [(".env".to_owned(), true)]);
    let w = make(&t, &["without"]).remove(0);
    assert!(!w.path.join(".env").exists());
    let w = try_make(&t, &["with"], &[".env"]).unwrap().remove(0);
    assert_eq!(read(&w.path, ".env"), "KEY=1\n");
    assert_eq!(std::fs::metadata(w.path.join(".env")).unwrap().permissions().mode() & 0o777, 0o600);
    assert!(look(&r, &w).files.is_empty());
    // Ignored only by a rule that is not committed: it could get committed there.
    t.write(".gitignore", ".env\nbuild/\nlocal.cfg\n");
    t.write("local.cfg", "x\n");
    let e = try_make(&t, &["p", "q"], &["local.cfg"]).unwrap_err();
    assert!(e.message.contains("local.cfg"), "{e}");
    assert_eq!(r.workspaces().unwrap().len(), 2, "nothing is left of the two");
    assert!(!t.git(&["branch", "--list", "parallel/p"]).contains('p'));
}

#[test]
fn making_them_refuses_bad_places_and_undoes_a_half() {
    let t = repo();
    let r = t.repo();
    let all = |names: &[&str]| try_make(&t, names, &[]);
    assert!(all(&[]).is_err() && all(&["1", "2", "3", "4", "5"]).is_err());
    assert!(all(&["same", "same"]).is_err());
    let inside = r.make_workspaces(&t.root.join("w"), &["x".into()], "", &[], &Cancel::new(), &mut |_| {});
    assert!(inside.is_err() && !t.root.join("w").exists());
    // The branch of the second one is taken.
    t.git(&["branch", "parallel/taken"]);
    assert!(all(&["free", "taken"]).is_err());
    assert_eq!(r.workspaces().unwrap(), []);
    let left = t.git(&["branch", "--format=%(refname:short)"]);
    assert_eq!(left.split_whitespace().collect::<Vec<_>>(), ["main", "parallel/taken"], "the user's branch stays");
    // A name with everything in it, and one that looks like an option.
    let w = all(&["-rf \u{1f980} $(x);", "ok"]).unwrap();
    assert!(w[0].path.is_dir() && w[0].path.parent() == w[1].path.parent());
    assert!(!w[0].name().starts_with('-'));
    let empty = TestRepo::empty();
    assert!(try_make(&empty, &["x"], &[]).is_err());
}

#[test]
fn an_agent_that_still_writes_keeps_its_folder() {
    // Without a pause, with small ones, and one that writes the same every time.
    for script in [
        "i=0; while :; do i=$((i+1)); echo $i > n.txt; done",
        "i=0; while :; do i=$((i+1)); echo $i > n.txt; sleep 0.003; done",
        "while :; do echo same 1<> n.txt; sleep 0.003; done",
    ] {
        let t = repo();
        let w = make(&t, &["busy"]).remove(0);
        std::fs::write(w.path.join("n.txt"), "same\n").unwrap();
        let mut a = Command::new("sh").args(["-c", script]).current_dir(&w.path).spawn().unwrap();
        while !running_in(&w.path).contains(&"sh".to_owned()) {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
        let r = t.repo();
        let e = r.remove_workspace(&w, &IdCache::default(), &Cancel::new());
        a.kill().unwrap();
        a.wait().unwrap();
        assert!(e.is_err() && w.path.join("a.txt").exists(), "{script}: {e:?}");
        while !running_in(&w.path).is_empty() {
            std::thread::sleep(std::time::Duration::from_millis(5)); // its last sleep
        }
        r.remove_workspace(&w, &IdCache::default(), &Cancel::new()).unwrap();
    }
}

#[test]
#[ignore = "only started by the test below"]
fn crash_helper() {
    let Some(dir) = std::env::var_os("HEADRAIL_TEST_REPO") else { return };
    let r = Repo::open_ready(Path::new(&dir)).unwrap();
    let (cache, c) = (IdCache::default(), Cancel::new());
    let w = r.workspaces().unwrap();
    if std::env::var("HEADRAIL_TEST_FIX").unwrap() == "keep" {
        r.keep_workspace(&w[0], &cache, &c).unwrap();
    } else {
        r.remove_workspace(&w[0], &cache, &c).unwrap();
    }
}

#[test]
#[cfg_attr(not(debug_assertions), ignore = "release builds cannot be told to crash")]
fn a_crash_halfway_loses_nothing() {
    for what in ["keep", "remove"] {
        let mut finished = false;
        for after in 1..12 {
            let t = repo();
            t.write("b.txt", "not committed\n");
            let w = make(&t, &["x"]).remove(0);
            agent(&w, "echo agent > a.txt; echo new > new.txt; rm old.txt");
            finished = Command::new(std::env::current_exe().unwrap())
                .args(["--ignored", "--exact", "parallel::crash_helper", "--test-threads=1"])
                .env("HEADRAIL_TEST_REPO", &t.root)
                .env("HEADRAIL_TEST_FIX", what)
                .env("HEADRAIL_TEST_CRASH_AFTER", after.to_string())
                .output()
                .unwrap()
                .status
                .success();
            let (r, c, at) = (t.repo(), Cancel::new(), format!("{what} after {after}"));
            assert_eq!(t.read("b.txt"), "not committed\n", "{at}");
            if what == "keep" {
                // The copy is whole, and the state from before comes back.
                assert_eq!(names(&look(&r, &w)), ["a.txt", "new.txt", "old.txt"], "{at}");
                let p = r.points().unwrap().into_iter().find(|p| p.meta.kind == PointKind::Recovery).unwrap();
                r.restore(&p, None, &IdCache::default(), &c).unwrap();
                assert_eq!(t.git(&["status", "--porcelain"]).trim(), "M b.txt", "{at}");
            } else {
                if !w.path.exists() {
                    let gone = r.removed_workspaces().unwrap().remove(0);
                    r.bring_back_workspace(&gone, &c).unwrap();
                }
                assert_eq!(read(&w.path, "new.txt"), "new\n", "{at}");
                assert_eq!(names(&look(&r, &w)), ["a.txt", "new.txt", "old.txt"], "{at}");
            }
            t.git(&["fsck", "--strict"]);
            if finished {
                break;
            }
        }
        assert!(finished, "{what} never got to its end");
    }
}
