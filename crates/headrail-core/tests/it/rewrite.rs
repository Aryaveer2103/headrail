use crate::common::TestRepo;
use headrail_core::diff::{LARGE, LineKind};
use headrail_core::rewrite::{Group, Part, Rewritten};
use headrail_core::{Cancel, Kind, Result};

/// Commits a, b, c, d on top of a first one. Each has its own file, and all
/// but the first add a line far from the others to one shared file.
fn repo() -> TestRepo {
    let shared: String = (0..40).map(|i| format!("{i}\n")).collect();
    let t = TestRepo::with(&[("shared.txt", &shared), ("base.txt", "x\n")]);
    for (i, n) in ["a", "b", "c", "d"].iter().enumerate() {
        t.write(format!("{n}.txt"), format!("{n}\n"));
        let text = t.read("shared.txt").replace(&format!("\n{}\n", 5 + i * 9), &format!("\n{n}\n"));
        t.write("shared.txt", text);
        t.git(&["add", "-A"]);
        let date = format!("17000{i}0000 +0{i}30");
        let who = format!("--author=P\u{e9}r {n} <{n}@example.com>");
        t.git(&["commit", "-qm", &format!("{n}\n\nbody of {n}"), &who, "--date", &date]);
    }
    t
}

fn ids(t: &TestRepo) -> Vec<String> {
    t.git(&["log", "--reverse", "--format=%H"]).lines().map(str::to_owned).collect()
}

fn log(t: &TestRepo, format: &str) -> Vec<String> {
    t.git(&["log", "--reverse", &format!("--format={format}")]).lines().map(str::to_owned).collect()
}

fn arrange(t: &TestRepo, order: &[&[&str]], message: Option<&str>) -> Result<Rewritten> {
    let groups: Vec<Group> = order
        .iter()
        .map(|g| Group {
            commits: g.iter().map(|s| (*s).to_owned()).collect(),
            message: if g.len() > 1 || order.len() == 1 { message.map(str::to_owned) } else { None },
        })
        .collect();
    t.repo().arrange(&groups, order[0][0], &t.cache, &Cancel::new())
}

/// Changes, staged changes and new files that must all survive.
fn dirty(t: &TestRepo) {
    t.write("base.txt", "staged\n");
    t.git(&["add", "base.txt"]);
    t.write("base.txt", "staged\nand more\n");
    t.write("new.txt", "new\n");
}

fn state(t: &TestRepo) -> (Vec<String>, String, String) {
    (t.everything().iter().map(|e| format!("{e:?}")).collect(), t.git(&["ls-files", "-s"]), t.git(&["status", "-s"]))
}

#[test]
fn another_order_keeps_files_people_and_dates() {
    let t = repo();
    dirty(&t);
    let (i, before) = (ids(&t), state(&t));
    let r = arrange(&t, &[&[&i[4]], &[&i[2]], &[&i[3]], &[&i[1]]], None).unwrap();
    assert_eq!(log(&t, "%s"), ["first", "d", "b", "c", "a"]);
    assert_eq!(
        log(&t, "%an %ae %ad %b")[1],
        "P\u{e9}r d d@example.com Tue Nov 14 06:13:20 2023 +0330 body of d"
            .replace("Tue Nov 14 06:13:20 2023 +0330", &t.git(&["log", "-1", "--format=%ad", &i[4]]))
    );
    assert_eq!(t.git(&["show", "--stat", "--format=", "HEAD~3", "--", "d.txt"]).lines().count(), 2);
    assert_eq!(state(&t), before);
    assert_eq!(t.git(&["rev-parse", "HEAD^{tree}"]), t.git(&["rev-parse", &format!("{}^{{tree}}", i[4])]));
    assert_eq!(r.commit, ids(&t)[1]);
    t.git(&["fsck", "--strict"]);
    // Undo brings back the very same commits.
    t.repo().undo_rewrite(&r).unwrap();
    assert_eq!(ids(&t), i);
    assert_eq!(state(&t), before);
}

#[test]
fn commits_below_the_change_stay_the_same() {
    let t = repo();
    let i = ids(&t);
    arrange(&t, &[&[&i[1]], &[&i[2]], &[&i[4]], &[&i[3]]], None).unwrap();
    let now = ids(&t);
    assert_eq!(now[..3], i[..3]);
    assert_ne!(now[3..], i[3..]);
}

#[test]
fn two_become_one_also_from_far_apart() {
    let t = repo();
    dirty(&t);
    let (i, before) = (ids(&t), state(&t));
    let r = arrange(&t, &[&[&i[1], &i[4]], &[&i[2]], &[&i[3]]], None).unwrap();
    assert_eq!(log(&t, "%s"), ["first", "a", "b", "c"]);
    assert_eq!(t.git(&["log", "-1", "--format=%B", &r.commit]), "a\n\nbody of a\n\nd\n\nbody of d");
    assert_eq!(t.git(&["log", "-1", "--format=%ae", &r.commit]), "a@example.com");
    assert_eq!(state(&t), before);
    let i = ids(&t);
    arrange(&t, &[&[&i[2], &i[3]]], Some(" both \n")).unwrap();
    assert_eq!(log(&t, "%s"), ["first", "a", "both"]);
    assert_eq!(state(&t), before);
}

#[test]
fn another_message_and_the_first_commit_of_all() {
    let t = repo();
    let (i, before) = (ids(&t), state(&t));
    let all: Vec<Group> = i.iter().map(|c| Group::same(c)).collect();
    let mut order = all.clone();
    order[0].message = Some("Better\n\n# not a comment".into());
    t.repo().arrange(&order, &i[0], &t.cache, &Cancel::new()).unwrap();
    assert_eq!(log(&t, "%s"), ["Better", "a", "b", "c", "d"]);
    assert_eq!(t.git(&["log", "-1", "--format=%b", "HEAD~4"]), "# not a comment");
    assert_eq!(state(&t), before);
    // Nothing to do, or nothing to say.
    let i = ids(&t);
    assert_eq!(arrange(&t, &[&[&i[4]]], None).unwrap_err().kind, Kind::Invalid);
    assert_eq!(arrange(&t, &[&[&i[4]]], Some("  ")).unwrap_err().kind, Kind::Invalid);
    // The first commit can change places too.
    arrange(&t, &[&[&i[1]], &[&i[0]], &[&i[2]], &[&i[3]], &[&i[4]]], None).unwrap_err();
    assert_eq!(ids(&t), i);
}

#[test]
fn what_does_not_fit_changes_nothing_and_says_why() {
    let t = TestRepo::with(&[("f.txt", "1\n")]);
    for n in ["2", "3"] {
        t.write("f.txt", format!("{n}\n"));
        t.commit_all(&format!("make it {n}"));
    }
    dirty(&t);
    let (i, before, refs) = (ids(&t), state(&t), t.git(&["for-each-ref"]));
    let e = arrange(&t, &[&[&i[2]], &[&i[1]]], None).unwrap_err();
    assert_eq!(e.kind, Kind::Conflict);
    assert!(e.message.contains("\u{201c}make it 3\u{201d} builds on \u{201c}make it 2\u{201d}"), "{}", e.message);
    assert!(e.message.contains("f.txt") && e.message.contains("Nothing has changed"), "{}", e.message);
    assert_eq!((ids(&t), state(&t), t.git(&["for-each-ref"])), (i, before, refs));
}

#[test]
fn says_no_to_what_others_have_and_to_merges() {
    let t = repo();
    let i = ids(&t);
    let refuse = |order: &[&[&str]], word: &str| {
        let before = (ids(&t), t.git(&["for-each-ref"]));
        let e = arrange(&t, order, Some("x")).unwrap_err();
        assert!(e.message.contains(word), "{word}: {}", e.message);
        assert_eq!((ids(&t), t.git(&["for-each-ref"])), before);
    };
    t.git(&["update-ref", "refs/remotes/origin/main", &i[3]]);
    refuse(&[&[&i[4]], &[&i[3]]], "on the server already");
    arrange(&t, &[&[&i[4]]], Some("only mine")).unwrap();
    t.git(&["update-ref", "-d", "refs/remotes/origin/main"]);
    let i = ids(&t);
    // A commit from the middle, or one from elsewhere.
    refuse(&[&[&i[2]]], "changed while");
    refuse(&[&[&i[4]], &[&"0".repeat(40)]], "changed while");
    t.git(&["tag", "-m", "x", "v1", &i[4]]);
    refuse(&[&[&i[4]]], "v1");
    t.git(&["tag", "-d", "v1"]);
    t.git(&["checkout", "-q", "--detach"]);
    refuse(&[&[&i[4]]], "not on a branch");
    t.git(&["checkout", "-q", "main"]);
    t.git(&["checkout", "-qb", "side", "HEAD~2"]);
    t.write("side.txt", "s");
    t.commit_all("side");
    t.git(&["checkout", "-q", "main"]);
    t.git(&["merge", "-q", "--no-edit", "side"]);
    let i = log(&t, "%H").last().unwrap().clone();
    refuse(&[&[&i]], "merge");
}

fn split(t: &TestRepo, commit: &str, whole: &[&str], lines: Option<(&str, &str)>) -> Result<Rewritten> {
    let r = t.repo();
    let c = r.log(commit, 0, 1, &Cancel::new()).unwrap().remove(0);
    let files = r.commit_files(&c, &Cancel::new()).unwrap();
    let find = |n: &str| files.iter().find(|f| f.path.to_string() == n).unwrap();
    let mut parts: Vec<Part> = whole.iter().map(|n| Part { file: find(n), lines: None }).collect();
    let d = lines.map(|(f, _)| r.commit_diff(&c, find(f), LARGE, &Cancel::new()).unwrap());
    let d = d.as_ref().map(|d| match &d.content {
        headrail_core::diff::Content::Text(t) => t,
        _ => panic!("no text"),
    });
    let on: Vec<bool> = d
        .map(|d| {
            (0..d.lines.len())
                .map(|i| d.lines[i].kind != LineKind::Context && d.bytes(i) == lines.unwrap().1.as_bytes())
                .collect()
        })
        .unwrap_or_default();
    if let (Some((f, _)), Some(d)) = (lines, d) {
        parts.push(Part { file: find(f), lines: Some((d, &on)) });
    }
    r.split_commit(commit, &parts, ["one", "two"], &t.cache, &Cancel::new())
}

#[test]
fn one_becomes_two_by_files_and_lines() {
    let t = TestRepo::with(&[("a.txt", "1\n2\n3\n"), ("gone.txt", "g\n"), ("old name.txt", "same\nsame\nsame\n")]);
    t.write("a.txt", "1\nx\n2\n3\ny\n");
    t.write("b.txt", "p\nq\n");
    std::fs::remove_file(t.path("gone.txt")).unwrap();
    std::fs::rename(t.path("old name.txt"), t.path("new name.txt")).unwrap();
    t.git(&["add", "-A"]);
    t.git(&["commit", "-qm", "big", "--author=Ann <ann@example.com>"]);
    t.write("later.txt", "l");
    t.commit_all("later");
    dirty(&t);
    let (i, before) = (ids(&t), state(&t));
    let r = split(&t, &i[1], &["gone.txt", "new name.txt"], Some(("a.txt", "x"))).unwrap();
    assert_eq!(log(&t, "%s %an"), ["first Test", "one Ann", "two Ann", "later Test"]);
    assert_eq!(state(&t), before);
    assert_eq!(t.git(&["show", &format!("{}:a.txt", r.commit)]), "1\nx\n2\n3");
    assert_eq!(t.git(&["ls-tree", "--name-only", &r.commit]), "a.txt\nnew name.txt");
    t.repo().undo_rewrite(&r).unwrap();
    assert_eq!(ids(&t), i);
    // One line of a new file.
    let r = split(&t, &i[1], &[], Some(("b.txt", "q"))).unwrap();
    assert_eq!(t.git(&["show", &format!("{}:b.txt", r.commit)]), "q");
    assert_eq!(state(&t), before);
    t.repo().undo_rewrite(&r).unwrap();
    // Everything or nothing in the first half makes no sense.
    let all = ["a.txt", "b.txt", "gone.txt", "new name.txt"];
    assert_eq!(split(&t, &i[1], &all, None).unwrap_err().kind, Kind::Invalid);
    assert_eq!(split(&t, &i[1], &[], None).unwrap_err().kind, Kind::Invalid);
    assert_eq!(ids(&t), i);
    // The very first commit.
    split(&t, &i[0], &["a.txt"], None).unwrap();
    assert_eq!(log(&t, "%s"), ["one", "two", "big", "later"]);
    assert_eq!(state(&t), before);
}

#[test]
fn undo_refuses_when_there_is_newer_work() {
    let t = repo();
    let i = ids(&t);
    let r = arrange(&t, &[&[&i[4]], &[&i[3]]], None).unwrap();
    t.commit_all("newer");
    let now = ids(&t);
    assert_eq!(t.repo().undo_rewrite(&r).unwrap_err().kind, Kind::Unsupported);
    assert_eq!(ids(&t), now);
}

/// The old commits stay for as long as the recovery point does.
#[test]
fn old_commits_survive_a_clean_up_by_git() {
    let t = repo();
    let i = ids(&t);
    let r = arrange(&t, &[&[&i[4]], &[&i[3]]], None).unwrap();
    t.git(&["reflog", "expire", "--expire=now", "--all"]);
    t.git(&["gc", "-q", "--prune=now"]);
    t.repo().undo_rewrite(&r).unwrap();
    assert_eq!(ids(&t), i);
}

#[test]
fn signed_commits_are_signed_again() {
    let t = repo();
    let key = t.path("../key");
    let made = std::process::Command::new("ssh-keygen").args(["-qt", "ed25519", "-N", "", "-f"]).arg(&key).status();
    if !made.is_ok_and(|s| s.success()) {
        eprintln!("skipped: no ssh-keygen");
        return;
    }
    t.git(&["config", "gpg.format", "ssh"]);
    t.git(&["config", "user.signingKey", key.to_str().unwrap()]);
    t.git(&["commit", "-q", "--amend", "--no-edit", "-S"]);
    let i = ids(&t);
    let mut t = t;
    t.trusts = true;
    arrange(&t, &[&[&i[4]], &[&i[3]]], None).unwrap();
    let signed = |c: &str| t.git(&["cat-file", "commit", c]).contains("gpgsig");
    assert!(signed("HEAD~1") && !signed("HEAD"));
    // The key is gone: nothing may change, least of all to an unsigned commit.
    std::fs::remove_file(&key).unwrap();
    let i = ids(&t);
    arrange(&t, &[&[&i[4]], &[&i[3]]], None).unwrap_err();
    assert_eq!(ids(&t), i);
}

/// Runs in its own process, which ends in the middle.
#[test]
#[ignore = "only started by the test below"]
fn crash_helper() {
    let Some(dir) = std::env::var_os("HEADRAIL_TEST_REPO") else { return };
    let r = headrail_core::Repo::open_ready(std::path::Path::new(&dir)).unwrap();
    let own = r.own_commits(&Cancel::new()).unwrap();
    let id = |i: usize| own[i].id.clone();
    let order = [Group::same(&id(0)), Group { commits: vec![id(2), id(1)], message: None }];
    r.arrange(&order, &id(0), &Default::default(), &Cancel::new()).unwrap();
}

#[test]
#[cfg_attr(not(debug_assertions), ignore = "release builds cannot be told to crash")]
fn a_crash_leaves_the_old_commits_or_the_new_ones() {
    let mut outcomes = Vec::new();
    for after in 1..5 {
        let t = repo();
        dirty(&t);
        let (i, before) = (ids(&t), state(&t));
        let ok = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--ignored", "--exact", "rewrite::crash_helper", "--test-threads=1"])
            .env("HEADRAIL_TEST_REPO", &t.root)
            .env("HEADRAIL_TEST_CRASH_AFTER", after.to_string())
            .output()
            .unwrap()
            .status
            .success();
        assert_eq!(state(&t), before, "after {after}");
        t.git(&["fsck", "--strict"]);
        let moved = ids(&t) != i;
        if moved {
            assert_eq!(log(&t, "%s"), ["first", "a", "d", "b"]);
            assert!(t.repo().points().unwrap()[0].meta.head.as_ref() == i.last());
        }
        outcomes.push((ok, moved));
    }
    assert_eq!(outcomes, [(false, false), (false, false), (false, true), (true, true)]);
}

#[test]
fn an_agent_commits_in_the_middle() {
    let t = repo();
    let i = ids(&t);
    // A slow signing program stands in for a long clean up.
    let slow = t.path("../slow");
    std::fs::write(&slow, format!("#!/bin/sh\ncd '{}'\ngit -c commit.gpgSign=false commit -q --allow-empty -m agent\ncat >/dev/null\necho '-----BEGIN PGP SIGNATURE-----'\necho '[GNUPG:] SIG_CREATED ' >&2\n", t.root.display())).unwrap();
    std::fs::set_permissions(&slow, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    t.git(&["config", "commit.gpgSign", "true"]);
    t.git(&["config", "gpg.program", slow.to_str().unwrap()]);
    let mut t = t;
    t.trusts = true;
    let before = t.everything();
    let e = arrange(&t, &[&[&i[4]], &[&i[3]]], None).unwrap_err();
    assert_eq!(e.kind, Kind::ChangedMeanwhile, "{e:?}");
    assert_eq!(log(&t, "%s").last().unwrap(), "agent");
    assert!(ids(&t).starts_with(&i));
    assert_eq!(t.everything(), before);
}
