//! `headrail checkpoint` must never get in an agent's way, whatever is wrong.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

struct Home(PathBuf);

impl Home {
    fn new(name: &str) -> Self {
        let d = std::env::temp_dir().join(format!("headrail-command-{name}-{}", std::process::id()));
        std::fs::create_dir_all(d.join("repo")).unwrap();
        std::fs::create_dir_all(d.join("config/headrail")).unwrap();
        let h = Self(d.canonicalize().unwrap());
        std::fs::write(h.0.join(".gitconfig"), "[user]\n name = T\n email = t@example.com\n").unwrap();
        h.git(&["init", "-q"]);
        std::fs::write(h.repo().join("a.txt"), "1\n").unwrap();
        h.git(&["add", "-A"]);
        h.git(&["commit", "-qm", "first"]);
        h
    }
    fn repo(&self) -> PathBuf {
        self.0.join("repo")
    }
    fn at(&self, program: &str, dir: &Path) -> Command {
        let mut c = Command::new(program);
        c.current_dir(dir).env_clear().env("HOME", &self.0).env("PATH", std::env::var_os("PATH").unwrap());
        c.env("XDG_CONFIG_HOME", self.0.join("config")).env("XDG_STATE_HOME", self.0.join("state"));
        c.env("GIT_CONFIG_NOSYSTEM", "1");
        c
    }
    fn git(&self, args: &[&str]) -> String {
        let o = self.at("git", &self.repo()).args(args).output().unwrap();
        assert!(o.status.success(), "{o:?}");
        String::from_utf8(o.stdout).unwrap()
    }
    /// Runs it and checks that the agent notices nothing.
    fn run(&self, dir: &Path, args: &[&str]) {
        let start = Instant::now();
        let mut child = self
            .at(env!("CARGO_BIN_EXE_headrail"), dir)
            .arg("checkpoint")
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        // The agent never closes its end.
        let open = child.stdin.take();
        let o = child.wait_with_output().unwrap();
        drop(open);
        assert!(o.status.success() && o.stdout.is_empty() && o.stderr.is_empty(), "{o:?}");
        assert!(start.elapsed() < Duration::from_secs(9));
    }
    fn points(&self) -> usize {
        self.git(&["for-each-ref", "refs/headrail/checkpoint"]).lines().count()
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn odd_calls_do_no_harm() {
    let h = Home::new("odd");
    h.run(&h.0, &["--agent", "claude"]);
    h.run(&h.repo(), &["--agent", "claude", "--only-chosen"]);
    assert_eq!(h.points(), 0);
    h.run(&h.repo(), &["--agent"]);
    assert_eq!(h.points(), 1);
    // Damaged settings are left for the app to deal with.
    let f = h.0.join("config/headrail/settings.json");
    std::fs::write(&f, "{").unwrap();
    std::fs::write(h.repo().join("a.txt"), "2\n").unwrap();
    h.run(&h.repo(), &["--agent", "claude"]);
    assert_eq!(h.points(), 2);
    assert_eq!(std::fs::read_to_string(&f).unwrap(), "{");
}

/// A repo whose settings start programs gets nothing until the user agrees.
#[test]
fn a_repo_that_is_not_trusted_runs_nothing() {
    let h = Home::new("trust");
    let ran = h.0.join("ran");
    h.git(&["config", "filter.x.clean", &format!("touch {}; cat", ran.display())]);
    std::fs::write(h.repo().join(".gitattributes"), "* filter=x\n").unwrap();
    h.run(&h.repo(), &["--agent", "claude"]);
    assert_eq!(h.points(), 0);
    assert!(!ran.exists());
}

#[test]
fn a_failure_is_remembered_for_the_app_and_then_forgotten() {
    let h = Home::new("fail");
    let objects = h.repo().join(".git/objects");
    std::fs::write(h.repo().join("a.txt"), "2\n").unwrap();
    std::fs::set_permissions(&objects, PermissionsExt::from_mode(0o555)).unwrap();
    // Root may write everywhere.
    let root = std::fs::write(objects.join("x"), "").is_ok();
    h.run(&h.repo(), &["--agent", "claude"]);
    std::fs::set_permissions(&objects, PermissionsExt::from_mode(0o755)).unwrap();
    let notes = || std::fs::read_dir(h.0.join("state/headrail/automatic")).map_or(0, |d| d.count());
    if !root {
        assert_eq!((h.points(), notes()), (0, 1));
    }
    h.run(&h.repo(), &["--agent", "claude"]);
    assert_eq!((h.points(), notes()), (1, 0));
}

/// Until 0.1.0-alpha the app was called Perch. Its settings count as long as
/// there are no new ones, and nobody changes them.
#[test]
fn the_settings_of_perch_count_at_first() {
    let h = Home::new("old");
    let common = h.repo().join(".git");
    let old = h.0.join("config/perch/settings.json");
    std::fs::create_dir_all(old.parent().unwrap()).unwrap();
    let text = format!("{{\"agent_checkpoints\": [{:?}]}}", common.display().to_string());
    std::fs::write(&old, &text).unwrap();
    h.run(&h.repo(), &["--agent", "codex", "--only-chosen"]);
    assert_eq!(h.points(), 1);
    assert_eq!(std::fs::read_to_string(&old).unwrap(), text);
    assert!(!h.0.join("config/headrail/settings.json").exists());
    // As soon as there are new settings, only those count.
    std::fs::write(h.0.join("config/headrail/settings.json"), "{}").unwrap();
    std::fs::write(h.repo().join("a.txt"), "2\n").unwrap();
    h.run(&h.repo(), &["--agent", "codex", "--only-chosen"]);
    assert_eq!(h.points(), 1);
}
