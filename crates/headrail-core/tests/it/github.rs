use crate::common::*;
use headrail_core::branch::Changes;
use headrail_core::github::{CheckState, GitHub, NewPullRequest, NewRepo, PullRequest, create_repo};
use headrail_core::{Cancel, Kind};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

/// A pretend GitHub: a fake `gh` that writes down what it was asked, and a fake
/// `ssh` that talks to bare repos in a local folder.
struct Hub {
    t: TestRepo,
    dir: PathBuf,
}

fn script(p: &PathBuf, text: &str) {
    std::fs::write(p, format!("#!/bin/sh\n{text}\n")).unwrap();
    std::fs::set_permissions(p, PermissionsExt::from_mode(0o755)).unwrap();
}

impl Hub {
    fn new() -> Self {
        let mut t = TestRepo::with(&[("a", "1\n")]);
        t.trusts = true;
        let dir = t.root.parent().unwrap().join("hub");
        std::fs::create_dir_all(dir.join("tea")).unwrap();
        t.git(&["init", "-q", "--bare", dir.join("tea/shop.git").to_str().unwrap()]);
        script(
            &dir.join("ssh"),
            &format!("for a; do last=$a; done\ncd '{}' && eval \"git ${{last#git-}}\"", dir.display()),
        );
        t.git(&["config", "core.sshCommand", dir.join("ssh").to_str().unwrap()]);
        t.git(&["remote", "add", "origin", "git@github.com:tea/shop.git"]);
        t.git(&["push", "-qu", "origin", "main"]);
        let h = Self { t, dir };
        h.gh("echo '[]'");
        h
    }
    /// What the fake `gh` does after noting its arguments and input.
    fn gh(&self, then: &str) {
        let d = self.dir.display();
        script(&self.dir.join("gh"), &format!("printf '%s\\n' \"$@\" >'{d}/args'\nenv >'{d}/env'\n{then}"));
    }
    fn args(&self) -> String {
        std::fs::read_to_string(self.dir.join("args")).unwrap()
    }
    fn on<T>(&self, f: impl FnOnce(GitHub<'_>) -> T) -> T {
        let r = self.t.repo();
        f(GitHub::of(&r).unwrap().unwrap().with_program(self.dir.join("gh")))
    }
    fn list(&self) -> headrail_core::Result<Vec<PullRequest>> {
        self.on(|g| g.pull_requests(&Cancel::new()))
    }
    /// Puts a commit on the server without the test repo knowing.
    fn commit_there(&self, reference: &str, file: &str) -> String {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().to_str().unwrap();
        let bare = self.dir.join("tea/shop.git");
        self.t.git(&["clone", "-q", bare.to_str().unwrap(), p]);
        let _ = self.t.try_git(&["-C", p, "pull", "-q", bare.to_str().unwrap(), reference]);
        std::fs::write(d.path().join(file), "new\n").unwrap();
        self.t.git(&["-C", p, "add", "-A"]);
        self.t.git(&["-C", p, "commit", "-qm", file]);
        self.t.git(&["-C", p, "push", "-q", "origin", &format!("HEAD:{reference}")]);
        self.t.git(&["-C", p, "rev-parse", "HEAD"])
    }
    fn open(&self, pr: &PullRequest) -> headrail_core::Result<()> {
        let c = Cancel::new();
        let b = self.on(|g| g.get(pr, &c, &mut |_| {}))?;
        self.t.repo().switch(&b, Changes::Bring, &self.t.cache, &c, &mut |_| {}).map(|_| ())
    }
}

const LIST: &str = r#"[
 {"number":7,"title":"Gift cards","body":"Text","author":{"login":"ann"},"headRefName":"gift","baseRefName":"main",
  "headRepository":{"name":"shop"},"headRepositoryOwner":{"login":"tea"},"isDraft":true,"updatedAt":"2026-12-22T20:52:46Z",
  "url":"https://github.com/tea/shop/pull/7","statusCheckRollup":[
   {"__typename":"CheckRun","name":"test","status":"COMPLETED","conclusion":"SUCCESS","detailsUrl":"https://x/1"},
   {"__typename":"CheckRun","name":"lint","status":"IN_PROGRESS","conclusion":"","detailsUrl":"https://x/2"},
   {"__typename":"StatusContext","context":"deploy","state":"FAILURE","targetUrl":"https://x/3"},
   {"__typename":"CheckRun","name":"docs","status":"COMPLETED","conclusion":"SKIPPED","detailsUrl":""}]},
 {"number":8,"title":"From a fork","author":{"login":"app/robot"},"headRefName":"main","baseRefName":"main",
  "headRepository":null,"headRepositoryOwner":{"login":"bob"},"url":"https://github.com/tea/shop/pull/8","statusCheckRollup":null}]"#;

#[test]
fn pull_requests_are_listed_with_their_checks() {
    let h = Hub::new();
    h.gh(&format!("cat <<'E'\n{LIST}\nE"));
    let l = h.list().unwrap();
    assert!(h.args().contains("--repo\ngithub.com/tea/shop\n"), "{}", h.args());
    let p = &l[0];
    assert_eq!((p.number, p.author.as_str(), p.draft, p.branch.as_str()), (7, "ann", true, "gift"));
    use CheckState::*;
    assert_eq!(p.checks.iter().map(|c| c.state).collect::<Vec<_>>(), [Passed, Running, Failed, Skipped]);
    assert_eq!(
        (p.state(), p.checks[2].name.as_str(), p.checks[2].url.as_str()),
        (Some(Failed), "deploy", "https://x/3")
    );
    assert_eq!((l[1].author.as_str(), &l[1].from, l[1].state()), ("robot", &None, None));
}

#[test]
fn the_files_of_a_pull_request_are_listed() {
    let h = Hub::new();
    h.gh(r#"echo '{"files":[{"path":"src/a b.ts","additions":3,"deletions":1},{"path":"pic.png"}]}'"#);
    let l = h.on(|g| g.files(7, &Cancel::new())).unwrap();
    assert_eq!(
        h.args(),
        "pr
view
--repo
github.com/tea/shop
--json
files
--
7
"
    );
    let v: Vec<_> = l.iter().map(|f| (f.path.to_string(), f.added, f.deleted)).collect();
    assert_eq!(v, [("src/a b.ts".to_owned(), 3, 1), ("pic.png".to_owned(), 0, 0)]);
    h.gh("echo nonsense");
    assert_eq!(h.on(|g| g.files(7, &Cancel::new())).unwrap_err().kind, Kind::Io);
}

#[test]
fn a_pull_request_from_the_same_repo_opens_its_branch() {
    let h = Hub::new();
    h.gh(&format!("cat <<'E'\n{LIST}\nE"));
    let tip = h.commit_there("refs/heads/gift", "gift.txt");
    h.t.write("a", "my edit\n");
    h.open(&h.list().unwrap()[0]).unwrap();
    assert_eq!(h.t.git(&["rev-parse", "HEAD"]), tip);
    assert_eq!(h.t.status().branch(), Some("gift"));
    assert_eq!(h.t.status().upstream.unwrap().name, "origin/gift");
    assert_eq!(h.t.read("a"), "my edit\n");
}

#[test]
fn a_pull_request_from_a_fork_gets_its_own_branch_and_never_loses_commits() {
    let h = Hub::new();
    h.gh(&format!("cat <<'E'\n{LIST}\nE"));
    let one = h.commit_there("refs/pull/8/head", "one");
    let pr = h.list().unwrap().remove(1);
    h.open(&pr).unwrap();
    assert_eq!((h.t.status().branch(), h.t.git(&["rev-parse", "HEAD"])), (Some("pr-8"), one));
    assert_eq!(h.open(&pr).unwrap_err().kind, Kind::Invalid, "it is open already");
    // New commits arrive.
    h.t.git(&["switch", "-q", "main"]);
    let two = h.commit_there("refs/pull/8/head", "two");
    h.open(&pr).unwrap();
    assert_eq!(h.t.git(&["rev-parse", "HEAD"]), two);
    // Own commits on top, and others there: nothing moves.
    h.t.write("mine", "x\n");
    h.t.commit_all("mine");
    let mine = h.t.git(&["rev-parse", "HEAD"]);
    h.t.git(&["switch", "-q", "main"]);
    h.commit_there("refs/pull/8/head", "three");
    assert_eq!(h.open(&pr).unwrap_err().kind, Kind::Diverged);
    assert_eq!(h.t.git(&["rev-parse", "pr-8"]), mine);
}

#[test]
fn a_new_pull_request_sends_the_branch_first() {
    let h = Hub::new();
    let c = Cancel::new();
    let new = NewPullRequest {
        title: "--web; rm -rf /".into(),
        body: "Why: `x` \"y\"\n".into(),
        base: "main".into(),
        draft: true,
    };
    let create = |n: &NewPullRequest| h.on(|g| g.create(n, &c, &mut |_| {}));
    assert_eq!(create(&new).unwrap_err().kind, Kind::Invalid, "main into main");
    h.t.git(&["switch", "-qc", "gift"]);
    h.t.write("b", "1\n");
    h.t.commit_all("gift");
    let d = h.dir.display();
    h.gh(&format!("cat >'{d}/body'\necho 'https://github.com/tea/shop/pull/9'"));
    assert_eq!(create(&new).unwrap(), "https://github.com/tea/shop/pull/9");
    assert_eq!(std::fs::read_to_string(h.dir.join("body")).unwrap(), new.body);
    let a = h.args();
    assert!(a.contains("\n--title=--web; rm -rf /\n--base=main\n--head=gift\n--body-file\n-\n--draft\n"), "{a}");
    assert_eq!(h.t.git(&["rev-parse", "origin/gift"]), h.t.git(&["rev-parse", "HEAD"]));
    assert_eq!(create(&NewPullRequest::default()).unwrap_err().kind, Kind::Invalid);
    assert_eq!(h.on(|g| g.bases()).unwrap(), ["main", "gift"]);
}

#[test]
fn problems_with_gh_are_explained_and_no_token_gets_out() {
    let h = Hub::new();
    let kind = |script: &str| {
        h.gh(script);
        h.list().unwrap_err()
    };
    assert_eq!(kind("echo 'To get started with GitHub CLI, please run:  gh auth login' >&2; exit 4").kind, Kind::Auth);
    let e = kind("echo 'HTTP 401: Bad credentials for ghp_abcDEF123456' >&2; exit 1");
    assert_eq!(e.kind, Kind::Auth);
    assert!(!e.details.contains("abcDEF"), "{}", e.details);
    assert_eq!(kind("echo 'error connecting to api.github.com' >&2; exit 1").kind, Kind::Network);
    assert_eq!(kind("echo nonsense").kind, Kind::Io);
    assert!(!std::fs::read_to_string(h.dir.join("env")).unwrap().contains("GH_DEBUG"));
    let r = h.t.repo();
    let e = GitHub::of(&r).unwrap().unwrap().with_program("/no/gh").pull_requests(&Cancel::new()).unwrap_err();
    assert!(e.kind == Kind::Unsupported && e.message.contains("gh auth login"));
    // Without GitHub there is nothing to ask.
    h.t.git(&["remote", "set-url", "origin", "https://gitlab.com/a/b"]);
    assert!(GitHub::of(&h.t.repo()).unwrap().is_none());
}

#[test]
fn asking_github_can_be_cancelled() {
    let h = Hub::new();
    h.gh("sleep 20");
    let c = Cancel::new();
    let start = std::time::Instant::now();
    std::thread::scope(|s| {
        s.spawn(|| {
            std::thread::sleep(std::time::Duration::from_millis(200));
            c.cancel();
        });
        assert_eq!(h.on(|g| g.pull_requests(&c)).unwrap_err().kind, Kind::Cancelled);
    });
    assert!(start.elapsed().as_secs() < 5);
}

/// Asks the real GitHub about a public repo. Needs a login, so not by default:
/// `cargo test -p headrail-core -- --ignored real_github`
#[test]
#[ignore]
fn real_github_answers_are_understood() {
    // The tests use an empty HOME, and gh finds its login through this.
    let t = TestRepo::with(&[("a", "1\n")]);
    t.git(&["remote", "add", "origin", "https://github.com/cli/cli"]);
    let r = t.repo();
    let l = GitHub::of(&r).unwrap().unwrap().pull_requests(&Cancel::new()).unwrap();
    assert!(!l.is_empty() && l.iter().all(|p| p.number > 0 && !p.title.is_empty() && p.url.starts_with("https://")));
    assert!(l.iter().any(|p| p.state().is_some()));
}

#[test]
fn a_repo_is_created_and_connected() {
    let h = Hub::new();
    let r = h.t.repo();
    let gh = h.dir.join("gh");
    let new = |private| NewRepo { name: "My shop".into(), about: "--public".into(), private };
    let make = |private| create_repo(&r, &new(private), Some(&gh), &Cancel::new());
    // A repo that has a server already is left alone, and gh is not asked.
    assert_eq!(make(true).unwrap_err().kind, Kind::Invalid);
    assert!(!h.dir.join("args").exists());
    h.t.git(&["remote", "remove", "origin"]);
    // GitHub says no: nothing is connected.
    h.gh("echo 'GraphQL: Name already exists on this account' >&2; exit 1");
    let e = make(true).unwrap_err();
    assert!(e.message.contains("already have a repo called"), "{e}");
    assert_eq!(h.args(), "repo\ncreate\n--private\n--description=--public\n--\nMy-shop\n");
    assert!(r.remotes().unwrap().is_empty());
    // The address follows how gh is set up.
    // The general setting says https and the one for this server ssh, as real gh does.
    h.gh("[ $1 = config ] && { [ \"$4 $5\" = '--host github.com' ] && echo ssh || echo https; } || echo https://github.com/tea/My-shop");
    assert_eq!(make(true).unwrap(), "https://github.com/tea/My-shop");
    assert_eq!(h.t.git(&["remote", "get-url", "origin"]), "git@github.com:tea/My-shop.git");
    h.t.git(&["remote", "remove", "origin"]);
    h.gh("[ $1 = config ] && echo https || echo https://github.com/tea/My-shop");
    make(false).unwrap();
    assert_eq!(h.t.git(&["remote", "get-url", "origin"]), "https://github.com/tea/My-shop.git");
}
