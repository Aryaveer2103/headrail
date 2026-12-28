//! Repos that are damaged, half finished or set up in an unusual way. Headrail must
//! say what is wrong, or work, but never make it worse.

use crate::common::TestRepo;
use headrail_core::branch::Changes;
use headrail_core::snapshot::PointKind;
use headrail_core::{Cancel, Kind, RepoPath};

/// Runs what a user could click. Errors are fine, a panic or a lost file is not.
fn click_everything(t: &TestRepo) {
    let c = Cancel::new();
    let Ok(r) = headrail_core::Repo::open_ready(&t.root) else { return };
    if let Ok(s) = r.status(&c) {
        for f in &s.files {
            let _ = r.diff_file(f, 1 << 20, &c);
        }
    }
    let _ = r.log("HEAD", 0, 50, &c).map(|l| l.iter().for_each(|x| drop(r.commit_files(x, &c))));
    let _ = (r.branches(), r.stashes(), r.points(), r.deleted_branches());
    if let Ok(p) = r.save_point(PointKind::Checkpoint, "x", &t.cache, &c) {
        let _ = r.changed_since(&p, &t.cache, &c);
        let _ = r.restore(&p, None, &t.cache, &c);
    }
}

#[test]
fn files_left_out_by_a_sparse_checkout_are_not_deleted() {
    let t = TestRepo::with(&[("app/a", "1\n"), ("docs/b", "1\n"), ("c", "1\n")]);
    t.git(&["sparse-checkout", "set", "app"]);
    assert!(!t.path("docs/b").exists());
    assert!(t.names().is_empty(), "{:?}", t.names());
    let (r, c) = (t.repo(), Cancel::new());
    let p = r.save_point(PointKind::Checkpoint, "x", &t.cache, &c).unwrap();
    t.write("app/a", "2\n");
    t.write("app/new", "1\n");
    let changed: Vec<String> = r.changed_since(&p, &t.cache, &c).unwrap().iter().map(|f| f.path.to_string()).collect();
    assert_eq!(changed, ["app/a", "app/new"]);
    t.commit_files(&["app/a", "app/new"], "sparse", false).unwrap();
    assert_eq!(t.git(&["ls-tree", "-r", "--name-only", "HEAD"]), "app/a\napp/new\nc\ndocs/b");
    r.restore(&p, None, &t.cache, &c).unwrap();
    assert_eq!(t.read("app/a"), "1\n");
    assert!(!t.path("docs/b").exists() && !t.path("app/new").exists());
    assert_eq!(t.names(), ["app/a", "app/new"]);
    let files = r.status(&c).unwrap().files;
    r.discard_files(&files, &t.cache, &c).unwrap();
    assert!(t.names().is_empty());
    assert!(!t.path("docs/b").exists(), "discarding brought in files that were left out");
}

/// Git was told to look away, for example from a local password file.
#[test]
fn hidden_local_edits_survive_everything() {
    for flag in ["--assume-unchanged", "--skip-worktree"] {
        let t = TestRepo::with(&[("conf", "default\n"), ("a", "1\n")]);
        t.git(&["switch", "-qc", "other"]);
        t.write("a", "other\n");
        t.commit_all("other");
        t.git(&["switch", "-q", "main"]);
        t.git(&["update-index", flag, "conf"]);
        t.write("conf", "my password\n");
        t.write("a", "2\n");
        let (r, c) = (t.repo(), Cancel::new());
        t.commit_files(&["a"], "a", false).unwrap();
        assert_eq!(t.git(&["show", "HEAD:conf"]), "default", "{flag}: committed a hidden edit");
        t.write("a", "3\n");
        r.discard_files(&r.status(&c).unwrap().files, &t.cache, &c).unwrap();
        let b = r.branches().unwrap().into_iter().find(|b| b.name == "other").unwrap();
        let _ = r.switch(&b, Changes::Stash, &t.cache, &c, &mut |_| {});
        assert_eq!(t.read("conf"), "my password\n", "{flag}");
    }
}

#[test]
fn a_damaged_index_or_head_is_reported_and_files_stay() {
    for (file, content) in [
        ("index", &b"garbage"[..]),
        ("index", b""),
        ("HEAD", b"ref: refs/heads/nothing-here\n"),
        ("HEAD", b"0123456789012345678901234567890123456789\n"),
        ("HEAD", b""),
        ("refs/heads/main", b"garbage\n"),
        ("refs/heads/main", b""),
        ("config", b"[broken\n"),
        ("packed-refs", b"garbage\n"),
    ] {
        let t = TestRepo::with(&[("a", "1\n"), ("d/b", "1\n")]);
        t.write("a", "precious\n");
        t.write("new", "precious too\n");
        let before = t.everything();
        std::fs::write(t.path(".git").join(file), content).unwrap();
        click_everything(&t);
        assert!(t.everything() == before, "{file} {:?}", String::from_utf8_lossy(content));
    }
}

/// A disk error took the old version of a file.
#[test]
fn a_missing_object_stops_a_discard_before_anything_is_lost() {
    let t = TestRepo::with(&[("a", "1\n"), ("b", "1 b\n")]);
    let id = t.git(&["rev-parse", "HEAD:a"]);
    t.write("a", "mine\n");
    t.write("b", "mine\n");
    std::fs::remove_file(t.path(format!(".git/objects/{}/{}", &id[..2], &id[2..]))).unwrap();
    let (r, c) = (t.repo(), Cancel::new());
    let files = r.status(&c).unwrap().files;
    assert!(r.discard_files(&files, &t.cache, &c).is_err());
    assert_eq!(t.read("a"), "mine\n");
    // What it did change can be brought back.
    if t.read("b") != "mine\n" {
        let p = r.points().unwrap().remove(0);
        r.restore(&p, None, &t.cache, &c).unwrap();
    }
    assert_eq!(t.read("b"), "mine\n");
}

#[test]
fn a_lock_left_by_another_git_is_explained_and_not_removed() {
    let t = TestRepo::with(&[("a", "1\n")]);
    t.write("a", "2\n");
    let lock = t.path(".git/index.lock");
    std::fs::write(&lock, "").unwrap();
    let (r, c) = (t.repo(), Cancel::new());
    let files = r.status(&c).unwrap().files;
    assert_eq!(files.len(), 1, "looking works without the lock");
    assert_eq!(t.commit_files(&["a"], "x", false).err().unwrap().kind, Kind::Locked);
    assert_eq!(r.discard_files(&files, &t.cache, &c).unwrap_err().kind, Kind::Locked);
    assert!(lock.exists());
    assert_eq!(t.read("a"), "2\n");
    assert_eq!(t.git(&["log", "--format=%s"]), "first");
    std::fs::remove_file(&lock).unwrap();
    t.commit_files(&["a"], "x", false).unwrap();
}

#[test]
fn a_shallow_clone_works() {
    let t = TestRepo::with(&[("a", "1\n")]);
    t.write("a", "2\n");
    t.commit_all("second");
    let dir = t.root.parent().unwrap().join("shallow");
    t.git(&["clone", "-q", "--depth=1", &format!("file://{}", t.root.display()), dir.to_str().unwrap()]);
    let (r, c) = (headrail_core::Repo::open_ready(&dir).unwrap(), Cancel::new());
    let log = r.log("HEAD", 0, 10, &c).unwrap();
    assert_eq!(log.len(), 1);
    assert_eq!(r.commit_files(&log[0], &c).unwrap().len(), 1);
    std::fs::write(dir.join("a"), "3\n").unwrap();
    let p = r.save_point(PointKind::Checkpoint, "x", &t.cache, &c).unwrap();
    std::fs::write(dir.join("a"), "4\n").unwrap();
    r.restore(&p, Some(&[RepoPath::from("a")]), &t.cache, &c).unwrap();
    assert_eq!(std::fs::read(dir.join("a")).unwrap(), b"3\n");
}
