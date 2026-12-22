use crate::common::*;
use perch_core::commit::Pick;
use perch_core::diff::{LARGE, LineKind};
use perch_core::{Cancel, Kind};
use std::os::unix::fs::PermissionsExt;

impl TestRepo {
    /// Commits whole files.
    pub fn commit_files(
        &self,
        names: &[&str],
        message: &str,
        amend: bool,
    ) -> perch_core::Result<perch_core::commit::Committed> {
        let s = self.status();
        let picks: Vec<_> = s
            .files
            .iter()
            .filter(|f| names.contains(&f.path.to_string().as_str()))
            .map(|file| Pick { file, lines: None })
            .collect();
        assert_eq!(picks.len(), names.len(), "{:?}", s.files);
        self.repo().commit(
            &picks,
            message,
            amend,
            &self.cache,
            &Cancel::new(),
            &mut |_| {},
        )
    }
    /// Commits the lines of one file for which `want` is true.
    pub fn commit_lines(
        &self,
        name: &str,
        want: impl Fn(LineKind, &str) -> bool,
    ) -> perch_core::Result<perch_core::commit::Committed> {
        let f = self.file(name);
        let r = self.repo();
        let d = r.diff_file(&f, LARGE, &Cancel::new()).unwrap();
        let d = d.text().unwrap();
        let on: Vec<bool> = (0..d.lines.len())
            .map(|i| {
                d.lines[i].kind != LineKind::Context
                    && want(d.lines[i].kind, &String::from_utf8_lossy(d.bytes(i)))
            })
            .collect();
        r.commit(
            &[Pick {
                file: &f,
                lines: Some((d, &on)),
            }],
            "part",
            false,
            &self.cache,
            &Cancel::new(),
            &mut |_| {},
        )
    }
    pub fn hook(&self, name: &str, script: &str) {
        let p = format!(".git/hooks/{name}");
        self.write(&p, format!("#!/bin/sh\n{script}\n"));
        std::fs::set_permissions(self.path(p), std::fs::Permissions::from_mode(0o755)).unwrap();
    }
}

#[test]
fn only_picked_files_are_committed() {
    let t = TestRepo::with(&[("a", "1\n"), ("b", "1\n"), ("gone", "1\n"), ("swap", "1\n")]);
    t.write("a", "2\n");
    t.write("b", "2\n");
    t.write("new", "n\n");
    std::fs::remove_file(t.path("gone")).unwrap();
    std::fs::remove_file(t.path("swap")).unwrap();
    t.write("swap/inner", "1\n");
    let before = t.everything();
    t.commit_files(
        &["a", "gone", "new", "swap", "swap/inner"],
        "  picked\n\nbody\n\n",
        false,
    )
    .unwrap();
    assert_eq!(t.everything(), before);
    assert_eq!(t.names(), ["b"]);
    assert_eq!(
        t.git(&["log", "-1", "--format=%B"]),
        "picked\n\nbody\n".trim_end()
    );
    assert_eq!(
        t.git(&["ls-tree", "-r", "--name-only", "HEAD"]),
        "a\nb\nnew\nswap/inner"
    );
    assert_eq!(
        t.git(&["status", "--porcelain"]),
        "M b".to_owned().replacen("M", " M", 1)
    );
}

#[test]
fn single_lines_are_committed_and_the_rest_stays_byte_for_byte() {
    let t = TestRepo::with(&[("f", "one\n=\ntwo\n=\nthree\n"), ("other", "x\n")]);
    t.write("f", b"one\r\n=\nTWO\nnew caf\xe9\n=\nthree");
    t.write("other", "y\n");
    let before = t.everything();
    t.commit_lines("f", |k, s| {
        matches!((k, s), (LineKind::Delete, "two") | (LineKind::Add, "TWO"))
    })
    .unwrap();
    assert_eq!(t.everything(), before);
    assert_eq!(t.git(&["show", "HEAD:f"]), "one\n=\nTWO\n=\nthree");
    assert_eq!(t.git(&["show", "HEAD:other"]), "x");
    assert_eq!(t.names(), ["f", "other"]);
}

/// When neighbouring lines changed together, a partial choice keeps the old
/// lines first and the new ones after them, like `git add --patch`.
#[test]
fn choosing_inside_one_block_keeps_the_order_of_the_diff() {
    let t = TestRepo::with(&[("f", "one\ntwo\nthree\n")]);
    t.write("f", "ONE\nTWO\nTHREE\n");
    t.commit_lines("f", |_, s| s.eq_ignore_ascii_case("two"))
        .unwrap();
    assert_eq!(t.git(&["show", "HEAD:f"]), "one\nthree\nTWO");
}

/// Edits of the same size in the same clock tick are easy to miss.
#[test]
fn very_fast_edits_are_always_committed() {
    let t = TestRepo::with(&[("a", "00\n"), ("b", "x\n")]);
    for i in 1..25 {
        let text = format!("{i:02}\n");
        t.write("a", &text);
        t.commit_files(&["a"], "x", false).unwrap();
        assert_eq!(t.git(&["show", "HEAD:a"]), text.trim_end());
    }
}

#[test]
fn part_of_a_new_and_of_a_deleted_file() {
    let t = TestRepo::with(&[("old", "a\nb\nc\n")]);
    t.write("new.sh", "1\n2\n3\n");
    std::fs::set_permissions(t.path("new.sh"), std::fs::Permissions::from_mode(0o755)).unwrap();
    t.commit_lines("new.sh", |_, s| s != "2").unwrap();
    assert_eq!(t.git(&["show", "HEAD:new.sh"]), "1\n3");
    assert!(t.git(&["ls-tree", "HEAD", "new.sh"]).starts_with("100755"));
    std::fs::remove_file(t.path("old")).unwrap();
    t.commit_lines("old", |_, s| s == "b").unwrap();
    assert_eq!(t.git(&["show", "HEAD:old"]), "a\nc");
    assert!(!t.path("old").exists());
}

#[test]
fn part_of_a_file_with_hidden_windows_line_endings() {
    let t = TestRepo::empty();
    t.git(&["config", "core.autocrlf", "true"]);
    t.write("f", "a\r\nb\r\n");
    t.commit_all("x");
    t.write("f", "a\r\nb\r\nc\r\nd\r\n");
    let before = t.everything();
    t.commit_lines("f", |_, s| s == "c").unwrap();
    assert_eq!(t.everything(), before);
    assert_eq!(t.git(&["cat-file", "-p", "HEAD:f"]), "a\nb\nc");
}

#[test]
fn things_staged_elsewhere_stay_staged_and_out_of_the_commit() {
    let t = TestRepo::with(&[("a", "1\n"), ("s", "1\n"), ("d", "1\n")]);
    t.write("s", "staged\n");
    t.write("n", "staged new\n");
    t.git(&["add", "s", "n"]);
    t.git(&["rm", "-q", "d"]);
    t.write("a", "2\n");
    let c = t.commit_files(&["a"], "only a", false).unwrap();
    assert!(c.recovery.is_none());
    assert_eq!(t.git(&["show", "--name-only", "--format=", "HEAD"]), "a");
    assert_eq!(
        t.git(&["diff", "--cached", "--name-status"]),
        "D\td\nA\tn\nM\ts"
    );
}

#[test]
fn staged_content_that_exists_nowhere_else_is_saved_first() {
    let t = TestRepo::with(&[("a", "1\n")]);
    t.write("a", "only in the index\n");
    t.git(&["add", "a"]);
    t.write("a", "3\n");
    let c = t.commit_files(&["a"], "x", false).unwrap();
    let i = c.recovery.unwrap().meta.index.unwrap();
    assert_eq!(t.git(&["show", &format!("{i}:0/a")]), "only in the index");
}

#[test]
fn a_hook_that_says_no_leaves_everything_as_it_was() {
    let t = TestRepo::with(&[("a", "1\n"), ("b", "1\n")]);
    t.hook("pre-commit", "echo 'lint: bad a'; exit 1");
    t.write("a", "2\n");
    t.write("b", "2\n");
    t.git(&["add", "b"]);
    let (files, index) = (t.everything(), t.git(&["ls-files", "-s"]));
    let e = t.commit_files(&["a"], "x", false).err().unwrap();
    assert_eq!(e.kind, Kind::HookFailed);
    assert!(e.details.contains("lint: bad a"));
    assert_eq!((t.everything(), t.git(&["ls-files", "-s"])), (files, index));
    assert_eq!(t.git(&["rev-list", "--count", "HEAD"]), "1");
}

#[test]
fn a_hook_that_formats_and_stages_works() {
    let t = TestRepo::with(&[("a", "1\n")]);
    t.hook("pre-commit", "echo formatted > a; git add a");
    t.write("a", "messy\n");
    t.commit_files(&["a"], "x", false).unwrap();
    assert_eq!(t.git(&["show", "HEAD:a"]), "formatted");
    assert_eq!(t.git(&["status", "--porcelain"]), "");
}

#[test]
fn cancelling_during_a_hook_commits_nothing() {
    let t = TestRepo::with(&[("a", "1\n")]);
    t.hook("pre-commit", "sleep 20");
    t.write("a", "2\n");
    let index = t.git(&["ls-files", "-s"]);
    let c = Cancel::new();
    let c2 = c.clone();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(400));
        c2.cancel();
    });
    let f = t.file("a");
    let e = t
        .repo()
        .commit(
            &[Pick {
                file: &f,
                lines: None,
            }],
            "x",
            false,
            &t.cache,
            &c,
            &mut |_| {},
        )
        .err()
        .unwrap();
    assert_eq!(e.kind, Kind::Cancelled);
    assert_eq!(t.git(&["ls-files", "-s"]), index);
    assert_eq!(t.git(&["rev-list", "--count", "HEAD"]), "1");
    assert_eq!(t.read("a"), "2\n");
}

#[test]
fn amend_and_undo() {
    let t = TestRepo::empty();
    t.write("a", "1\n");
    t.write("b", "1\n");
    t.commit_files(&["a"], "first", false).unwrap();
    t.commit_files(&["b"], "first, better", true).unwrap();
    assert_eq!(t.git(&["log", "--format=%s"]), "first, better");
    t.commit_files(&[], "only the words", true).unwrap();
    t.write("a", "2\n");
    t.commit_files(&["a"], "second\n\nwhy", false).unwrap();
    let (m, _) = t.repo().undo_last_commit(&t.cache, &Cancel::new()).unwrap();
    assert_eq!(m, "second\n\nwhy");
    assert_eq!((t.names(), t.read("a")), (vec!["a".into()], "2\n".into()));
    t.repo().undo_last_commit(&t.cache, &Cancel::new()).unwrap();
    assert_eq!(t.names(), ["a", "b"]);
    assert!(t.repo().head().unwrap().is_none());
    t.commit_files(&["a", "b"], "again", false).unwrap();
    assert!(t.names().is_empty());
}

#[test]
fn mistakes_are_explained() {
    let t = TestRepo::with(&[("a", "1\n")]);
    t.write("a", "2\n");
    assert_eq!(
        t.commit_files(&["a"], " \n", false).err().unwrap().kind,
        Kind::Invalid
    );
    assert_eq!(
        t.commit_files(&[], "x", false).err().unwrap().kind,
        Kind::Invalid
    );
    assert_eq!(
        t.commit_lines("a", |_, _| false).err().unwrap().kind,
        Kind::Invalid
    );
    t.git(&["config", "user.useConfigOnly", "true"]);
    t.git(&["config", "user.name", ""]);
    assert_eq!(
        t.commit_files(&["a"], "x", false).err().unwrap().kind,
        Kind::IdentityMissing
    );
    t.repo()
        .set_identity("Me", "me@example.com", false)
        .unwrap();
    t.commit_files(&["a"], "-m x\n# not a comment", false)
        .unwrap();
    assert_eq!(
        t.git(&["log", "-1", "--format=%an %B"]),
        "Me -m x\n# not a comment"
    );
}

#[test]
fn a_file_edited_after_the_diff_commits_what_was_shown() {
    let t = TestRepo::with(&[("a", "1\n2\n")]);
    t.write("a", "1\nshown\nalso\n");
    let f = t.file("a");
    let r = t.repo();
    let d = r.diff_file(&f, LARGE, &Cancel::new()).unwrap();
    let d = d.text().unwrap();
    let on: Vec<bool> = (0..d.lines.len()).map(|i| d.bytes(i) != b"also").collect();
    t.write("a", "1\nsneaky\n");
    r.commit(
        &[Pick {
            file: &f,
            lines: Some((d, &on)),
        }],
        "x",
        false,
        &t.cache,
        &Cancel::new(),
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(t.git(&["show", "HEAD:a"]), "1\nshown");
    assert_eq!(t.read("a"), "1\nsneaky\n");
}

#[test]
fn a_crash_while_committing_loses_nothing() {
    for after in 1..=2 {
        let t = TestRepo::with(&[("a", "1\n"), ("b", "1\n")]);
        t.write("a", "2\n");
        t.write("b", "2\n");
        t.write("new", "n\n");
        let before = t.everything();
        let o = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "commit::crash_child",
                "--exact",
                "--ignored",
                "--test-threads=1",
            ])
            .env("PERCH_TEST_CRASH_AFTER", after.to_string())
            .env("PERCH_TEST_REPO", &t.root)
            .output()
            .unwrap();
        assert!(!o.status.success());
        assert_eq!(t.everything(), before);
        let committed = t.git(&["rev-list", "--count", "HEAD"]) == "2";
        assert_eq!(committed, after == 2);
        // Nothing in the index would undo the commit.
        let staged = t.git(&["diff", "--cached", "--name-only"]);
        assert_eq!(staged, if committed { "" } else { "a\nnew" });
        if !committed {
            t.commit_files(&["a", "new"], "again", false).unwrap();
        }
        assert_eq!(t.names(), ["b"]);
        assert_eq!(t.git(&["fsck"]), "");
    }
}

#[test]
#[ignore = "only started by a_crash_while_committing_loses_nothing"]
fn crash_child() {
    let Some(root) = std::env::var_os("PERCH_TEST_REPO") else {
        return;
    };
    let r = perch_core::Repo::open_ready(root.as_ref()).unwrap();
    let s = r.status(&Cancel::new()).unwrap();
    let picks: Vec<_> = s
        .files
        .iter()
        .filter(|f| f.path.as_bytes() != b"b")
        .map(|file| Pick { file, lines: None })
        .collect();
    let _ = r.commit(
        &picks,
        "x",
        false,
        &Default::default(),
        &Cancel::new(),
        &mut |_| {},
    );
}

#[test]
fn hooks_can_use_patterns() {
    let t = TestRepo::with(&[("a.js", "1\n")]);
    t.hook("pre-commit", "echo 3 > a.js; git add '*.js'");
    t.write("a.js", "2\n");
    t.commit_files(&["a.js"], "x", false).unwrap();
    assert_eq!(t.git(&["show", "HEAD:a.js"]), "3");
}
