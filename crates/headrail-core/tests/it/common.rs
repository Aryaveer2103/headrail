use headrail_core::repo::Opened;
use headrail_core::snapshot::IdCache;
use headrail_core::status::{FileChange, Status};
use headrail_core::{Cancel, Repo, RepoPath};
use std::collections::BTreeMap;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use tempfile::TempDir;

/// Gives this test program its own empty HOME and git settings.
pub fn isolate() {
    static HOME: OnceLock<TempDir> = OnceLock::new();
    HOME.get_or_init(|| {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(
            d.path().join("gitconfig"),
            "[user]\n name = Test\n email = test@example.com\n[init]\n defaultBranch = main\n[protocol \"file\"]\n allow = always\n",
        )
        .unwrap();
        // SAFETY: every test calls this first and waits here until it is done.
        unsafe {
            for (k, _) in std::env::vars_os() {
                if k.as_bytes().starts_with(b"GIT_") || k.as_bytes().starts_with(b"SSH_") {
                    std::env::remove_var(k);
                }
            }
            std::env::set_var("HOME", d.path());
            for k in ["XDG_CONFIG_HOME", "XDG_STATE_HOME", "XDG_CACHE_HOME", "XDG_DATA_HOME"] {
                std::env::set_var(k, d.path().join(k));
            }
            std::env::set_var("GIT_CONFIG_GLOBAL", d.path().join("gitconfig"));
            std::env::set_var("GIT_CONFIG_NOSYSTEM", "1");
        }
        d
    });
}

pub struct TestRepo {
    _tmp: TempDir,
    pub root: PathBuf,
    pub cache: IdCache,
    /// Agrees to programs in the repo's settings, as a user could.
    pub trusts: bool,
}

impl TestRepo {
    pub fn empty() -> Self {
        isolate();
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap().join("repo");
        std::fs::create_dir(&root).unwrap();
        let t = Self { _tmp: tmp, root, cache: IdCache::default(), trusts: false };
        t.git(&["init", "-q"]);
        t
    }

    /// A repo with one commit that holds these files.
    pub fn with(files: &[(&str, &str)]) -> Self {
        let t = Self::empty();
        for (p, c) in files {
            t.write(p, c);
        }
        t.commit_all("first");
        t
    }

    pub fn repo(&self) -> Repo {
        match Repo::open(&self.root, None).unwrap() {
            Opened::Ready(r) => r,
            Opened::NeedsTrust(t) if self.trusts => match Repo::open(&self.root, Some(&t.fingerprint())).unwrap() {
                Opened::Ready(r) => r,
                Opened::NeedsTrust(_) => panic!("agreed, and asked again"),
            },
            Opened::NeedsTrust(t) => panic!("not trusted: {t:?}"),
        }
    }
    pub fn try_git(&self, args: &[&str]) -> (bool, String) {
        let o = Command::new("git").current_dir(&self.root).args(args).output().unwrap();
        (o.status.success(), String::from_utf8_lossy(&[o.stdout, o.stderr].concat()).trim_end().to_owned())
    }
    pub fn git(&self, args: &[&str]) -> String {
        let (ok, out) = self.try_git(args);
        assert!(ok, "git {args:?}: {out}");
        out
    }
    pub fn commit_all(&self, message: &str) {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "--allow-empty", "-m", message]);
    }
    pub fn path(&self, p: impl AsRef<Path>) -> PathBuf {
        self.root.join(p)
    }
    pub fn write(&self, p: impl AsRef<Path>, content: impl AsRef<[u8]>) {
        let f = self.path(p);
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(f, content).unwrap();
    }
    pub fn read(&self, p: impl AsRef<Path>) -> String {
        String::from_utf8_lossy(&std::fs::read(self.path(p)).unwrap()).into_owned()
    }
    pub fn status(&self) -> Status {
        self.repo().status(&Cancel::new()).unwrap()
    }
    pub fn file(&self, p: &str) -> FileChange {
        let s = self.status();
        s.files
            .iter()
            .find(|f| f.path == RepoPath::from(p))
            .unwrap_or_else(|| panic!("{p} not in {:?}", s.files))
            .clone()
    }
    pub fn names(&self) -> Vec<String> {
        self.status().files.iter().map(|f| f.path.to_string()).collect()
    }
    /// Every file outside .git, with its mode and exact content.
    pub fn everything(&self) -> BTreeMap<PathBuf, (u32, Vec<u8>)> {
        fn walk(d: &Path, root: &Path, m: &mut BTreeMap<PathBuf, (u32, Vec<u8>)>) {
            use std::os::unix::fs::MetadataExt;
            for e in std::fs::read_dir(d).unwrap() {
                let p = e.unwrap().path();
                if p.file_name().unwrap() == ".git" {
                    continue;
                }
                let meta = p.symlink_metadata().unwrap();
                if meta.is_dir() {
                    walk(&p, root, m);
                    continue;
                }
                let c = if meta.is_symlink() {
                    p.read_link().unwrap().as_os_str().as_bytes().to_vec()
                } else {
                    std::fs::read(&p).unwrap()
                };
                m.insert(p.strip_prefix(root).unwrap().to_owned(), (meta.mode(), c));
            }
        }
        let mut m = BTreeMap::new();
        walk(&self.root, &self.root, &mut m);
        m
    }
}
