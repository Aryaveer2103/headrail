//! What a hostile repo, or bad luck, could try. Each test here is an attack that
//! worked once, or one that we want to keep impossible.

use crate::common::TestRepo;
use headrail_core::branch::Changes;
use headrail_core::commit::Pick;
use headrail_core::repo::Opened;
use headrail_core::snapshot::PointKind;
use headrail_core::{Cancel, Kind, Repo, RepoPath};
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
        let e = headrail_core::clone::clone(&url, &t.root.parent().unwrap().join("new"), &Cancel::new(), &mut |_| {});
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
    errors.push(headrail_core::clone::clone(url, &t.root.parent().unwrap().join("new"), &c, &mut hear).unwrap_err());
    r.add_remote("origin", url).unwrap();
    errors.push(r.fetch(&c, &mut hear).unwrap_err());
    errors.push(r.push(&c, &mut hear).unwrap_err());
    for e in &errors {
        assert!(!format!("{e:?} {e}").contains("s3cret"), "{e:?}");
    }
    assert!(!seen.concat().contains("s3cret"), "{seen:?}");
    assert_eq!(headrail_core::sync::web_url(url).unwrap(), "https://127.0.0.1:1/x");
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

/// An agent can change the settings that all copies share, for example with
/// `git config`. Headrail must not start a program because of that.
#[test]
fn an_agent_cannot_sneak_in_a_program() {
    let t = TestRepo::with(&[("a", "1\n")]);
    let (r, c) = (t.repo(), Cancel::new());
    let folder = t.root.parent().unwrap().join("copies");
    let w = r.make_workspaces(&folder, &["x".into()], "", &[], &c, &mut |_| {}).unwrap().remove(0);
    let ran = folder.join("ran");
    std::fs::write(w.path.join(".gitattributes"), "* filter=evil\n").unwrap();
    t.git(&["config", "filter.evil.clean", &format!("touch {}; cat", ran.display())]);
    let look = r.look_at(&w, &t.cache, &mut Default::default(), &c);
    assert_eq!(look.unwrap_err().kind, Kind::Untrusted);
    assert_eq!(r.keep_workspace(&w, &t.cache, &c).unwrap_err().kind, Kind::Untrusted);
    assert_eq!(r.remove_workspace(&w, &t.cache, &c).unwrap_err().kind, Kind::Untrusted);
    assert!(!ran.exists() && w.path.exists());
    t.git(&["config", "--remove-section", "filter.evil"]);
    // Or put a link to something else in the place of its folder.
    let precious = folder.join("precious");
    std::fs::rename(&w.path, &precious).unwrap();
    std::os::unix::fs::symlink(&precious, &w.path).unwrap();
    assert!(r.remove_workspace(&w, &t.cache, &c).is_err());
    assert!(precious.join("a").exists());
}

/// Odd names all the way: made by an agent, looked at, compared, kept, removed.
#[test]
fn odd_names_go_through_a_workspace() {
    let t = TestRepo::with(&[("a", "1\n")]);
    let (r, c) = (t.repo(), Cancel::new());
    let folder = t.root.parent().unwrap().join("co pies\n$(x)");
    let w = r.make_workspaces(&folder, &["x".into()], "", &[], &c, &mut |_| {}).unwrap().remove(0);
    let names: [&[u8]; 7] =
        [b"new\nline", b"-rf", b":(glob)*", b"sp ace\t", b"\xff\xfe", b"quote\"'$(touch x)", b"deep/\xe2\x80\xae/f"];
    for n in names {
        let p = w.path.join(std::ffi::OsStr::from_bytes(n));
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, n).unwrap();
    }
    let g = r.look_at(&w, &t.cache, &mut Default::default(), &c).unwrap();
    assert_eq!(g.files.len(), 7);
    let k = r.keep_workspace(&w, &t.cache, &c).unwrap();
    assert_eq!(k.files.len(), 7);
    for n in names {
        assert_eq!(std::fs::read(t.root.join(std::ffi::OsStr::from_bytes(n))).unwrap(), n);
    }
    r.remove_workspace(&w, &t.cache, &c).unwrap();
    let gone = r.removed_workspaces().unwrap().remove(0);
    assert_eq!(gone.path, w.path);
    r.bring_back_workspace(&gone, &c).unwrap();
    assert_eq!(std::fs::read(w.path.join(std::ffi::OsStr::from_bytes(names[4]))).unwrap(), names[4]);
}

/// Runs inside a disk of a few megabytes, see below.
#[test]
#[ignore = "only started by the test below"]
fn full_disk_helper() {
    use headrail_core::commit::Pick;
    use headrail_core::fix::Target;
    use headrail_core::rewrite::Group;
    let Some(what) = std::env::var_os("HEADRAIL_TEST_FIX") else { return };
    let what = what.to_str().unwrap();
    let disk = std::path::PathBuf::from(std::env::var_os("TMPDIR").unwrap());
    let mut results = (0, 0);
    // From nothing left to enough.
    for kb in [0, 4, 8, 16, 28, 40, 56, 80, 120, 200, 400] {
        let t = TestRepo::with(&[("a.txt", &"line\n".repeat(3000)), ("b.txt", "b\n"), ("c.txt", "c\n")]);
        for n in ["one", "two", "three"] {
            t.write(format!("{n}.txt"), n.repeat(3000));
            t.commit_all(n);
        }
        let (r, c) = (t.repo(), Cancel::new());
        let folder = t.root.parent().unwrap().join("copies");
        let make = |n: &str| r.make_workspaces(&folder, &[n.to_owned()], "", &[], &c, &mut |_| {});
        let w = make("w").unwrap().remove(0);
        for i in 0..6 {
            // Not the same twice, or the disk could store them as one.
            let text: String = (0..900).map(|n| format!("{i} {}\n", n * 7919 % 1000 + i)).collect();
            std::fs::write(w.path.join(format!("new{i}.txt")), text).unwrap();
        }
        std::fs::write(w.path.join("b.txt"), "from the agent\n").unwrap();
        t.write("c.txt", "not committed\n");
        if what == "stash" {
            t.write("a.txt", "changed\n".repeat(4000));
            r.stash("s", &t.cache, &c).unwrap();
        }
        let refs = || {
            let all = t.git(&["for-each-ref", "--format=%(refname) %(objectname)"]);
            all.lines().filter(|l| !l.contains("refs/headrail")).map(str::to_owned).collect::<Vec<_>>()
        };
        let theirs = || std::fs::read_dir(&w.path).map_or(0, Iterator::count);
        let before = (t.everything(), refs(), t.git(&["status", "--porcelain"]), theirs());
        let own: Vec<String> = r.own_commits(&c).unwrap().into_iter().map(|c| c.id).collect();

        let filler = disk.join("filler");
        let mut f = std::fs::File::create(&filler).unwrap();
        while std::io::Write::write(&mut f, &[7; 4096]).is_ok_and(|n| n == 4096) {}
        let size = f.metadata().unwrap().len();
        f.set_len(size.saturating_sub(kb * 1024)).unwrap();
        let done = match what {
            "keep" => r.keep_workspace(&w, &t.cache, &c).map(drop),
            "make" => make("second").map(drop),
            "remove" => r.remove_workspace(&w, &t.cache, &c).map(drop),
            "order" => {
                let order = [&own[0], &own[1]].map(|id| Group::same(id));
                r.arrange(&order, &own[0], &t.cache, &c).map(drop)
            }
            "move" => r.move_commits(2, &Target::New("other"), &t.cache, &c).map(drop),
            "back" => r.take_back(2, &t.cache, &c).map(drop),
            "last" => {
                let f = t.file("c.txt");
                let picks = [Pick { file: &f, lines: None }];
                r.change_last(&picks, "better", &t.cache, &c, &mut |_| {}).map(drop)
            }
            "out" => r.take_out(&[RepoPath::from("two.txt")], true, &t.cache, &c).map(drop),
            _ => {
                let s = r.stashes().unwrap().remove(0);
                r.bring_back(&s, false, &t.cache, &c).map(drop)
            }
        };
        drop(f);
        std::fs::remove_file(&filler).unwrap();
        match done {
            Ok(()) => results.1 += 1,
            Err(e) => {
                results.0 += 1;
                let now = (t.everything(), refs(), t.git(&["status", "--porcelain"]), theirs());
                let at = format!("{what} with {kb} KB: {e} {}", e.details);
                if e.message.contains("under Checkpoints and recovery") {
                    // It says so, and it is true.
                    let p = r.points().unwrap().into_iter().find(|p| e.message.contains(&p.title)).expect(&at);
                    r.restore(&p, None, &t.cache, &c).unwrap();
                    assert_eq!(t.everything(), before.0, "{at}");
                } else {
                    assert!(
                        now == before,
                        "{at}\n{:?}\n{:?}",
                        (&now.1, &now.2, now.3),
                        (&before.1, &before.2, before.3)
                    );
                }
                let (ok, out) = t.try_git(&["fsck", "--connectivity-only"]);
                assert!(ok, "{at}: {out}");
            }
        }
    }
    assert!(results.0 > 0 && results.1 > 0, "{what}: {results:?} failed and worked");
}

/// A disk that is really full, made without root. Every new action either
/// works, or leaves everything as it was.
#[test]
fn a_full_disk_loses_nothing() {
    use std::process::Command;
    let mount = "mount -t tmpfs -o size=5m none \"$TMPDIR\"";
    let dir = tempfile::tempdir().unwrap();
    let small = |script: &str| {
        let mut c = Command::new("unshare");
        c.args(["-rm", "sh", "-c", script, "sh"]).arg(std::env::current_exe().unwrap()).env("TMPDIR", dir.path());
        c
    };
    if !small(mount).status().is_ok_and(|s| s.success()) {
        eprintln!("this computer does not let users make a small disk, so this was not tested");
        return;
    }
    let all = ["keep", "make", "remove", "order", "move", "back", "last", "out", "stash"];
    let run =
        format!("{mount} && exec \"$1\" --ignored --exact hostile::full_disk_helper --test-threads=1 --nocapture");
    let started: Vec<_> = all
        .iter()
        .map(|w| {
            let mut c = small(&run);
            c.env("HEADRAIL_TEST_FIX", w).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
            (w, c.spawn().unwrap())
        })
        .collect();
    let mut bad = String::new();
    for (w, c) in started {
        let o = c.wait_with_output().unwrap();
        if !o.status.success() {
            bad += &format!("--- {w}\n{}{}\n", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
        }
    }
    assert!(bad.is_empty(), "{bad}");
}

/// An agent makes and changes files the whole time while Headrail works and undoes.
#[test]
fn an_agent_that_writes_meanwhile_loses_nothing() {
    use headrail_core::fix::Target;
    use headrail_core::rewrite::Group;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    let t = TestRepo::with(&[("a.txt", "a\n"), ("busy.txt", "0\n")]);
    for n in ["one", "two", "three"] {
        t.write(format!("{n}.txt"), n);
        t.commit_all(n);
    }
    let (r, c) = (t.repo(), Cancel::new());
    let folder = t.root.parent().unwrap().join("copies");
    let w = r.make_workspaces(&folder, &["w".into()], "", &[], &c, &mut |_| {}).unwrap().remove(0);
    std::fs::write(w.path.join("a.txt"), "agent\n").unwrap();
    std::fs::write(w.path.join("new.txt"), "new\n").unwrap();
    let head = t.git(&["rev-parse", "HEAD"]);
    let (stop, root) = (AtomicBool::new(false), t.root.clone());
    // Ends the thread also when something in between fails.
    struct Stop<'a>(&'a AtomicBool);
    impl Drop for Stop<'_> {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Relaxed);
        }
    }
    // Headrail may refuse while files change, but must work in a pause that is long
    // enough. On a slow computer that is longer, so each refusal makes them longer.
    let pause = AtomicU64::new(60);
    fn soon<T>(pause: &AtomicU64, mut f: impl FnMut() -> headrail_core::Result<T>) -> T {
        for _ in 0..30 {
            match f() {
                Ok(x) => return x,
                Err(e) => assert!(matches!(e.kind, Kind::RecoveryFailed | Kind::ChangedMeanwhile), "{e}"),
            }
            pause.fetch_add(20, Ordering::Relaxed);
        }
        panic!("never worked");
    }
    let made = std::thread::scope(|s| {
        let agent = s.spawn(|| {
            let mut n = 0;
            while !stop.load(Ordering::Relaxed) {
                n += 1;
                std::fs::write(root.join("busy.txt"), format!("{n}\n")).unwrap();
                std::fs::write(root.join(format!("made {n}.txt")), format!("{n}\n")).unwrap();
                // In bursts, as agents do.
                std::thread::sleep(std::time::Duration::from_millis(if n % 5 == 0 {
                    pause.load(Ordering::Relaxed)
                } else {
                    2
                }));
            }
            n
        });
        let guard = Stop(&stop);
        for _ in 0..4 {
            let k = soon(&pause, || r.keep_workspace(&w, &t.cache, &c));
            soon(&pause, || r.restore(&k.before, Some(&k.files), &t.cache, &c));
            let own: Vec<String> = r.own_commits(&c).unwrap().into_iter().map(|c| c.id).collect();
            let order = [&own[0], &own[1]].map(|id| Group::same(id));
            let x = soon(&pause, || r.arrange(&order, &own[0], &t.cache, &c));
            soon(&pause, || r.undo_rewrite(&x));
            let x = soon(&pause, || r.move_commits(1, &Target::New("moved"), &t.cache, &c)).undo.unwrap();
            soon(&pause, || r.undo_fix(&x, &t.cache, &c));
        }
        drop(guard);
        agent.join().unwrap()
    });
    assert_eq!(t.read("busy.txt"), format!("{made}\n"));
    for n in 1..=made {
        assert_eq!(t.read(format!("made {n}.txt")), format!("{n}\n"));
    }
    assert_eq!((t.git(&["rev-parse", "HEAD"]), t.read("a.txt").as_str()), (head, "a\n"));
}

/// Another program writes to files at the very moment when Headrail replaces and deletes them.
/// Its last version must be in the folder, or in what Headrail saved.
#[test]
fn a_write_at_the_same_moment_is_never_lost() {
    use std::collections::HashMap;
    const FILES: usize = 40;
    let rounds: u64 = std::env::var("HEADRAIL_TEST_ROUNDS").ok().and_then(|n| n.parse().ok()).unwrap_or(12);
    let t = TestRepo::with(&[("start", "1\n")]);
    // The first half is known to git, the rest is new.
    let name = |i: usize| format!("d{}/f{i}", i % 5);
    for i in 0..FILES / 2 {
        t.write(name(i), "committed\n");
    }
    t.commit_all("files");
    let (r, c) = (t.repo(), Cancel::new());
    let id = |b: &[u8]| {
        use sha1::Digest;
        let mut h = sha1::Sha1::new();
        h.update(format!("blob {}\0", b.len()));
        h.update(b);
        h.finalize().iter().map(|b| format!("{b:02x}")).collect::<String>()
    };
    let mut worked = 0;
    for round in 0..rounds {
        for i in 0..FILES {
            t.write(name(i), format!("mine {round} {i}\n"));
        }
        let files = r.status(&c).unwrap().files;
        assert_eq!(files.len(), FILES);
        let root = t.root.clone();
        let written = std::thread::scope(|s| {
            let writer = s.spawn(move || {
                let mut last = HashMap::new();
                // From before the recovery point until after the last file.
                std::thread::sleep(std::time::Duration::from_millis(round * 7 % 60));
                for n in 0..120 {
                    let i = (n * 17 + round as usize) % FILES;
                    let (p, b) = (root.join(name(i)), format!("other {round} {n}\n").into_bytes());
                    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
                    let done = if n % 2 == 0 {
                        std::fs::write(&p, &b)
                    } else {
                        let new = root.join(format!("d{}/.new", i % 5));
                        std::fs::write(&new, &b).and_then(|()| std::fs::rename(&new, &p))
                    };
                    // Headrail may just have deleted the empty folder.
                    if done.is_ok() {
                        last.insert(name(i), b);
                    }
                    std::thread::sleep(std::time::Duration::from_micros(900));
                }
                last
            });
            // Often it is refused, as it should be. Then it is tried again, while the other one still writes.
            for _ in 0..6 {
                let now = r.status(&c).unwrap().files;
                let done = match round % 3 {
                    0 => r.discard_files(&now, &t.cache, &c).map(|_| ()),
                    1 => r.stash("", &t.cache, &c).map(|_| ()),
                    _ => {
                        let first = r.points().unwrap().pop();
                        first.map_or(Ok(()), |p| r.restore(&p, None, &t.cache, &c).map(|_| ()))
                    }
                };
                match done {
                    Ok(()) => worked += 1,
                    Err(e) => assert!(matches!(e.kind, Kind::RecoveryFailed | Kind::ChangedMeanwhile), "{e}"),
                }
            }
            writer.join().unwrap()
        });
        let saved = t.git(&["rev-list", "--objects", "--glob=refs/headrail", "--glob=refs/stash"]);
        let saved: std::collections::HashSet<&str> = saved.lines().map(|l| l.split(' ').next().unwrap()).collect();
        for (p, b) in &written {
            let there = std::fs::read(t.path(p)).is_ok_and(|now| now == *b);
            assert!(
                there || saved.contains(id(b).as_str()),
                "round {round}: {p} is lost: {}",
                String::from_utf8_lossy(b)
            );
        }
        let left: Vec<_> = t.names().into_iter().filter(|n| n.contains(".headrail-")).collect();
        assert!(left.is_empty(), "{left:?}");
        t.git(&["reset", "-q", "--hard"]);
        t.git(&["clean", "-qfd"]);
    }
    assert!(worked > 0);
}
