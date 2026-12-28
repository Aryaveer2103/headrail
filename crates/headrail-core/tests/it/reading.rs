use crate::common::*;
use headrail_core::diff::{Content, LARGE};
use headrail_core::repo::{Opened, Operation};
use headrail_core::status::{Change, Conflict, Head};
use headrail_core::{Cancel, Kind, Repo, RepoPath};
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{PermissionsExt, symlink};

fn diff_text(t: &TestRepo, p: &str) -> String {
    let d = t.repo().diff_file(&t.file(p), LARGE, &Cancel::new()).unwrap();
    let d = d.text().unwrap_or_else(|| panic!("{:?}", d.content));
    (0..d.lines.len()).map(|i| format!("{:?} {}\n", d.lines[i].kind, String::from_utf8_lossy(d.bytes(i)))).collect()
}

#[test]
fn an_empty_repo_works() {
    let t = TestRepo::empty();
    t.write("new file", "a\n");
    let s = t.status();
    assert_eq!((s.commit, s.head), (None, Head::Branch("main".into())));
    assert_eq!(diff_text(&t, "new file"), "Add a\n");
    t.git(&["add", "."]);
    assert_eq!(diff_text(&t, "new file"), "Add a\n");
}

#[test]
fn all_kinds_of_changes_are_seen() {
    let t = TestRepo::with(&[
        ("mod", "1\n"),
        ("del", "1\n"),
        ("rm", "1\n"),
        ("link", "1\n"),
        ("cached", "1\n"),
        ("cached2", "1\n"),
        ("back", "1\n"),
        ("mode", "1\n"),
    ]);
    t.write("mod", "2\n");
    std::fs::remove_file(t.path("del")).unwrap();
    t.git(&["rm", "-q", "rm"]);
    std::fs::remove_file(t.path("link")).unwrap();
    symlink("mod", t.path("link")).unwrap();
    t.git(&["rm", "-q", "--cached", "cached", "cached2"]);
    t.write("cached2", "2\n");
    t.write("back", "2\n");
    t.git(&["add", "back"]);
    t.write("back", "1\n");
    std::fs::set_permissions(t.path("mode"), std::fs::Permissions::from_mode(0o755)).unwrap();
    t.write("ghost", "x");
    t.git(&["add", "ghost"]);
    std::fs::remove_file(t.path("ghost")).unwrap();
    t.write("dir/new", "n\n");
    let s = t.status();
    let got: Vec<_> = s.files.iter().map(|f| (f.path.to_string(), f.change)).collect();
    let want = [
        ("cached2", Change::Modified),
        ("del", Change::Deleted),
        ("dir/new", Change::New),
        ("link", Change::TypeChanged),
        ("mod", Change::Modified),
        ("mode", Change::Modified),
        ("rm", Change::Deleted),
    ];
    assert_eq!(got, want.map(|(p, c)| (p.to_owned(), c)));
    assert_eq!(diff_text(&t, "cached2"), "Delete 1\nAdd 2\n");
    assert_eq!(diff_text(&t, "del"), "Delete 1\n");
    let d = t.repo().diff_file(&t.file("mode"), LARGE, &Cancel::new()).unwrap();
    assert!(d.mode_changed() && d.content == Content::Same);
}

#[test]
fn odd_names_and_content() {
    let t = TestRepo::with(&[("a", "")]);
    let names: [&[u8]; 9] =
        [b"-", b"--help", b"-rf", b"with space", b"new\nline", b"tab\there", b"q\"uote'", b"\xff\xfe", b":(glob)*"];
    for n in names {
        t.write(OsStr::from_bytes(n), "hello\n");
    }
    t.write("bin", b"\0\x01");
    t.write("latin1", b"caf\xe9\n");
    let s = t.status();
    let r = t.repo();
    for n in names {
        let f = s.files.iter().find(|f| f.path == RepoPath::new(n)).unwrap_or_else(|| panic!("{n:?}"));
        let d = r.diff_file(f, LARGE, &Cancel::new()).unwrap();
        assert_eq!(d.text().unwrap().bytes(0), b"hello", "{n:?}");
    }
    assert_eq!(r.diff_file(&t.file("bin"), LARGE, &Cancel::new()).unwrap().content, Content::Binary);
    assert_eq!(r.diff_file(&t.file("latin1"), LARGE, &Cancel::new()).unwrap().text().unwrap().bytes(0), b"caf\xe9");
    // And the same names once git knows them.
    t.commit_all("odd");
    for n in names {
        t.write(OsStr::from_bytes(n), "bye\n");
    }
    for f in &t.status().files {
        assert_eq!(r.diff_file(f, LARGE, &Cancel::new()).unwrap().text().unwrap().bytes(1), b"bye", "{:?}", f.path);
    }
}

#[test]
fn very_large_files_are_not_loaded() {
    let t = TestRepo::with(&[("a", "")]);
    t.write("a", "x\n".repeat(200_000));
    let d = t.repo().diff_file(&t.file("a"), 100_000, &Cancel::new()).unwrap();
    assert_eq!(d.content, Content::TooLarge);
}

#[test]
fn a_nested_repo_and_a_submodule_are_left_alone() {
    let t = TestRepo::with(&[("a", "")]);
    let inner = TestRepo::with(&[("x", "1")]);
    t.git(&["-c", "protocol.file.allow=always", "submodule", "add", "-q", inner.root.to_str().unwrap(), "sub"]);
    t.commit_all("sub");
    t.git(&["init", "-q", "nested"]);
    t.write("nested/file", "1");
    t.write("sub/x", "2");
    let f = t.file("nested");
    assert!(f.unsupported.is_some());
    assert_eq!(t.repo().diff_file(&f, LARGE, &Cancel::new()).unwrap_err().kind, Kind::Unsupported);
    assert_eq!(t.names(), ["nested"], "edits inside a submodule are not shown");
    let (_, out) = t.try_git(&["-C", "sub", "-c", "user.name=a", "-c", "user.email=b", "commit", "-qam", "x"]);
    assert_eq!(out, "");
    let d = t.repo().diff_file(&t.file("sub"), LARGE, &Cancel::new()).unwrap();
    assert!(matches!(d.content, Content::Submodule { .. }), "{d:?}");
}

#[test]
fn conflicts_and_running_operations_are_seen() {
    let t = TestRepo::with(&[("f", "1\n"), ("g", "1\n")]);
    t.git(&["switch", "-qc", "other"]);
    t.write("f", "2\n");
    t.git(&["rm", "-q", "g"]);
    t.commit_all("theirs");
    t.git(&["switch", "-q", "main"]);
    t.write("f", "3\n");
    t.write("g", "3\n");
    t.commit_all("ours");
    assert!(!t.try_git(&["merge", "other"]).0);
    let s = t.status();
    assert_eq!(s.operation, Some(Operation::Merge));
    assert_eq!(s.conflicts(), 2);
    assert_eq!(t.file("f").change, Change::Conflicted(Conflict::BothModified));
    assert_eq!(t.file("g").change, Change::Conflicted(Conflict::DeletedByThem));
}

#[test]
fn detached_worktree_and_subfolder() {
    let t = TestRepo::with(&[("d/f", "1\n")]);
    t.git(&["worktree", "add", "-q", "--detach", "../wt"]);
    let r = Repo::open_ready(&t.root.parent().unwrap().join("wt/d")).unwrap();
    assert!(r.root().ends_with("wt"));
    assert_eq!(r.common_dir(), t.path(".git"));
    assert_eq!(r.status(&Cancel::new()).unwrap().head, Head::Detached);
}

#[test]
fn folders_that_are_not_repos_say_so() {
    isolate();
    let d = tempfile::tempdir().unwrap();
    let kind = |p: &std::path::Path| Repo::open(p, None).unwrap_err().kind;
    assert_eq!(kind(d.path()), Kind::NotARepo);
    assert_eq!(kind(&d.path().join("missing")), Kind::NotARepo);
    let t = TestRepo::empty();
    // Git before 2.45 says something else here, so look at the words too.
    for inside in [".git", ".git/hooks", ".git/refs/heads"] {
        std::fs::create_dir_all(t.path(inside)).unwrap();
        let e = Repo::open(&t.path(inside), None).unwrap_err();
        assert_eq!(e.kind, Kind::NotARepo);
        assert!(e.message.contains("inside of a .git folder"), "{inside}: {}", e.message);
    }
    t.git(&["init", "-q", "--bare", "b.git"]);
    let e = Repo::open(&t.path("b.git"), None).unwrap_err();
    assert_eq!(e.kind, Kind::Unsupported);
    assert!(e.message.contains("bare repo"), "{}", e.message);
}

/// A repo can arrive as a zip file with hostile settings in it.
#[test]
fn opening_and_reading_never_runs_code_from_the_repo() {
    let t = TestRepo::with(&[("f.txt", "1\n"), (".gitattributes", "*.txt diff=evil\n")]);
    let ran = t.root.parent().unwrap().join("ran");
    let cmd = format!("touch {}", ran.display());
    let hook = format!("#!/bin/sh\n{cmd}\n");
    for h in ["post-index-change", "reference-transaction", "post-checkout", "pre-commit", "fsmonitor-watchman"] {
        t.write(format!(".git/hooks/{h}"), &hook);
        std::fs::set_permissions(t.path(format!(".git/hooks/{h}")), std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    t.write("f.txt", "2\n");
    let use_it = |r: &Repo| {
        let s = r.status(&Cancel::new()).unwrap();
        r.diff_file(&s.files[0], LARGE, &Cancel::new()).unwrap();
        let p = r.save_point(headrail_core::snapshot::PointKind::Checkpoint, "x", &t.cache, &Cancel::new()).unwrap();
        r.restore(&p, None, &t.cache, &Cancel::new()).unwrap();
    };
    use_it(&t.repo());
    assert!(!ran.exists(), "a hook ran");

    for key in [
        "core.fsmonitor",
        "core.sshCommand",
        "diff.external",
        "diff.evil.command",
        "diff.evil.textconv",
        "filter.evil.clean",
        "merge.evil.driver",
        "credential.helper",
        "gpg.program",
        "remote.origin.uploadpack",
    ] {
        t.git(&["config", key, &cmd]);
        match Repo::open(&t.root, None).unwrap() {
            Opened::NeedsTrust(r) => assert_eq!(r.settings.len(), 1, "{key}"),
            Opened::Ready(_) => panic!("{key} was not noticed"),
        }
        assert!(!ran.exists(), "{key} ran while opening");
        t.git(&["config", "--unset", key]);
    }

    // Even after the user agrees, looking at changes runs none of these.
    t.git(&["config", "core.fsmonitor", &cmd]);
    t.git(&["config", "diff.external", &cmd]);
    t.git(&["config", "diff.evil.textconv", &cmd]);
    let Opened::NeedsTrust(req) = Repo::open(&t.root, None).unwrap() else { panic!() };
    let Opened::Ready(r) = Repo::open(&t.root, Some(&req.fingerprint())).unwrap() else { panic!() };
    t.write("f.txt", "3\n");
    use_it(&r);
    assert!(!ran.exists(), "a program from the settings ran");
    // A yes covers only the settings that were shown.
    t.git(&["config", "gpg.program", "other"]);
    assert!(matches!(Repo::open(&t.root, Some(&req.fingerprint())).unwrap(), Opened::NeedsTrust(_)));
}

#[test]
fn normal_lfs_and_husky_settings_need_no_question() {
    let t = TestRepo::empty();
    for (k, v) in [
        ("filter.lfs.clean", "git-lfs clean -- %f"),
        ("filter.lfs.smudge", "git-lfs smudge -- %f"),
        ("filter.lfs.process", "git-lfs filter-process"),
        ("filter.lfs.required", "true"),
        ("core.hooksPath", ".husky/_"),
        ("core.fsmonitor", "true"),
    ] {
        t.git(&["config", k, v]);
    }
    assert!(matches!(Repo::open(&t.root, None).unwrap(), Opened::Ready(_)));
}

#[test]
fn ignore_checks_take_names_literally() {
    let t = TestRepo::with(&[(".gitignore", "*.log\n")]);
    let paths: Vec<RepoPath> = ["a.log", ":(glob)*", ":!x", "-", "b"].map(Into::into).to_vec();
    assert_eq!(t.repo().ignored(&paths).unwrap(), ["a.log".into()]);
}

#[test]
fn ignored_folders_are_not_watched() {
    let t = TestRepo::with(&[("src/deep/a", "1\n"), (".gitignore", "node_modules\n")]);
    t.write("node_modules/x/y/z.js", "1\n");
    t.write("new/b", "1\n");
    let r = t.repo();
    let all = r.watch_folders(&Cancel::new()).unwrap();
    let has = |p: &str| all.contains(&r.root().join(p));
    assert!(has("src") && has("src/deep") && has("new") && has(".git") && has(".git/refs/heads"));
    assert!(!all.iter().any(|p| p.to_string_lossy().contains("node_modules")));
}

#[test]
fn line_counts_say_the_same_as_the_diff_of_each_file() {
    let t = TestRepo::with(&[("a.txt", "1\n2\n3\n"), ("gone", "1\n2\n"), ("same", "1\n"), ("dir/ü \t.txt", "1\n")]);
    t.write("a.txt", "1\nX\nY\n3\n");
    t.write("dir/ü \t.txt", "1\n2");
    t.write("new", "1\n2\nno end");
    t.write("-", "1\n");
    t.write("empty", "");
    std::fs::write(t.root.join("picture"), b"\x89PNG\0\0\n").unwrap();
    std::fs::remove_file(t.root.join("gone")).unwrap();
    let r = t.repo();
    let files = r.status(&Cancel::new()).unwrap().files;
    let counts = r.line_counts(&files, 1000, &Cancel::new()).unwrap();
    assert_eq!(files.len(), 7);
    for (f, n) in files.iter().zip(counts) {
        let d = r.diff_file(f, 1000, &Cancel::new()).unwrap();
        match d.text() {
            Some(x) => assert_eq!(n, Some((x.added(), x.deleted())), "{}", f.path),
            None => assert!(n.is_none_or(|n| n == (0, 0)), "{} {n:?}", f.path),
        }
    }
    // A new file that is too long is not read to its end.
    t.write("new", "x\n".repeat(600));
    let new: Vec<_> = files.into_iter().filter(|f| f.path == "new".into()).collect();
    assert_eq!(r.line_counts(&new, 1000, &Cancel::new()).unwrap(), [None]);
}

#[test]
fn line_counts_before_the_first_commit() {
    let t = TestRepo::empty();
    t.write("a", "1\n2\n");
    let files = t.repo().status(&Cancel::new()).unwrap().files;
    assert_eq!(t.repo().line_counts(&files, 1000, &Cancel::new()).unwrap(), [Some((2, 0))]);
    t.git(&["add", "a"]);
    let files = t.repo().status(&Cancel::new()).unwrap().files;
    assert_eq!(t.repo().line_counts(&files, 1000, &Cancel::new()).unwrap(), [Some((2, 0))]);
}
