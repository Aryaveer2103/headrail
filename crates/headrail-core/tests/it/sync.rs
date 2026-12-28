use crate::common::*;
use headrail_core::branch::{Changes, Merged};
use headrail_core::clone::{clone, create};
use headrail_core::conflict::Side;
use headrail_core::{Cancel, Kind, Repo};
use std::path::{Path, PathBuf};

struct Server {
    _tmp: tempfile::TempDir,
    dir: PathBuf,
}

impl Server {
    fn new() -> Self {
        isolate();
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().canonicalize().unwrap();
        run(&dir, &["init", "-q", "--bare", "server.git"]);
        Self { _tmp: tmp, dir }
    }
    fn url(&self) -> String {
        self.dir.join("server.git").to_str().unwrap().to_owned()
    }
    fn clone(&self, name: &str) -> TestRepo {
        let t = TestRepo::empty();
        std::fs::remove_dir_all(&t.root).unwrap();
        clone(&self.url(), &t.root, &Cancel::new(), &mut |_| {}).unwrap_or_else(|e| panic!("{name}: {e:?}"));
        t
    }
}

fn run(d: &Path, a: &[&str]) -> String {
    let o = std::process::Command::new("git").current_dir(d).args(a).output().unwrap();
    assert!(o.status.success(), "{a:?} {}", String::from_utf8_lossy(&o.stderr));
    String::from_utf8_lossy(&o.stdout).trim_end().to_owned()
}

impl TestRepo {
    fn push(&self) -> headrail_core::Result<()> {
        self.repo().push(&Cancel::new(), &mut |_| {})
    }
    fn pull(&self) -> headrail_core::Result<Merged> {
        self.repo().pull(&self.cache, &Cancel::new(), &mut |_| {}).map(|(m, _)| m)
    }
}

/// The loop from the definition of done: clone, edit, partial commit, branch,
/// push, pull, conflict, checkpoint, restore.
#[test]
fn the_full_loop() {
    let s = Server::new();
    let a = s.clone("a");
    let c = Cancel::new();
    a.write("app.txt", "one\ntwo\nthree\n");
    a.commit_files(&["app.txt"], "start", false).unwrap();
    a.push().unwrap();
    let b = s.clone("b");
    assert_eq!(b.read("app.txt"), "one\ntwo\nthree\n");

    a.write("app.txt", "ONE\ntwo\nTHREE\n");
    a.commit_lines("app.txt", |_, l| l.eq_ignore_ascii_case("one")).unwrap();
    assert_eq!(a.names(), ["app.txt"]);
    a.repo().create_branch("topic", None, &a.cache, &c).unwrap();
    a.commit_files(&["app.txt"], "three", false).unwrap();
    a.push().unwrap();
    let up = a.status().upstream.unwrap();
    assert_eq!((up.name.as_str(), up.ahead, up.behind), ("origin/topic", 0, 0));

    b.repo().fetch(&c, &mut |_| {}).unwrap();
    b.repo().switch(&b.branch("origin/topic"), Changes::Bring, &b.cache, &c, &mut |_| {}).unwrap();
    assert_eq!(b.status().branch(), Some("topic"));
    b.write("app.txt", "ONE\ntwo\nfrom b\n");
    b.commit_files(&["app.txt"], "b", false).unwrap();
    b.push().unwrap();

    a.write("app.txt", "ONE\ntwo\nfrom a\n");
    a.commit_files(&["app.txt"], "a", false).unwrap();
    assert_eq!(a.push().unwrap_err().kind, Kind::Diverged);
    assert_eq!(a.pull().unwrap(), Merged::Conflicts);
    let p = a.checkpoint();
    a.repo().choose_side(&a.file("app.txt"), Side::Second, &a.cache, &c).unwrap();
    a.write("agent.txt", "surprise\n");
    a.restore(&p);
    assert!(a.read("app.txt").contains("<<<<<<<") && !a.path("agent.txt").exists());
    a.write("app.txt", "ONE\ntwo\nfrom both\n");
    a.repo().mark_solved(&a.file("app.txt")).unwrap();
    assert!(a.repo().continue_operation(&c, &mut |_| {}).unwrap());
    a.push().unwrap();
    assert_eq!(b.pull().unwrap(), Merged::Done);
    assert_eq!(b.read("app.txt"), "ONE\ntwo\nfrom both\n");
    assert_eq!(b.pull().unwrap(), Merged::AlreadyUpToDate);
    // Headrail's own refs never reach the server.
    assert!(!run(&s.dir.join("server.git"), &["for-each-ref"]).contains("headrail"));
}

#[test]
fn pull_keeps_local_changes_or_refuses() {
    let s = Server::new();
    let a = s.clone("a");
    a.write("f", "1\n");
    a.write("g", "1\n");
    a.commit_files(&["f", "g"], "x", false).unwrap();
    a.push().unwrap();
    let b = s.clone("b");
    a.write("f", "2\n");
    a.commit_files(&["f"], "y", false).unwrap();
    a.push().unwrap();
    b.write("f", "mine\n");
    assert_eq!(b.pull().unwrap_err().kind, Kind::WouldOverwrite);
    assert_eq!(b.read("f"), "mine\n");
    b.write("f", "1\n");
    b.write("g", "mine\n");
    assert_eq!(b.pull().unwrap(), Merged::Done);
    assert_eq!((b.read("f"), b.read("g")), ("2\n".into(), "mine\n".into()));
}

#[test]
fn pull_follows_the_rebase_setting() {
    let s = Server::new();
    let a = s.clone("a");
    a.write("f", "1\n");
    a.commit_files(&["f"], "x", false).unwrap();
    a.push().unwrap();
    let b = s.clone("b");
    a.write("f", "2\n");
    a.commit_files(&["f"], "a", false).unwrap();
    a.push().unwrap();
    b.git(&["config", "pull.rebase", "true"]);
    b.write("g", "1\n");
    b.commit_files(&["g"], "b", false).unwrap();
    assert_eq!(b.pull().unwrap(), Merged::Done);
    assert_eq!(b.git(&["log", "--format=%s"]), "b\na\nx");
}

#[test]
fn force_push_never_overwrites_unseen_work() {
    let s = Server::new();
    let a = s.clone("a");
    a.write("f", "1\n");
    a.commit_files(&["f"], "x", false).unwrap();
    a.push().unwrap();
    let b = s.clone("b");
    let c = Cancel::new();
    a.commit_files(&[], "x, amended", true).unwrap();
    assert_eq!(a.push().unwrap_err().kind, Kind::Diverged);
    let seen = a.repo().server_commit("main").unwrap().unwrap();
    b.write("f", "2\n");
    b.commit_files(&["f"], "from b", false).unwrap();
    b.push().unwrap();
    assert_eq!(a.repo().force_push(&seen, &c, &mut |_| {}).unwrap_err().kind, Kind::PushRejected);
    let server = s.dir.join("server.git");
    assert_eq!(run(&server, &["log", "-1", "--format=%s", "main"]), "from b");
    a.repo().fetch(&c, &mut |_| {}).unwrap();
    let seen = a.repo().server_commit("main").unwrap().unwrap();
    a.repo().force_push(&seen, &c, &mut |_| {}).unwrap();
    assert_eq!(run(&server, &["log", "-1", "--format=%s", "main"]), "x, amended");
}

#[test]
fn problems_with_the_server_are_explained() {
    let t = TestRepo::with(&[("a", "1\n")]);
    let c = Cancel::new();
    assert_eq!(t.push().unwrap_err().kind, Kind::RemoteNotFound);
    assert_eq!(t.pull().unwrap_err().kind, Kind::RemoteNotFound);
    t.repo().add_remote("origin", "/nowhere/at/all").unwrap();
    assert_eq!(t.repo().fetch(&c, &mut |_| {}).unwrap_err().kind, Kind::RemoteNotFound);
    t.git(&["remote", "set-url", "origin", "https://headrail.invalid/x.git"]);
    assert_eq!(t.push().unwrap_err().kind, Kind::Network);
    t.git(&["switch", "-q", "--detach"]);
    assert_eq!(t.push().unwrap_err().kind, Kind::Unsupported);
}

#[test]
fn clone_refuses_and_cleans_up() {
    let s = Server::new();
    let c = Cancel::new();
    let full = s.dir.join("full");
    std::fs::create_dir(&full).unwrap();
    std::fs::write(full.join("mine"), "x").unwrap();
    assert_eq!(clone(&s.url(), &full, &c, &mut |_| {}).unwrap_err().kind, Kind::Invalid);
    assert!(full.join("mine").exists());
    let dest = s.dir.join("a/b");
    assert!(clone("/nowhere", &dest, &c, &mut |_| {}).is_err());
    assert!(!dest.exists());
    let evil = format!("ext::sh -c touch% {}", s.dir.join("ran").display());
    assert_eq!(clone(&evil, &dest, &c, &mut |_| {}).unwrap_err().kind, Kind::Invalid);
    assert!(!s.dir.join("ran").exists());
}

#[test]
fn create_makes_a_repo_and_keeps_existing_files() {
    isolate();
    let d = tempfile::tempdir().unwrap();
    let r = create(&d.path().join("my app"), true).unwrap();
    assert_eq!(std::fs::read_to_string(r.root().join("README.md")).unwrap(), "# my app\n");
    std::fs::write(d.path().join("README.md"), "mine").unwrap();
    let r: Repo = create(d.path(), true).unwrap();
    assert_eq!(std::fs::read_to_string(r.root().join("README.md")).unwrap(), "mine");
    assert_eq!(create(d.path(), true).unwrap_err().kind, Kind::Invalid);
}

#[test]
fn knows_which_commits_are_not_sent_yet() {
    let s = Server::new();
    let a = s.clone("a");
    let c = Cancel::new();
    a.write("n", "1\n");
    a.commit_all("one");
    let new = a.git(&["rev-parse", "HEAD"]);
    let got = a.repo().unpushed("HEAD", 100, &c).unwrap();
    assert_eq!(got.into_iter().collect::<Vec<_>>(), [new.trim()]);
    a.push().unwrap();
    assert!(a.repo().unpushed("HEAD", 100, &c).unwrap().is_empty());
}
