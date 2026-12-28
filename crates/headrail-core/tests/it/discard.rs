use crate::common::*;
use headrail_core::diff::{LARGE, LineKind};
use headrail_core::{Cancel, Kind};
use std::os::unix::fs::PermissionsExt;

#[test]
fn discarding_files_can_be_undone() {
    let t = TestRepo::with(&[("mod", "1\n"), ("del", "1\n"), ("rm", "1\n"), ("other", "1\n"), ("mode", "1\n")]);
    t.write("mod", "2\n");
    t.write("other", "2\n");
    t.write("new", "n\n");
    t.write("staged new", "s\n");
    t.git(&["add", "staged new", "mod"]);
    std::fs::remove_file(t.path("del")).unwrap();
    t.git(&["rm", "-q", "rm"]);
    std::fs::set_permissions(t.path("mode"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let before = t.everything();
    let chosen: Vec<_> = t.status().files.into_iter().filter(|f| f.path.to_string() != "other").collect();
    assert_eq!(chosen.len(), 6);
    let p = t.repo().discard_files(&chosen, &t.cache, &Cancel::new()).unwrap();
    assert_eq!(t.names(), ["other"]);
    assert_eq!(t.read("mod"), "1\n");
    assert!(!t.path("new").exists() && !t.path("staged new").exists());
    t.restore(&p);
    assert_eq!(t.everything(), before);
}

#[test]
fn discarding_one_line_keeps_every_other_byte() {
    let t = TestRepo::with(&[("f", "a\nb\nc\nd\ne\nf\ng\nh\ni\nj\n")]);
    t.write("f", "a\nB\nc\nd\ne\nf\ng\nh\nI\nj\nk");
    let f = t.file("f");
    let r = t.repo();
    let d = r.diff_file(&f, LARGE, &Cancel::new()).unwrap();
    let d = d.text().unwrap();
    let pick = |i: usize| matches!((d.lines[i].kind, d.bytes(i)), (LineKind::Add, b"B") | (LineKind::Delete, b"b"));
    let p = r.discard_lines(&f, d, pick, &t.cache, &Cancel::new()).unwrap();
    assert_eq!(t.read("f"), "a\nb\nc\nd\ne\nf\ng\nh\nI\nj\nk");
    t.restore(&p);
    assert_eq!(t.read("f"), "a\nB\nc\nd\ne\nf\ng\nh\nI\nj\nk");
}

#[test]
fn a_file_that_changed_after_the_diff_is_not_touched() {
    let t = TestRepo::with(&[("f", "a\nb\n")]);
    t.write("f", "a\nX\n");
    let f = t.file("f");
    let r = t.repo();
    let d = r.diff_file(&f, LARGE, &Cancel::new()).unwrap();
    t.write("f", "a\nY\n");
    let e = r.discard_lines(&f, d.text().unwrap(), |_| true, &t.cache, &Cancel::new()).unwrap_err();
    assert_eq!(e.kind, Kind::ChangedMeanwhile);
    assert_eq!(t.read("f"), "a\nY\n");
}

#[test]
fn windows_line_endings_stay_when_git_hides_them() {
    let t = TestRepo::empty();
    t.git(&["config", "core.autocrlf", "true"]);
    t.write("f", "a\r\nb\r\nc\r\n");
    t.commit_all("x");
    t.write("f", "a\r\nX\r\nc\r\nd\r\n");
    let f = t.file("f");
    let r = t.repo();
    let d = r.diff_file(&f, LARGE, &Cancel::new()).unwrap();
    let d = d.text().unwrap();
    r.discard_lines(&f, d, |i| d.bytes(i) != b"d", &t.cache, &Cancel::new()).unwrap();
    assert_eq!(t.read("f"), "a\r\nb\r\nc\r\nd\r\n");
}

#[test]
fn folders_of_a_killed_headrail_are_cleared_later() {
    let t = TestRepo::with(&[("a", "1\n")]);
    let make = |n: &str, days: u64| {
        let d = t.path(format!(".git/{n}"));
        std::fs::create_dir(&d).unwrap();
        std::fs::write(d.join("a"), "1\n").unwrap();
        let then = std::time::SystemTime::now() - std::time::Duration::from_secs(days * 24 * 3600);
        std::fs::File::open(&d).unwrap().set_modified(then).unwrap();
        d
    };
    // The new one can belong to another Headrail that is at work.
    let (old, new) = (make("headrail-old-versions-1", 3), make("headrail-old-versions-2", 0));
    // Those of Perch, as the app was called before.
    let (old_perch, new_perch) = (make("perch-old-versions-1", 3), make("perch-old-versions-2", 0));
    t.write("a", "2\n");
    t.repo().discard_files(&t.status().files, &t.cache, &Cancel::new()).unwrap();
    assert_eq!((old.exists(), new.exists(), t.read("a").as_str()), (false, true, "1\n"));
    assert_eq!((old_perch.exists(), new_perch.exists()), (false, true));
}
