use crate::common::*;
use headrail_core::snapshot::{Point, PointKind};
use headrail_core::{Cancel, Kind, RepoPath};
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{PermissionsExt, symlink};

impl TestRepo {
    pub fn checkpoint(&self) -> Point {
        self.repo().save_point(PointKind::Checkpoint, "before the agent", &self.cache, &Cancel::new()).unwrap()
    }
    pub fn restore(&self, p: &Point) -> headrail_core::snapshot::Restored {
        self.repo().restore(p, None, &self.cache, &Cancel::new()).unwrap()
    }
    fn git_state(&self) -> String {
        [
            self.git(&["for-each-ref", "refs/heads", "refs/tags", "refs/stash"]),
            self.git(&["ls-files", "-s"]),
            self.git(&["status", "--porcelain=v2", "--branch"]),
        ]
        .join("\n")
    }
}

fn messy() -> TestRepo {
    let t = TestRepo::with(&[
        ("keep", "same\n"),
        ("mod", "1\n"),
        ("del", "1\n"),
        ("dir/a", "a\n"),
        ("dir/b", "b\n"),
        ("run.sh", "#!/bin/sh\n"),
        (".gitignore", "ignored/\n*.log\n"),
        ("mixed", "a\r\nb\n"),
    ]);
    t.write("mod", "2\n");
    t.write("staged", "s1\n");
    t.git(&["add", "staged"]);
    t.write("staged", "s2\n");
    std::fs::remove_file(t.path("del")).unwrap();
    t.write("untracked/x y", "u\n");
    t.write(OsStr::from_bytes(b"odd\n\"\\\xff"), "odd\n");
    t.write("empty", "");
    t.write("bin", b"\0\r\n\xff");
    t.write("ignored/big", "i\n");
    symlink("nowhere", t.path("dangling")).unwrap();
    std::fs::set_permissions(t.path("run.sh"), std::fs::Permissions::from_mode(0o755)).unwrap();
    t
}

#[test]
fn a_checkpoint_changes_nothing_and_brings_everything_back() {
    let t = messy();
    let (files, git) = (t.everything(), t.git_state());
    let p = t.checkpoint();
    assert_eq!(t.everything(), files);
    assert_eq!(t.git_state(), git);
    assert_eq!(p.meta.branch.as_deref(), Some("main"));

    // An agent goes wild.
    t.write("keep", "changed\n");
    t.write("mod", "3\n");
    t.write("del", "back\n");
    t.write("mixed", "a\nb\n");
    t.write("bin", "text");
    std::fs::remove_dir_all(t.path("dir")).unwrap();
    std::fs::remove_dir_all(t.path("untracked")).unwrap();
    std::fs::remove_file(t.path("dangling")).unwrap();
    std::fs::remove_file(t.path("empty")).unwrap();
    std::fs::remove_file(t.path(OsStr::from_bytes(b"odd\n\"\\\xff"))).unwrap();
    std::fs::set_permissions(t.path("run.sh"), std::fs::Permissions::from_mode(0o644)).unwrap();
    t.write("agent/new/file", "n\n");
    t.write("ignored/big", "i2\n");
    let wild = t.everything();

    let r = t.restore(&p);
    let mut want = files;
    want.get_mut(std::path::Path::new("ignored/big")).unwrap().1 = b"i2\n".to_vec();
    assert_eq!(t.everything(), want);
    assert!(!t.path("agent").exists(), "empty folders are removed");
    assert!(r.skipped.is_empty());
    assert_eq!(t.git(&["for-each-ref", "refs/heads"]), git.lines().next().unwrap());

    // And the restore itself can be undone.
    t.restore(&r.recovery);
    assert_eq!(t.everything(), wild);
}

#[test]
fn works_before_the_first_commit_and_in_an_empty_folder() {
    let t = TestRepo::empty();
    let nothing = t.checkpoint();
    t.write("a", "1");
    let one = t.checkpoint();
    t.write("a", "2");
    t.restore(&one);
    assert_eq!(t.read("a"), "1");
    t.restore(&nothing);
    assert!(t.everything().is_empty());
}

#[test]
fn line_endings_survive_every_setting() {
    for (key, value) in [("core.autocrlf", "true"), ("core.autocrlf", "input"), ("core.eol", "crlf")] {
        let t = TestRepo::empty();
        t.git(&["config", key, value]);
        t.write(".gitattributes", "*.crlf text eol=crlf\n*.id ident\n*.u16 working-tree-encoding=UTF-16LE\n");
        t.write("a.crlf", "1\r\n2\r\n");
        t.write("b", "1\r\n2\n");
        t.write("c.id", "$Id$\n");
        t.write("d.u16", b"h\0i\0\n\0");
        t.commit_all("x");
        let before = t.everything();
        let p = t.checkpoint();
        for f in ["a.crlf", "b", "c.id", "d.u16"] {
            t.write(f, "z\n");
        }
        t.restore(&p);
        assert_eq!(t.everything(), before, "{key}={value}");
    }
}

#[test]
fn only_the_chosen_file_is_restored() {
    let t = messy();
    let p = t.checkpoint();
    t.write("mod", "agent\n");
    t.write("keep", "agent\n");
    t.write("added", "agent\n");
    let r = t.repo();
    r.restore(&p, Some(&["mod".into(), "added".into()]), &t.cache, &Cancel::new()).unwrap();
    assert_eq!((t.read("mod"), t.read("keep")), ("2\n".into(), "agent\n".into()));
    assert!(!t.path("added").exists());
}

#[test]
fn a_symlink_swap_cannot_make_us_write_outside() {
    let t = TestRepo::with(&[("d/f", "mine\n"), ("e/f", "mine\n")]);
    let p = t.checkpoint();
    let outside = t.root.parent().unwrap().join("outside");
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(outside.join("f"), "precious\n").unwrap();
    for d in ["d", "e"] {
        std::fs::remove_dir_all(t.path(d)).unwrap();
        symlink(&outside, t.path(d)).unwrap();
    }
    t.restore(&p);
    assert_eq!(std::fs::read_to_string(outside.join("f")).unwrap(), "precious\n");
    assert!(t.path("d").symlink_metadata().unwrap().is_dir());
    assert_eq!(t.read("e/f"), "mine\n");
}

#[test]
fn files_and_folders_can_swap_places() {
    let t = TestRepo::with(&[("x", "file\n"), ("y/z", "deep\n")]);
    let before = t.everything();
    let p = t.checkpoint();
    std::fs::remove_file(t.path("x")).unwrap();
    t.write("x/inner/deep", "1\n");
    std::fs::remove_dir_all(t.path("y")).unwrap();
    t.write("y", "now a file\n");
    let wild = t.everything();
    let r = t.restore(&p);
    assert_eq!(t.everything(), before);
    t.restore(&r.recovery);
    assert_eq!(t.everything(), wild);
}

#[test]
fn changed_ignore_rules_never_delete_or_overwrite_unsaved_files() {
    let t = TestRepo::with(&[(".gitignore", "secret.env\n"), ("notes", "n\n")]);
    t.write("secret.env", "KEY=1\n");
    let p = t.checkpoint();
    // The agent stops ignoring one file and starts ignoring another.
    t.write(".gitignore", "notes\n");
    t.write("notes", "agent\n");
    t.git(&["rm", "-q", "--cached", "notes"]);
    let r = t.restore(&p);
    assert_eq!(t.read("secret.env"), "KEY=1\n", "it was there before the checkpoint");
    assert_eq!(t.read("notes"), "n\n");
    // The agent's version was saved although it was ignored.
    let saved = t.git(&["show", &format!("{}:notes", r.recovery.commit)]);
    assert_eq!(saved, "agent");
}

#[test]
fn an_ignored_folder_in_the_way_is_reported_not_removed() {
    let t = TestRepo::with(&[(".gitignore", "*.log\n"), ("out", "file\n")]);
    let p = t.checkpoint();
    std::fs::remove_file(t.path("out")).unwrap();
    t.write("out/today.log", "only copy\n");
    let r = t.restore(&p);
    assert_eq!(r.skipped.len(), 1);
    assert_eq!(t.read("out/today.log"), "only copy\n");
}

#[test]
fn points_survive_gc_and_belong_to_one_worktree() {
    let t = messy();
    let p = t.checkpoint();
    t.git(&["worktree", "add", "-q", "../wt"]);
    let other = headrail_core::Repo::open_ready(&t.root.parent().unwrap().join("wt")).unwrap();
    assert!(other.points().unwrap().is_empty());
    std::fs::remove_file(t.path("untracked/x y")).unwrap();
    t.git(&["reflog", "expire", "--expire=now", "--all"]);
    t.git(&["gc", "-q", "--prune=now"]);
    assert_eq!(t.repo().points().unwrap(), std::slice::from_ref(&p));
    t.restore(&p);
    assert_eq!(t.read("untracked/x y"), "u\n");
    let index = p.meta.index.clone().unwrap();
    assert_eq!(t.git(&["show", &format!("{index}:0/staged")]), "s1", "staged content is kept too");
    t.repo().delete_point(&p).unwrap();
    assert!(!t.repo().points().unwrap().contains(&p));
}

#[test]
fn conflicted_files_are_saved_with_all_versions() {
    let t = TestRepo::with(&[("f", "1\n")]);
    t.git(&["switch", "-qc", "other"]);
    t.write("f", "2\n");
    t.commit_all("2");
    t.git(&["switch", "-q", "main"]);
    t.write("f", "3\n");
    t.commit_all("3");
    assert!(!t.try_git(&["merge", "other"]).0);
    t.write("f", "half resolved\n");
    let p = t.checkpoint();
    let i = p.meta.index.clone().unwrap();
    let show = |s: &str| t.git(&["show", s]);
    assert_eq!([show(&format!("{i}:1/f")), show(&format!("{i}:2/f")), show(&format!("{i}:3/f"))], ["1", "3", "2"]);
    t.git(&["merge", "--abort"]);
    t.restore(&p);
    assert_eq!(t.read("f"), "half resolved\n");
}

#[test]
fn an_unreadable_file_stops_a_recovery_but_not_a_checkpoint() {
    let t = TestRepo::with(&[("a", "1\n")]);
    t.write("locked", "x\n");
    std::fs::set_permissions(t.path("locked"), std::fs::Permissions::from_mode(0o000)).unwrap();
    let p = t.checkpoint();
    assert_eq!(p.meta.not_saved, ["locked"]);
    let e = t.repo().discard_files(&[t.file("locked")], &t.cache, &Cancel::new()).unwrap_err();
    assert_eq!(e.kind, Kind::RecoveryFailed);
    assert!(t.path("locked").exists());
}

#[test]
fn if_the_recovery_point_cannot_be_saved_nothing_happens() {
    let t = messy();
    let p = t.checkpoint();
    t.write("mod", "newer\n");
    t.write("fresh", "newer\n");
    let before = t.everything();
    let objects = t.path(".git/objects");
    let set = |m| {
        for d in std::fs::read_dir(&objects).unwrap() {
            std::fs::set_permissions(d.unwrap().path(), std::fs::Permissions::from_mode(m)).unwrap();
        }
        std::fs::set_permissions(&objects, std::fs::Permissions::from_mode(m)).unwrap();
    };
    set(0o555);
    let r = t.repo();
    let a = r.restore(&p, None, &t.cache, &Cancel::new()).unwrap_err();
    let b = r.discard_files(&[t.file("mod")], &t.cache, &Cancel::new()).unwrap_err();
    let after = t.everything();
    set(0o755);
    assert_eq!((a.kind, b.kind), (Kind::RecoveryFailed, Kind::RecoveryFailed));
    assert_eq!(after, before);
}

#[test]
fn a_cancelled_restore_changes_nothing_when_early() {
    let t = messy();
    let p = t.checkpoint();
    t.write("mod", "x");
    let before = t.everything();
    let c = Cancel::new();
    c.cancel();
    assert_eq!(t.repo().restore(&p, None, &t.cache, &c).unwrap_err().kind, Kind::Cancelled);
    assert_eq!(t.everything(), before);
}

/// Runs the hidden test below in its own process, which dies halfway.
#[test]
#[cfg_attr(not(debug_assertions), ignore = "release builds cannot be told to crash")]
fn a_crash_halfway_loses_nothing() {
    for after in 1..=5 {
        let t = messy();
        let p = t.checkpoint();
        let want = t.everything();
        for f in ["keep", "mod", "dir/a", "dir/b", "bin"] {
            t.write(f, format!("agent {f}\n"));
        }
        t.write("agent", "new\n");
        let wild = t.everything();
        let o = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["snapshot::crash_child", "--exact", "--ignored", "--test-threads=1"])
            .env("HEADRAIL_TEST_CRASH_AFTER", after.to_string())
            .env("HEADRAIL_TEST_REPO", &t.root)
            .output()
            .unwrap();
        assert!(!o.status.success(), "the child should have crashed");
        let now = t.everything();
        assert_ne!(now, wild);
        // Each file is either the old or the new version, never half of one.
        for (path, content) in &now {
            assert!(Some(content) == wild.get(path) || Some(content) == want.get(path), "{path:?}");
        }
        let points = t.repo().points().unwrap();
        let recovery = points.iter().find(|p| p.meta.kind == PointKind::Recovery).unwrap();
        t.restore(recovery);
        assert_eq!(t.everything(), wild);
        t.restore(&p);
        assert_eq!(t.everything(), want);
    }
}

#[test]
#[ignore = "only started by a_crash_halfway_loses_nothing"]
fn crash_child() {
    let Some(root) = std::env::var_os("HEADRAIL_TEST_REPO") else {
        return;
    };
    let r = headrail_core::Repo::open_ready(root.as_ref()).unwrap();
    let points = r.points().unwrap();
    r.restore(&points[0], None, &Default::default(), &Cancel::new()).unwrap();
}

/// The content comes from git-lfs itself, if it is installed.
#[test]
fn lfs_files_come_back_without_being_copied_into_git() {
    let t = TestRepo::empty();
    if !t.try_git(&["lfs", "install", "--local"]).0 {
        eprintln!("git-lfs is missing, test skipped");
        return;
    }
    t.write(".gitattributes", "*.bin filter=lfs diff=lfs merge=lfs -text\n");
    let big = "0123456789".repeat(100_000);
    t.write("a.bin", &big);
    t.commit_all("lfs");
    let p = t.checkpoint();
    assert!(t.git(&["cat-file", "-p", &format!("{}:a.bin", p.commit)]).starts_with("version https://git-lfs"));
    t.write("a.bin", "agent broke it");
    let r = t.restore(&p);
    assert_eq!(t.read("a.bin"), big);
    t.restore(&r.recovery);
    assert_eq!(t.read("a.bin"), "agent broke it");
}

#[test]
fn a_sha256_repo_works() {
    let t = TestRepo::empty();
    std::fs::remove_dir_all(t.path(".git")).unwrap();
    t.git(&["init", "-q", "--object-format=sha256"]);
    t.write("a", "1\n");
    let p = t.checkpoint();
    t.write("a", "2\n");
    t.restore(&p);
    assert_eq!(t.read("a"), "1\n");
    let _: RepoPath = "a".into();
}

/// Git only knows "can be run" or not. People also have group folders, other
/// umasks and private files.
#[test]
fn exact_permissions_come_back() {
    let t = TestRepo::with(&[("a", "1\n"), ("b", "1\n"), ("c", "1\n"), ("run", "1\n")]);
    let set = |p: &str, m: u32| std::fs::set_permissions(t.path(p), std::fs::Permissions::from_mode(m)).unwrap();
    let want = [("a", 0o664), ("b", 0o664), ("c", 0o640), ("run", 0o775), ("odd \n\"name", 0o444), ("own", 0o700)];
    t.write("odd \n\"name", "1\n");
    t.write("own", "1\n");
    let modes = || want.map(|(p, _)| (p, t.path(p).metadata().unwrap().permissions().mode() & 0o777));
    want.iter().for_each(|(p, m)| set(p, *m));
    let p = t.checkpoint();
    for (f, _) in want {
        std::fs::remove_file(t.path(f)).unwrap();
        if f != "b" {
            t.write(f, "other\n");
        }
    }
    let before = modes_of(&t, &["a", "c", "run", "own"]);
    let r = t.restore(&p);
    assert_eq!(modes(), want);
    t.restore(&r.recovery);
    assert_eq!(modes_of(&t, &["a", "c", "run", "own"]), before);
}

fn modes_of(t: &TestRepo, files: &[&str]) -> Vec<u32> {
    files.iter().map(|f| t.path(f).metadata().unwrap().permissions().mode()).collect()
}
