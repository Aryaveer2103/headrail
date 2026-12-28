use crate::common::*;
use headrail_core::commit::Pick;
use headrail_core::diff::{Content, LineKind, TextDiff};
use headrail_core::stash::{Brought, Stash};
use headrail_core::status::Head;
use headrail_core::{Cancel, Kind};
use std::os::unix::fs::{PermissionsExt, symlink};

const LONG: &str = "1\n2\n3\n4\n5\n6\n7\n8\n9\n10\n11\n12\n";

fn go() -> Cancel {
    Cancel::new()
}

impl TestRepo {
    fn text_diff(&self, p: &str) -> TextDiff {
        match self.repo().diff_file(&self.file(p), 1 << 20, &go()).unwrap().content {
            Content::Text(d) => d,
            _ => panic!("no text in {p}"),
        }
    }
    fn aside(&self, names: &[&str], title: &str) -> headrail_core::Result<headrail_core::snapshot::Point> {
        let files: Vec<_> = names.iter().map(|n| self.file(n)).collect();
        let picks: Vec<Pick<'_>> = files.iter().map(|file| Pick { file, lines: None }).collect();
        self.repo().stash_some(&picks, title, &self.cache, &go())
    }
    /// Puts the changed lines aside that contain `word`.
    fn aside_lines(&self, p: &str, word: &str) -> headrail_core::Result<headrail_core::snapshot::Point> {
        let (f, d) = (self.file(p), self.text_diff(p));
        let on: Vec<bool> = (0..d.lines.len())
            .map(|i| d.lines[i].kind != LineKind::Context && String::from_utf8_lossy(d.bytes(i)).contains(word))
            .collect();
        self.repo().stash_some(&[Pick { file: &f, lines: Some((&d, &on)) }], "", &self.cache, &go())
    }
    fn stashes(&self) -> Vec<Stash> {
        self.repo().stashes().unwrap()
    }
    fn back(&self, keep: bool) -> headrail_core::Result<Brought> {
        self.repo().bring_back(&self.stashes()[0], keep, &self.cache, &go())
    }
}

#[test]
fn chosen_files_go_aside_and_come_back() {
    let t = TestRepo::with(&[("a", "1\n"), ("b", "1\n"), ("gone", "1\n"), ("dir/run.sh", "x\n")]);
    t.write("a", "2\n");
    t.write("b", "2\n");
    t.write("new/file", "n\n");
    t.write("other new", "o\n");
    std::fs::remove_file(t.path("gone")).unwrap();
    // Like chmod +x, for any umask. A stash knows no more than "executable".
    let mode = std::fs::metadata(t.path("dir/run.sh")).unwrap().permissions().mode();
    std::fs::set_permissions(t.path("dir/run.sh"), PermissionsExt::from_mode(mode | (mode & 0o444) >> 2)).unwrap();
    symlink("a", t.path("link")).unwrap();
    t.git(&["add", "b"]);
    let before = t.everything();
    let index = t.git(&["ls-files", "-s"]);
    t.aside(&["a", "new/file", "gone", "dir/run.sh", "link"], "  Try this\nlater ").unwrap();
    assert_eq!(t.names(), ["b", "other new"]);
    assert_eq!((t.read("a"), t.read("gone"), t.read("b")), ("1\n".into(), "1\n".into(), "2\n".into()));
    assert!(!t.path("new").exists());
    assert_eq!(t.git(&["ls-files", "-s"]), index, "what is staged stays");

    let s = t.stashes();
    assert_eq!((s.len(), s[0].title.as_str(), s[0].branch.as_deref()), (1, "Try this later", Some("main")));
    // Looking inside changes nothing.
    let r = t.repo();
    let inside = r.stash_files(&s[0], &go()).unwrap();
    let names: Vec<String> = inside.iter().map(|f| f.file.path.to_string()).collect();
    assert_eq!(names, ["a", "dir/run.sh", "gone", "link", "new/file"]);
    let counts = r.stash_counts(&inside, &go()).unwrap();
    for f in &inside {
        let Content::Text(d) = r.stash_diff(f, 1 << 20, &go()).unwrap().content else { continue };
        assert_eq!(counts.get(&f.file.path), Some(&(d.added(), d.deleted())), "{}", f.file.path);
    }
    assert!(counts.len() >= 4, "{counts:?}");
    for f in &inside {
        r.stash_diff(f, 1 << 20, &go()).unwrap();
    }
    assert_eq!(t.names(), ["b", "other new"]);
    // Git itself understands what we made.
    let shown = t.git(&["stash", "show", "--include-untracked", "--name-only", "stash@{0}"]);
    assert!(shown.contains("new/file") && shown.contains("dir/run.sh"), "{shown}");

    let Brought::Done(_) = t.back(false).unwrap() else { panic!("conflict") };
    assert_eq!(t.everything(), before);
    assert_eq!(t.git(&["ls-files", "-s"]), index);
    assert!(t.stashes().is_empty());
}

#[test]
fn git_can_bring_back_what_headrail_put_aside() {
    let t = TestRepo::with(&[("a", "1\n"), ("b", "1\n")]);
    t.write("a", "2\n");
    t.write("b", "2\n");
    t.write("n", "n\n");
    t.aside(&["a", "n"], "x").unwrap();
    t.git(&["stash", "pop"]);
    assert_eq!((t.read("a"), t.read("b"), t.read("n")), ("2\n".into(), "2\n".into(), "n\n".into()));
}

#[test]
fn chosen_lines_go_aside_and_come_back_next_to_the_others() {
    let t = TestRepo::with(&[("a", LONG)]);
    let work = LONG.replace("2\n3\n", "2 mine\n3\n").replace("11\n", "11 later\n");
    t.write("a", &work);
    t.aside_lines("a", "11").unwrap();
    assert_eq!(t.read("a"), work.replace("11 later", "11"));
    // The file still has changes. `git stash pop` would refuse here.
    let Brought::Done(_) = t.back(false).unwrap() else { panic!("conflict") };
    assert_eq!(t.read("a"), work);
    assert!(t.stashes().is_empty());
}

#[test]
fn undo_returns_the_files_and_the_stash() {
    let t = TestRepo::with(&[("a", "1\n"), ("b", "1\n")]);
    t.write("a", "2\n");
    t.write("n", "n\n");
    t.aside(&["a", "n"], "keep me").unwrap();
    t.write("b", "mine\n");
    let (files, s) = (t.everything(), t.stashes());
    let Brought::Done(p) = t.back(false).unwrap() else { panic!("conflict") };
    assert!(t.stashes().is_empty());
    t.repo().undo_bring_back(&s[0], &p, &t.cache, &go()).unwrap();
    assert_eq!(t.everything(), files);
    assert_eq!(t.stashes()[0].commit, s[0].commit);
    assert_eq!((t.stashes()[0].title.as_str(), t.stashes()[0].branch.as_deref()), ("keep me", Some("main")));
}

#[test]
fn a_stash_works_on_another_branch_and_can_stay() {
    let t = TestRepo::with(&[("a", LONG)]);
    t.write("a", LONG.replace("11\n", "11 mine\n"));
    t.write("n", "n\n");
    t.repo().stash("for later", &t.cache, &go()).unwrap();
    assert_eq!(t.stashes()[0].title, "for later");
    t.git(&["switch", "-qc", "other"]);
    t.write("a", LONG.replace("1\n2\n", "one\n2\n"));
    t.commit_all("other work");
    let Brought::Done(_) = t.back(true).unwrap() else { panic!("conflict") };
    assert_eq!(t.read("a"), LONG.replace("1\n2\n", "one\n2\n").replace("11\n", "11 mine\n"));
    assert_eq!(t.stashes().len(), 1);
    assert_eq!(t.status().head, Head::Branch("other".into()));
    // Once more: everything is there already.
    let Brought::Done(_) = t.back(false).unwrap() else { panic!("conflict") };
    assert_eq!(t.names(), ["a", "n"]);
    assert!(t.stashes().is_empty());
}

#[test]
fn what_does_not_fit_changes_nothing() {
    let t = TestRepo::with(&[("a", "1\n"), ("b", "1\n")]);
    t.write("a", "stashed\n");
    t.write("b", "stashed\n");
    t.write("n", "stashed\n");
    t.aside(&["a", "b", "n"], "").unwrap();
    // My own change in the same place, and a new file with the same name.
    t.write("a", "mine\n");
    t.write("n", "mine\n");
    let files = t.everything();
    let e = t.back(false).unwrap_err();
    assert_eq!(e.kind, Kind::WouldOverwrite);
    assert!(e.message.contains("\u{201c}a\u{201d}") && e.message.contains("\u{201c}n\u{201d}"), "{e}");
    assert_eq!(t.everything(), files);
    assert_eq!(t.stashes().len(), 1);
    // An ignored file is somebody's file too.
    std::fs::remove_file(t.path("n")).unwrap();
    t.write("a", "1\n");
    t.write(".git/info/exclude", "n\n");
    t.write("n", "ignored\n");
    let files = t.everything();
    assert_eq!(t.back(false).unwrap_err().kind, Kind::WouldOverwrite);
    assert_eq!(t.everything(), files);
}

#[test]
fn a_conflict_with_a_commit_can_be_settled() {
    let t = TestRepo::with(&[("a", "1\n"), ("b", "1\n")]);
    t.write("a", "stashed\n");
    t.aside(&["a"], "").unwrap();
    t.write("a", "committed\n");
    t.commit_all("same place");
    let Brought::Conflicts(p) = t.back(false).unwrap() else { panic!("no conflict") };
    assert_eq!(t.status().conflicts(), 1);
    assert_eq!(t.stashes().len(), 1, "the stash stays until it is settled");
    assert_eq!(p.meta.branch.as_deref(), Some("main"));
}

#[test]
fn line_endings_and_filters_come_back_the_same() {
    let t = TestRepo::empty();
    t.git(&["config", "core.autocrlf", "true"]);
    t.write("a", LONG.replace('\n', "\r\n"));
    t.write("b", "1\r\n");
    t.commit_all("first");
    t.write("a", LONG.replace("11\n", "11 mine\n").replace("1\n2\n", "one\n2\n").replace('\n', "\r\n"));
    t.write("new", "n\r\n");
    let files = t.everything();
    t.aside(&["new"], "").unwrap();
    t.aside_lines("a", "11").unwrap();
    assert!(t.read("a").starts_with("one\r\n2\r\n") && !t.read("a").contains("mine"));
    t.back(false).unwrap();
    t.back(false).unwrap();
    assert_eq!(t.everything(), files);
}

#[test]
fn odd_names_go_aside_and_come_back() {
    use std::os::unix::ffi::OsStrExt;
    let t = TestRepo::with(&[("-dash", "1\n"), (":(top)x", "1\n"), ("sp ace\n\"q\"", "1\n")]);
    for p in ["-dash", ":(top)x", "sp ace\n\"q\"", "*new*", "--name"] {
        t.write(p, "2\n");
    }
    t.write(std::ffi::OsStr::from_bytes(b"bad\xff"), "2\n");
    let files = t.everything();
    let all = t.status().files;
    let picks: Vec<Pick<'_>> = all.iter().map(|file| Pick { file, lines: None }).collect();
    t.repo().stash_some(&picks, "", &t.cache, &go()).unwrap();
    assert!(t.names().is_empty());
    t.back(false).unwrap();
    assert_eq!(t.everything(), files);
}

#[test]
fn what_cannot_be_put_aside_is_said_first() {
    let t = TestRepo::empty();
    t.write("a", "1\n");
    assert_eq!(t.aside(&["a"], "").unwrap_err().kind, Kind::Unsupported);
    t.commit_all("first");
    t.write("new", "1\n2\n");
    let e = t.aside_lines("new", "2").unwrap_err();
    assert!(e.message.contains("as a whole"), "{e}");
    assert_eq!(t.repo().stash_some(&[], "", &t.cache, &go()).unwrap_err().kind, Kind::Invalid);
    assert_eq!(t.names(), ["new"]);
    assert!(t.stashes().is_empty());
    let c = go();
    c.cancel();
    let f = t.file("new");
    let e = t.repo().stash_some(&[Pick { file: &f, lines: None }], "", &t.cache, &c).unwrap_err();
    assert_eq!(e.kind, Kind::Cancelled);
    assert_eq!(t.names(), ["new"]);
}

#[test]
#[ignore = "started by a_crash_never_loses_what_was_put_aside"]
fn crash_helper() {
    let Some(dir) = std::env::var_os("HEADRAIL_TEST_REPO") else { return };
    let headrail_core::repo::Opened::Ready(r) = headrail_core::Repo::open(std::path::Path::new(&dir), None).unwrap()
    else {
        panic!()
    };
    let cache = Default::default();
    if std::env::var_os("HEADRAIL_TEST_BACK").is_some() {
        r.bring_back(&r.stashes().unwrap()[0], false, &cache, &go()).unwrap();
    } else {
        let all = r.status(&go()).unwrap().files;
        let picks: Vec<Pick<'_>> = all.iter().map(|file| Pick { file, lines: None }).collect();
        r.stash_some(&picks, "", &cache, &go()).unwrap();
    }
}

#[test]
#[cfg_attr(not(debug_assertions), ignore = "release builds cannot be told to crash")]
fn a_crash_never_loses_what_was_put_aside() {
    let run = |t: &TestRepo, after: usize, back: bool| {
        let mut c = std::process::Command::new(std::env::current_exe().unwrap());
        c.args(["--ignored", "--exact", "stash::crash_helper", "--test-threads=1"])
            .env("HEADRAIL_TEST_REPO", &t.root)
            .env("HEADRAIL_TEST_CRASH_AFTER", after.to_string());
        if back {
            c.env("HEADRAIL_TEST_BACK", "1");
        }
        c.output().unwrap().status.success()
    };
    for back in [false, true] {
        let mut crashes = 0;
        for after in 1..12 {
            let t = TestRepo::with(&[("a", "1\n"), ("b", "1\n"), ("c", "1\n")]);
            for p in ["a", "b", "new", "new2"] {
                t.write(p, "mine\n");
            }
            std::fs::remove_file(t.path("c")).unwrap();
            let files = t.everything();
            if back {
                t.aside(&["a", "b", "c", "new", "new2"], "").unwrap();
            }
            let done = run(&t, after, back);
            if !done {
                crashes += 1;
                // Every change is in the stash, whatever the files look like.
                let s = t.stashes();
                assert_eq!(s.len(), 1, "after {after}");
                assert_eq!(t.repo().stash_files(&s[0], &go()).unwrap().len(), 5);
                let p = t.repo().points().unwrap().remove(0);
                t.restore(&p);
                if !back {
                    assert_eq!(t.everything(), files);
                } else {
                    let Brought::Done(_) = t.back(false).unwrap() else { panic!("conflict") };
                    assert_eq!(t.everything(), files);
                }
            } else {
                assert_eq!(t.names().is_empty(), !back);
            }
        }
        // One for each file, and one after the stash is stored.
        assert_eq!(crashes, if back { 5 } else { 6 });
    }
}

#[test]
fn a_deleted_stash_comes_back_as_a_stash() {
    let t = TestRepo::with(&[("a", "1\n")]);
    t.write("a", "2\n");
    t.write("n", "n\n");
    t.aside(&["a", "n"], "my idea").unwrap();
    let (r, s) = (t.repo(), t.stashes());
    r.drop_stash(&s[0]).unwrap();
    assert!(t.stashes().is_empty());
    r.bring_back_branch(&r.deleted_branches().unwrap()[0]).unwrap();
    assert_eq!((t.stashes()[0].title.as_str(), &t.stashes()[0].commit), ("my idea", &s[0].commit));
    assert!(r.deleted_branches().unwrap().is_empty());
    assert_eq!(t.git(&["branch", "--format=%(refname:short)"]), "main");
}
