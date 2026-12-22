//! What a hostile repo, or bad luck, could try. Each test here is an attack that
//! worked once, or one that we want to keep impossible.

use crate::common::TestRepo;
use perch_core::branch::Changes;
use perch_core::commit::Pick;
use perch_core::repo::Opened;
use perch_core::snapshot::PointKind;
use perch_core::{Cancel, Kind, Repo, RepoPath};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, PermissionsExt};

/// Newer git also reads hooks from the settings, where `core.hooksPath` has no say.
#[test]
fn hooks_in_the_settings_do_not_run_by_themselves() {
    let t = TestRepo::with(&[("a", "1\n")]);
    let ran = t.root.parent().unwrap().join("ran");
    let hook = |scope: &str| {
        for event in ["reference-transaction", "post-index-change", "post-checkout", "pre-auto-gc"] {
            t.git(&["config", scope, &format!("hook.my-{event}.command"), &format!("touch {}; true", ran.display())]);
            t.git(&["config", scope, "--add", &format!("hook.my-{event}.event"), event]);
        }
        let _ = std::fs::remove_file(&ran);
    };
    let use_it = |r: &Repo| {
        t.write("a", "2\n");
        let c = Cancel::new();
        let p = r.save_point(PointKind::Checkpoint, "x", &t.cache, &c).unwrap();
        t.write("a", "3\n");
        r.restore(&p, None, &t.cache, &c).unwrap();
        r.discard_files(&r.status(&c).unwrap().files, &t.cache, &c).unwrap();
        r.delete_point(&p).unwrap();
    };
    // Set by the repo: ask first.
    hook("--local");
    let Opened::NeedsTrust(ask) = Repo::open(&t.root, None).unwrap() else { panic!("nobody was asked") };
    assert!(!ran.exists(), "a hook ran while opening");
    // After a yes they still only run where git runs them for the user's own actions.
    let Opened::Ready(r) = Repo::open(&t.root, Some(&ask.fingerprint())).unwrap() else { panic!() };
    use_it(&r);
    assert!(!ran.exists(), "a hook ran during bookkeeping");
}

/// A downloaded repo could claim that its files are the user's home folder.
#[test]
fn a_repo_cannot_claim_another_folder() {
    let t = TestRepo::with(&[("a", "1\n")]);
    // As if it was unpacked in a folder below the home folder.
    let home = t.root.parent().unwrap();
    std::fs::write(home.join("diary"), "dear diary").unwrap();
    t.git(&["config", "core.worktree", home.to_str().unwrap()]);
    let e = Repo::open(&t.root, None).unwrap_err();
    assert_eq!(e.kind, Kind::Unsupported);
    assert!(e.message.contains("another folder"), "{}", e.message);
    // Also when that folder is a repo of its own.
    assert!(std::process::Command::new("git").args(["init", "-q"]).current_dir(home).status().unwrap().success());
    assert_eq!(Repo::open(&t.root, None).unwrap_err().kind, Kind::Unsupported);
}

/// Submodules use the same setting in a good way.
#[test]
fn a_submodule_can_be_opened_on_its_own() {
    let inner = TestRepo::with(&[("a", "1\n")]);
    let t = TestRepo::with(&[("b", "1\n")]);
    t.git(&["submodule", "--quiet", "add", inner.root.to_str().unwrap(), "sub"]);
    let r = Repo::open_ready(&t.path("sub")).unwrap();
    assert_eq!(r.root(), t.path("sub"));
}

/// A file that only its owner may read must not come back readable for everyone.
#[test]
fn private_files_stay_private() {
    let t = TestRepo::with(&[("a", "1\n")]);
    let set = |p: &str, m: u32| std::fs::set_permissions(t.path(p), std::fs::Permissions::from_mode(m)).unwrap();
    let mode = |p: &str| t.path(p).metadata().unwrap().mode() & 0o777;
    t.write("key", "secret\n");
    set("key", 0o600);
    t.write("tool", "#!/bin/sh\n");
    set("tool", 0o700);
    set("a", 0o600);
    let (r, c) = (t.repo(), Cancel::new());
    let p = r.save_point(PointKind::Checkpoint, "x", &t.cache, &c).unwrap();
    for f in ["a", "key", "tool"] {
        std::fs::remove_file(t.path(f)).unwrap();
    }
    r.restore(&p, None, &t.cache, &c).unwrap();
    assert_eq!((mode("a"), mode("key"), mode("tool")), (0o600, 0o600, 0o700));
}

/// Taking a merge back would forget that it was one.
#[test]
fn a_merge_is_not_taken_back_by_halves() {
    let t = TestRepo::with(&[("a", "1\n")]);
    t.git(&["switch", "-qc", "other"]);
    t.write("b", "1\n");
    t.commit_all("b");
    t.git(&["switch", "-q", "main"]);
    t.write("c", "1\n");
    t.commit_all("c");
    t.git(&["merge", "-q", "--no-edit", "other"]);
    let head = t.git(&["rev-parse", "HEAD"]);
    let e = t.repo().undo_last_commit(&t.cache, &Cancel::new()).unwrap_err();
    assert_eq!(e.kind, Kind::Unsupported);
    assert!(e.message.contains("merge"), "{}", e.message);
    assert_eq!(t.git(&["rev-parse", "HEAD"]), head);
}

/// Names that a shell, git or a pattern would read as something else.
const NAMES: [&[u8]; 14] = [
    b"$(touch ran)",
    b"`touch ran`",
    b";touch ran;",
    b"|touch ran",
    b"--help",
    b"-rf",
    b":(exclude)*",
    b":!x",
    b"*",
    b"a\nb",
    b"\"quoted\" 'and' \\",
    b"\x01\x1b[31m",
    b"\xff\xfe",
    b"HEAD",
];

#[test]
fn no_file_name_is_ever_read_as_something_else() {
    let t = TestRepo::with(&[("other", "1\n")]);
    let name = |n: &[u8]| std::path::PathBuf::from(std::ffi::OsStr::from_bytes(n));
    let c = Cancel::new();
    for n in NAMES {
        t.write(name(n), "one\ntwo\n");
    }
    t.commit_all("names");
    let clean = t.everything();
    for n in NAMES {
        let p = RepoPath::new(n);
        t.write(name(n), "ONE\ntwo\nthree\n");
        t.write("other", "2\n");
        let r = t.repo();
        let files = r.status(&c).unwrap().files;
        assert_eq!(files.len(), 2, "{p}: {files:?}");
        let f = files.iter().find(|f| f.path == p).unwrap();
        // One line of it, the rest later.
        let d = r.diff_file(f, 1 << 20, &c).unwrap();
        let d = d.text().unwrap();
        let on: Vec<bool> = (0..d.lines.len()).map(|i| d.bytes(i) == b"three").collect();
        let pick = Pick { file: f, lines: Some((d, &on)) };
        r.commit(&[pick], "part", false, &t.cache, &c, &mut |_| {}).unwrap();
        let at_head = r.blob_at("HEAD", &p, 1 << 20).unwrap();
        assert_eq!(String::from_utf8_lossy(&at_head), "one\ntwo\nthree\n", "{p}");
        let log = r.log("HEAD", 0, 1, &c).unwrap();
        let files = r.commit_files(&log[0], &c).unwrap();
        assert_eq!(files.len(), 1, "{p}");
        assert!(r.commit_diff(&log[0], &files[0], 1 << 20, &c).unwrap().text().is_some(), "{p}");

        let point = r.save_point(PointKind::Checkpoint, "x", &t.cache, &c).unwrap();
        std::fs::remove_file(t.path(name(n))).unwrap();
        assert_eq!(r.changed_since(&point, &t.cache, &c).unwrap().len(), 1, "{p}");
        r.restore(&point, Some(std::slice::from_ref(&p)), &t.cache, &c).unwrap();
        assert_eq!(std::fs::read(t.path(name(n))).unwrap(), b"ONE\ntwo\nthree\n", "{p}");
        let files = r.status(&c).unwrap().files;
        let f: Vec<_> = files.into_iter().filter(|f| f.path == p).collect();
        r.discard_files(&f, &t.cache, &c).unwrap();
        assert_eq!(std::fs::read(t.path(name(n))).unwrap(), b"one\ntwo\nthree\n", "{p}");
        // Nothing else moved.
        assert_eq!(t.read("other"), "2\n");
        t.write("other", "1\n");
        t.write(name(n), "one\ntwo\n");
        t.commit_all("back");
        assert!(t.everything() == clean, "{p} touched another file");
    }
}

/// Reading a pipe waits for ever, and a device is not a file.
#[test]
fn pipes_and_sockets_do_not_hang_anything() {
    let t = TestRepo::with(&[("a", "1\n"), ("b", "1\n")]);
    std::fs::remove_file(t.path("a")).unwrap();
    for p in ["a", "new-pipe"] {
        assert!(std::process::Command::new("mkfifo").arg(t.path(p)).status().unwrap().success());
    }
    let _socket = std::os::unix::net::UnixListener::bind(t.path("socket")).unwrap();
    t.write("b", "2\n");
    let (send, done) = std::sync::mpsc::channel();
    std::thread::scope(|s| {
        s.spawn(|| {
            let (r, c) = (t.repo(), Cancel::new());
            for f in r.status(&c).unwrap().files {
                let _ = r.diff_file(&f, 1 << 20, &c);
            }
            let p = r.save_point(PointKind::Checkpoint, "x", &t.cache, &c).unwrap();
            r.changed_since(&p, &t.cache, &c).unwrap();
            let b: Vec<_> = r.status(&c).unwrap().files.into_iter().filter(|f| f.path == RepoPath::from("b")).collect();
            r.discard_files(&b, &t.cache, &c).unwrap();
            send.send(()).unwrap();
        });
        if done.recv_timeout(std::time::Duration::from_secs(20)).is_err() {
            // The thread would keep this test waiting for ever.
            eprintln!("something waits for a pipe");
            std::process::abort();
        }
    });
    assert_eq!(t.read("b"), "1\n");
}

/// Git refuses to make such branches, but a repo can arrive with them.
#[test]
fn branches_named_like_options_do_nothing_bad() {
    let t = TestRepo::with(&[("a", "1\n")]);
    let c = Cancel::new();
    let head = t.git(&["rev-parse", "HEAD"]);
    t.write("a", "precious\n");
    for name in ["--discard-changes", "-f", "--detach", "--orphan=x"] {
        t.git(&["update-ref", &format!("refs/heads/{name}"), &head]);
        let r = t.repo();
        let b = r.branches().unwrap().into_iter().find(|b| b.name == name).unwrap();
        assert!(r.switch(&b, Changes::Bring, &t.cache, &c, &mut |_| {}).is_err());
        let _ = r.merge(&b, &t.cache, &c, &mut |_| {});
        r.rename_branch(name, "fine").unwrap();
        assert_eq!(t.git(&["branch", "--show-current"]), "main", "{name}");
        let b = r.branches().unwrap().into_iter().find(|b| b.name == "fine").unwrap();
        r.delete_branch(&b).unwrap();
        assert_eq!(t.read("a"), "precious\n", "{name}");
        assert_eq!(t.git(&["rev-parse", "HEAD"]), head, "{name}");
        assert!(t.git(&["rev-parse", "main"]) == head, "{name}");
    }
}

#[test]
fn a_server_named_like_an_option_runs_nothing() {
    let t = TestRepo::with(&[("a", "1\n")]);
    let ran = t.root.parent().unwrap().join("ran");
    let evil = format!("--upload-pack=touch {}", ran.display());
    t.git(&["config", &format!("remote.{evil}.url"), "."]);
    t.git(&["config", "branch.main.remote", &evil]);
    t.git(&["config", "branch.main.merge", "refs/heads/main"]);
    if let Ok(Opened::Ready(r)) = Repo::open(&t.root, None) {
        let c = Cancel::new();
        let _ = r.fetch(&c, &mut |_| {});
        let _ = r.pull(&t.cache, &c, &mut |_| {});
        let _ = r.push(&c, &mut |_| {});
    }
    for url in
        [format!("ext::sh -c touch% {}", ran.display()), format!("ssh://-oProxyCommand=touch {}/x", ran.display())]
    {
        let e = perch_core::clone::clone(&url, &t.root.parent().unwrap().join("new"), &Cancel::new(), &mut |_| {});
        assert_eq!(e.unwrap_err().kind, Kind::Invalid, "{url}");
    }
    assert!(!ran.exists());
}

/// Many people have a token in the address of their server.
#[test]
fn a_login_in_the_address_is_never_shown() {
    let t = TestRepo::with(&[("a", "1\n")]);
    // Nothing listens on this port of this computer.
    let url = "http://me:s3cret-token@127.0.0.1:1/x.git";
    let (r, c) = (t.repo(), Cancel::new());
    let mut seen = Vec::new();
    let mut hear = |l: &str| seen.push(l.to_owned());
    let mut errors = Vec::new();
    errors.push(perch_core::clone::clone(url, &t.root.parent().unwrap().join("new"), &c, &mut hear).unwrap_err());
    r.add_remote("origin", url).unwrap();
    errors.push(r.fetch(&c, &mut hear).unwrap_err());
    errors.push(r.push(&c, &mut hear).unwrap_err());
    for e in &errors {
        assert!(!format!("{e:?} {e}").contains("s3cret"), "{e:?}");
    }
    assert!(!seen.concat().contains("s3cret"), "{seen:?}");
    assert_eq!(perch_core::sync::web_url(url).unwrap(), "https://127.0.0.1:1/x");
    assert!(!t.root.parent().unwrap().join("new").exists());
}

/// The folder can go away while it is open, for example an unplugged disk.
#[test]
fn a_repo_that_disappears_gives_errors_and_is_not_made_again() {
    let t = TestRepo::with(&[("a", "1\n")]);
    t.write("a", "2\n");
    let (r, c) = (t.repo(), Cancel::new());
    let files = r.status(&c).unwrap().files;
    let p = r.save_point(PointKind::Checkpoint, "x", &t.cache, &c).unwrap();
    std::fs::remove_dir_all(&t.root).unwrap();
    assert!(r.status(&c).is_err());
    assert!(r.diff_file(&files[0], 1 << 20, &c).is_err());
    assert!(r.discard_files(&files, &t.cache, &c).is_err());
    assert!(r.restore(&p, None, &t.cache, &c).is_err());
    assert!(r.save_point(PointKind::Checkpoint, "y", &t.cache, &c).is_err());
    assert!(!t.root.exists());
}
