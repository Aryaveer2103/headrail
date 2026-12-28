//! Runs the installed git program.
//!
//! Arguments are always passed directly, never through a shell. There are two
//! modes, because opening a repo must not run code that lives in it:
//!
//! * [`Mode::Quiet`] is for reading and for Headrail's own bookkeeping. Hooks,
//!   fsmonitor, external diffs and the pager are off, and git takes no optional
//!   locks.
//! * [`Mode::User`] is for actions the user asked for. Hooks run where git
//!   normally runs them.
//! * [`Mode::Plain`] is for other programs, which is only `gh` so far.

use crate::error::{Error, Kind, Result};
use std::ffi::{OsStr, OsString};
use std::io::{ErrorKind, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// Lets another thread stop a running action.
#[derive(Clone, Default, Debug)]
pub struct Cancel(Arc<AtomicBool>);

impl Cancel {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }
    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
    /// True for copies of the same `Cancel`.
    pub fn is_same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
    pub fn check(&self) -> Result<()> {
        if self.is_cancelled() { Err(Error::cancelled()) } else { Ok(()) }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Quiet,
    User,
    Plain,
}

#[derive(Debug)]
pub struct Output {
    pub code: i32,
    pub stdout: Vec<u8>,
    pub stderr: String,
}

impl Output {
    pub fn ok(&self) -> bool {
        self.code == 0
    }
    /// Standard output as text, without the last line break.
    pub fn text(&self) -> String {
        let s = String::from_utf8_lossy(&self.stdout);
        s.strip_suffix('\n').unwrap_or(&s).to_owned()
    }
}

/// The most output we hold in memory from one command.
pub const MAX_OUTPUT: usize = 256 * 1024 * 1024;

/// A git command for one folder.
#[derive(Clone, Debug)]
pub struct Git {
    dir: PathBuf,
    program: OsString,
}

impl Git {
    pub fn at(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into(), program: OsString::from("git") }
    }

    /// Another program that is run with the same care.
    pub fn program_at(program: impl Into<OsString>, dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into(), program: program.into() }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn quiet<S: AsRef<OsStr>>(&self, args: impl IntoIterator<Item = S>) -> Run<'_> {
        self.run(Mode::Quiet, args)
    }

    pub fn user<S: AsRef<OsStr>>(&self, args: impl IntoIterator<Item = S>) -> Run<'_> {
        self.run(Mode::User, args)
    }

    /// For a program that is not git.
    pub fn plain<S: AsRef<OsStr>>(&self, args: impl IntoIterator<Item = S>) -> Run<'_> {
        self.run(Mode::Plain, args)
    }

    fn run<S: AsRef<OsStr>>(&self, mode: Mode, args: impl IntoIterator<Item = S>) -> Run<'_> {
        Run {
            git: self,
            mode,
            args: args.into_iter().map(|a| a.as_ref().to_owned()).collect(),
            envs: Vec::new(),
            stdin: Vec::new(),
            cancel: None,
            limit: MAX_OUTPUT,
            // Hooks and helpers inherit this, and it breaks patterns that they
            // use themselves. So it is only for our own commands.
            literal: mode == Mode::Quiet,
        }
    }
}

pub type OnLine<'a> = &'a mut (dyn FnMut(&str) + Send);
type Sink<'a> = &'a mut (dyn FnMut(&[u8]) -> bool + Send);

/// One git command, ready to start.
#[derive(Clone)]
pub struct Run<'g> {
    git: &'g Git,
    mode: Mode,
    args: Vec<OsString>,
    envs: Vec<(OsString, OsString)>,
    stdin: Vec<u8>,
    cancel: Option<Cancel>,
    limit: usize,
    literal: bool,
}

impl Run<'_> {
    pub fn arg(mut self, a: impl AsRef<OsStr>) -> Self {
        self.args.push(a.as_ref().to_owned());
        self
    }
    pub fn args<S: AsRef<OsStr>>(mut self, a: impl IntoIterator<Item = S>) -> Self {
        self.args.extend(a.into_iter().map(|a| a.as_ref().to_owned()));
        self
    }
    pub fn env(mut self, k: impl AsRef<OsStr>, v: impl AsRef<OsStr>) -> Self {
        self.envs.push((k.as_ref().to_owned(), v.as_ref().to_owned()));
        self
    }
    /// Uses another index file, so the real one is not touched.
    pub fn index(self, file: &Path) -> Self {
        self.env("GIT_INDEX_FILE", file)
    }
    pub fn stdin(mut self, data: impl Into<Vec<u8>>) -> Self {
        self.stdin = data.into();
        self
    }
    pub fn cancel(mut self, c: &Cancel) -> Self {
        self.cancel = Some(c.clone());
        self
    }
    /// For the few commands that refuse `--literal-pathspecs`. Paths must then
    /// start with "./", so that no name can be read as a pattern.
    pub fn without_literal_paths(mut self) -> Self {
        self.literal = false;
        self
    }
    /// Fails instead of holding more than this many bytes of output.
    pub fn limit(mut self, bytes: usize) -> Self {
        self.limit = bytes;
        self
    }

    fn name(&self) -> String {
        let first = self.args.iter().find(|a| !a.as_encoded_bytes().starts_with(b"-"));
        format!("git {}", first.map(|a| a.to_string_lossy()).unwrap_or_default())
    }

    fn command(&self) -> Command {
        let mut c = Command::new(&self.git.program);
        c.current_dir(&self.git.dir);
        // Variables that would point git at some other repo.
        for k in [
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_INDEX_FILE",
            "GIT_OBJECT_DIRECTORY",
            "GIT_ALTERNATE_OBJECT_DIRECTORIES",
            "GIT_COMMON_DIR",
            "GIT_NAMESPACE",
            "GIT_PREFIX",
            "GIT_EXTERNAL_DIFF",
            "GIT_DIFF_OPTS",
            "GIT_CONFIG_PARAMETERS",
            "GIT_CONFIG_COUNT",
            "GIT_LITERAL_PATHSPECS",
            "GIT_GLOB_PATHSPECS",
            "GIT_NOGLOB_PATHSPECS",
            "GIT_ICASE_PATHSPECS",
            "GIT_CURL_VERBOSE",
            "GIT_REDIRECT_STDOUT",
            "GIT_REDIRECT_STDERR",
            // These make gh print its login.
            "GH_DEBUG",
            "DEBUG",
        ] {
            c.env_remove(k);
        }
        // Git has a dozen of these. Some write logins to a file or the screen.
        for (k, _) in std::env::vars_os().filter(|(k, _)| is_trace(k)) {
            c.env_remove(k);
        }
        // Stable English output, no questions on a terminal nobody can see.
        c.env("LC_ALL", "C.UTF-8")
            .env("LANGUAGE", "")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_PAGER", "cat")
            .env("GIT_EDITOR", "true")
            .env("GIT_SEQUENCE_EDITOR", "true");
        if self.mode != Mode::Plain {
            self.git_options(&mut c);
        }
        c.args(&self.args).envs(self.envs.iter().map(|(k, v)| (k, v)));
        c.stdin(if self.stdin.is_empty() { Stdio::null() } else { Stdio::piped() })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        // A session of its own: ssh cannot ask questions on a terminal the user
        // is not looking at, and cancel can stop every helper at once.
        // SAFETY: setsid is async-signal-safe and touches no memory of ours.
        unsafe {
            c.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        c
    }

    fn git_options(&self, c: &mut Command) {
        c.args([
            "--no-pager",
            "-c",
            "core.quotePath=false",
            "-c",
            "color.ui=false",
            "-c",
            "safe.bareRepository=explicit",
            "-c",
            "advice.detachedHead=false",
        ]);
        if self.literal {
            c.arg("--literal-pathspecs");
        }
        if self.mode == Mode::Quiet {
            c.env("GIT_OPTIONAL_LOCKS", "0").env("GIT_NO_LAZY_FETCH", "1");
            // Hooks can also be in the settings, where core.hooksPath has no say.
            for event in ["reference-transaction", "post-index-change", "post-checkout", "pre-auto-gc"] {
                c.arg("-c").arg(format!("hook.{event}.enabled=false"));
            }
            c.args([
                "-c",
                "core.hooksPath=/dev/null",
                "-c",
                "core.fsmonitor=false",
                "-c",
                "diff.external=",
                "-c",
                "core.untrackedCache=keep",
                "-c",
                "log.showSignature=false",
                "-c",
                "core.safecrlf=false",
                "-c",
                "maintenance.auto=false",
                "-c",
                "gc.auto=0",
            ]);
        }
    }

    /// Runs and returns the output whatever the exit code was.
    pub fn output(self) -> Result<Output> {
        self.execute(None, None)
    }

    /// For commands that only read the working files. Git dies with a signal when another
    /// program makes a file shorter just while git reads it, and then it works a moment later.
    pub fn read_files(self) -> Result<Output> {
        for wait in [5, 25, 100] {
            let o = self.clone().output()?;
            if o.code >= 0 {
                return Ok(o);
            }
            std::thread::sleep(Duration::from_millis(wait));
        }
        self.output()
    }

    /// Runs and turns a non-zero exit code into an error.
    pub fn checked(self) -> Result<Output> {
        let name = self.name();
        let o = self.output()?;
        fail_unless_ok(&name, o)
    }

    /// Like [`Run::checked`], and reports progress lines from git as they come.
    pub fn with_progress(self, on_line: OnLine<'_>) -> Result<Output> {
        let name = self.name();
        let o = self.execute(Some(on_line), None)?;
        fail_unless_ok(&name, o)
    }

    /// Hands standard output to `sink` in pieces, without keeping it.
    /// Return false from `sink` to stop early; that is not an error.
    pub fn stream(self, sink: Sink<'_>) -> Result<()> {
        let name = self.name();
        let o = self.execute(None, Some(sink))?;
        fail_unless_ok(&name, o).map(|_| ())
    }

    fn execute(self, mut on_line: Option<OnLine<'_>>, mut sink: Option<Sink<'_>>) -> Result<Output> {
        if let Some(c) = &self.cancel {
            c.check()?;
        }
        let mut child = self.command().spawn().map_err(|e| match e.kind() {
            ErrorKind::NotFound if self.git.dir.is_dir() => Error::new(
                Kind::GitMissing,
                "Git is not installed. Install the \u{201c}git\u{201d} package and start Headrail again.",
            ),
            ErrorKind::NotFound => Error::new(Kind::NotARepo, "This folder no longer exists."),
            _ => Error::io("Git could not be started", &e),
        })?;
        let pid = child.id() as i32;
        let stdout = child.stdout.take().expect("stdout is piped");
        let stderr = child.stderr.take().expect("stderr is piped");
        let stdin = child.stdin.take();
        let exited = AtomicBool::new(false);
        let limit = self.limit;
        let input = &self.stdin;

        let (out, err_text, stopped, too_big) = std::thread::scope(|s| {
            let exited = &exited;
            if let Some(mut pipe) = stdin {
                // Git may stop reading early. Its exit code tells us why.
                s.spawn(move || drop(pipe.write_all(input)));
            }
            let watcher = self.cancel.as_ref().map(|cancel| {
                s.spawn(move || {
                    while !exited.load(Ordering::SeqCst) {
                        if cancel.is_cancelled() {
                            stop(pid, exited);
                            return;
                        }
                        std::thread::park_timeout(Duration::from_millis(25));
                    }
                })
            });
            s.spawn(move || {
                wait_for_exit(pid);
                exited.store(true, Ordering::SeqCst);
                if let Some(w) = watcher {
                    w.thread().unpark();
                }
            });
            let err_thread = s.spawn(move || {
                let mut all = Vec::new();
                let mut line = Vec::new();
                let mut buf = [0u8; 4096];
                let mut stderr = Pipe::new(stderr);
                while let Some(n) = stderr.read(&mut buf, exited) {
                    // A server controls this text, so keep only a sane amount.
                    if all.len() < 1024 * 1024 {
                        all.extend_from_slice(&buf[..n]);
                    }
                    if let Some(f) = on_line.as_mut() {
                        for &b in &buf[..n] {
                            if b == b'\r' || b == b'\n' {
                                if !line.is_empty() {
                                    f(&crate::error::redact(&String::from_utf8_lossy(&line)));
                                    line.clear();
                                }
                            } else if line.len() < 4096 {
                                line.push(b);
                            }
                        }
                    }
                }
                all
            });
            let mut out = Vec::new();
            let mut buf = vec![0u8; 64 * 1024];
            let (mut stopped, mut too_big) = (false, false);
            let mut stdout = Pipe::new(stdout);
            while let Some(n) = stdout.read(&mut buf, exited) {
                if let Some(f) = sink.as_mut() {
                    stopped = !f(&buf[..n]);
                } else if out.len() + n > limit {
                    too_big = true;
                } else {
                    out.extend_from_slice(&buf[..n]);
                }
                if stopped || too_big {
                    signal(pid, libc::SIGTERM);
                    break;
                }
            }
            drop(stdout);
            let err = err_thread.join().unwrap_or_default();
            (out, err, stopped, too_big)
        });

        let status = child.wait().map_err(|e| Error::io("Git stopped in an unexpected way", &e))?;
        if self.cancel.as_ref().is_some_and(Cancel::is_cancelled) && !status.success() {
            return Err(Error::cancelled());
        }
        if too_big {
            return Err(Error::unsupported("This is too large to show."));
        }
        let code = if stopped { 0 } else { status.code().unwrap_or(-1) };
        Ok(Output { code, stdout: out, stderr: clean_progress(&err_text) })
    }
}

/// Blocks until the process ends, and leaves it to be collected later. Until
/// then its id cannot be reused, so signals always reach the right process.
fn wait_for_exit(pid: i32) {
    // SAFETY: siginfo_t is plain data and `info` outlives the call.
    unsafe {
        let mut info: libc::siginfo_t = std::mem::zeroed();
        while libc::waitid(libc::P_PID, pid as libc::id_t, &mut info, libc::WEXITED | libc::WNOWAIT) == -1
            && std::io::Error::last_os_error().kind() == ErrorKind::Interrupted
        {}
    }
}

/// Reads until the pipe closes, or until git has ended and the pipe is quiet.
///
/// The second case matters: ssh connection sharing and some hooks leave a
/// background process behind that keeps the pipe open for minutes.
struct Pipe<R>(R);

impl<R: Read + AsRawFd> Pipe<R> {
    fn new(r: R) -> Self {
        Self(r)
    }

    fn read(&mut self, buf: &mut [u8], exited: &AtomicBool) -> Option<usize> {
        loop {
            let ended = exited.load(Ordering::SeqCst);
            let mut p = libc::pollfd { fd: self.0.as_raw_fd(), events: libc::POLLIN, revents: 0 };
            // SAFETY: `p` is one valid pollfd for an open descriptor.
            let n = unsafe { libc::poll(&mut p, 1, 50) };
            if n == 0 {
                if ended {
                    return None;
                }
                continue;
            }
            match self.0.read(buf) {
                Ok(0) => return None,
                Ok(n) => return Some(n),
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(_) => return None,
            }
        }
    }
}

fn signal(pid: i32, sig: i32) {
    // SAFETY: plain system call. The child leads its own session, and it has
    // not been waited for yet, so the id cannot belong to anyone else.
    unsafe {
        libc::kill(-pid, sig);
    }
}

/// Asks git to stop so it can remove its lock files, and insists after a while.
fn stop(pid: i32, exited: &AtomicBool) {
    signal(pid, libc::SIGTERM);
    for _ in 0..80 {
        if exited.load(Ordering::SeqCst) {
            return;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    signal(pid, libc::SIGKILL);
}

/// Keeps the last state of each progress line, as a terminal would show it.
fn clean_progress(raw: &[u8]) -> String {
    let text = String::from_utf8_lossy(raw);
    text.split('\n').map(|l| l.trim_end_matches('\r').rsplit('\r').next().unwrap_or("")).collect::<Vec<_>>().join("\n")
}

fn fail_unless_ok(name: &str, o: Output) -> Result<Output> {
    if o.ok() {
        Ok(o)
    } else {
        Err(Error::from_git(name, &o.stderr, &String::from_utf8_lossy(&o.stdout[..o.stdout.len().min(64 * 1024)])))
    }
}

fn is_trace(name: &OsStr) -> bool {
    name.as_encoded_bytes().starts_with(b"GIT_TRACE")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::time::Instant;

    #[test]
    fn traces_that_could_hold_logins_are_left_out() {
        for k in ["GIT_TRACE", "GIT_TRACE_CURL", "GIT_TRACE_SETUP", "GIT_TRACE2_EVENT", "GIT_TRACE_REDACT"] {
            assert!(is_trace(OsStr::new(k)), "{k}");
        }
        assert!(!is_trace(OsStr::new("GIT_SSH_COMMAND")));
    }

    /// A stand-in for git, so odd process behaviour can be tested exactly.
    fn fake(dir: &Path, script: &str) -> Git {
        let p = dir.join("fake-git");
        std::fs::write(&p, format!("#!/bin/sh\n{script}\n")).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        Git { dir: dir.to_owned(), program: p.into() }
    }

    #[test]
    fn a_helper_left_in_the_background_does_not_block_us() {
        let t = tempfile::tempdir().unwrap();
        let g = fake(t.path(), "sleep 20 & echo done; echo note >&2");
        let start = Instant::now();
        let o = g.user(["push"]).checked().unwrap();
        assert_eq!(o.text(), "done");
        assert_eq!(o.stderr.trim(), "note");
        assert!(start.elapsed() < Duration::from_secs(5));
    }

    /// Git maps the files it compares, and gets SIGBUS when one becomes shorter meanwhile.
    #[test]
    fn a_reading_git_that_dies_is_started_again() {
        let t = tempfile::tempdir().unwrap();
        let g = fake(t.path(), "echo x >>n; [ $(wc -l <n) -gt 2 ] || kill -KILL $$; echo done");
        assert_eq!(g.quiet(["diff"]).read_files().unwrap().text(), "done");
        let g = fake(t.path(), "echo x >>m; kill -KILL $$");
        assert!(g.quiet(["diff"]).read_files().unwrap().code < 0);
        assert_eq!(std::fs::read_to_string(t.path().join("m")).unwrap().lines().count(), 4);
    }

    #[test]
    fn cancel_stops_the_command_and_its_helpers() {
        let t = tempfile::tempdir().unwrap();
        let g = fake(t.path(), "sh -c 'sleep 1; touch survived' & sleep 20");
        let c = Cancel::new();
        let c2 = c.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(150));
            c2.cancel();
        });
        let start = Instant::now();
        let e = g.user(["fetch"]).cancel(&c).checked().unwrap_err();
        assert_eq!(e.kind, Kind::Cancelled);
        assert!(start.elapsed() < Duration::from_secs(3));
        std::thread::sleep(Duration::from_millis(1200));
        assert!(!t.path().join("survived").exists());
    }

    #[test]
    fn a_command_that_ignores_the_polite_request_is_killed() {
        let t = tempfile::tempdir().unwrap();
        let g = fake(t.path(), "trap '' TERM; while :; do sleep 0.1; done");
        let c = Cancel::new();
        c.clone().cancel();
        assert_eq!(g.user(["x"]).cancel(&c).checked().unwrap_err().kind, Kind::Cancelled);
        let c = Cancel::new();
        let c2 = c.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            c2.cancel();
        });
        assert_eq!(g.user(["x"]).cancel(&c).checked().unwrap_err().kind, Kind::Cancelled);
    }

    #[test]
    fn too_much_output_is_an_error_not_a_full_memory() {
        let t = tempfile::tempdir().unwrap();
        let g = fake(t.path(), "yes 2>/dev/null");
        let e = g.quiet(["x"]).limit(100_000).checked().unwrap_err();
        assert_eq!(e.kind, Kind::Unsupported);
    }

    #[test]
    fn progress_lines_arrive_and_logins_are_hidden() {
        let t = tempfile::tempdir().unwrap();
        let g = fake(t.path(), r"printf 'a 1%%\ra 2%%\nto https://u:pw@h/x\n' >&2");
        let mut seen = Vec::new();
        let o = g.user(["push"]).with_progress(&mut |l| seen.push(l.to_owned())).unwrap();
        assert_eq!(seen, ["a 1%", "a 2%", "to https://***@h/x"]);
        assert!(o.stderr.starts_with("a 2%\n"));
    }

    #[test]
    fn arguments_are_never_read_by_a_shell() {
        let t = tempfile::tempdir().unwrap();
        let g = fake(t.path(), r#"for a; do :; done; printf '%s' "$a""#);
        let evil = "$(touch pwned);`touch pwned`\n-rf *";
        assert_eq!(g.user(["add", "--", evil]).checked().unwrap().stdout, evil.as_bytes());
        assert!(!t.path().join("pwned").exists());
    }
}
