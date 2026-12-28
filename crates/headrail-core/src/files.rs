//! Careful file access inside a repo's working folder.
//!
//! Rules: never follow a symlink out of the repo, never leave a half-written
//! file, and never replace a file that changed since it was saved.

use crate::error::{Error, Kind, Result};
use crate::path::RepoPath;
use std::collections::HashMap;
use std::fs::{self, File, Metadata, OpenOptions, Permissions};
use std::io::{ErrorKind, Write};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

/// Enough about a file to notice that someone wrote to it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stat {
    pub size: u64,
    pub mode: u32,
    ino: u64,
    mtime: i128,
    ctime: i128,
}

impl Stat {
    pub fn of(m: &Metadata) -> Self {
        let ns = |s: i64, n: i64| s as i128 * 1_000_000_000 + n as i128;
        Self {
            size: m.len(),
            mode: m.mode(),
            ino: m.ino(),
            mtime: ns(m.mtime(), m.mtime_nsec()),
            ctime: ns(m.ctime(), m.ctime_nsec()),
        }
    }
    /// The same file with the same content. Renaming a file touches its ctime.
    fn same_but_renamed(&self, other: &Self) -> bool {
        Self { ctime: other.ctime, ..*self } == *other
    }
    pub fn latest(&self) -> i128 {
        self.mtime.max(self.ctime)
    }
    pub fn is_file(&self) -> bool {
        self.mode & libc::S_IFMT == libc::S_IFREG
    }
    pub fn is_symlink(&self) -> bool {
        self.mode & libc::S_IFMT == libc::S_IFLNK
    }
    /// Who may read, write and run it.
    pub fn permissions(&self) -> u32 {
        self.mode & 0o777
    }
    /// The mode git would store.
    pub fn git_mode(&self) -> u32 {
        if self.is_symlink() {
            0o120000
        } else if self.mode & 0o100 != 0 {
            0o100755
        } else {
            0o100644
        }
    }
}

/// Looks at files without ever passing through a symlinked folder.
pub struct Looker<'a> {
    root: &'a Path,
    dirs: HashMap<Vec<u8>, bool>,
}

impl<'a> Looker<'a> {
    pub fn new(root: &'a Path) -> Self {
        Self { root, dirs: HashMap::new() }
    }

    fn real_dir(&mut self, dir: &[u8]) -> bool {
        if dir.is_empty() {
            return true;
        }
        if let Some(known) = self.dirs.get(dir) {
            return *known;
        }
        let parent = dir.iter().rposition(|b| *b == b'/').map_or(&b""[..], |i| &dir[..i]);
        let ok = self.real_dir(parent)
            && fs::symlink_metadata(self.root.join(std::ffi::OsStr::from_bytes(dir))).is_ok_and(|m| m.is_dir());
        self.dirs.insert(dir.to_owned(), ok);
        ok
    }

    /// `None` if there is no such file, or only through a symlink.
    pub fn stat(&mut self, p: &RepoPath) -> Result<Option<Stat>> {
        let b = p.as_bytes();
        if let Some(i) = b.iter().rposition(|c| *c == b'/')
            && !self.real_dir(&b[..i])
        {
            return Ok(None);
        }
        match fs::symlink_metadata(p.on_disk(self.root)) {
            Ok(m) => Ok(Some(Stat::of(&m))),
            Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => Ok(None),
            Err(e) => Err(Error::io(&format!("\u{201c}{p}\u{201d} could not be read"), &e)),
        }
    }
}

pub fn stat(root: &Path, p: &RepoPath) -> Result<Option<Stat>> {
    Looker::new(root).stat(p)
}

/// Opens a regular file for reading and never a symlink or a pipe.
pub fn open_file(root: &Path, p: &RepoPath) -> std::io::Result<File> {
    OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(p.on_disk(root))
}

fn changed_meanwhile(p: &RepoPath) -> Error {
    Error::new(
        Kind::ChangedMeanwhile,
        format!(
            "\u{201c}{p}\u{201d} changed while Headrail was working, so Headrail stopped. Wait until nothing is writing to the repo and try again."
        ),
    )
}

/// Stops if the file is not what it was when we saved it.
pub fn expect_unchanged(root: &Path, p: &RepoPath, saved: Option<&Stat>) -> Result<()> {
    if stat(root, p)?.as_ref() == saved { Ok(()) } else { Err(changed_meanwhile(p)) }
}

fn rename(from: &Path, to: &Path, flags: libc::c_uint) -> std::io::Result<()> {
    let c = |p: &Path| std::ffi::CString::new(p.as_os_str().as_bytes()).map_err(std::io::Error::other);
    let (from, to) = (c(from)?, c(to)?);
    // SAFETY: plain system call with two strings that live until it returns.
    match unsafe { libc::renameat2(libc::AT_FDCWD, from.as_ptr(), libc::AT_FDCWD, to.as_ptr(), flags) } {
        0 => Ok(()),
        _ => Err(std::io::Error::last_os_error()),
    }
}

/// Some network and USB disks have only the simple rename.
fn is_missing(e: &std::io::Error) -> bool {
    matches!(e.raw_os_error(), Some(libc::EINVAL | libc::ENOSYS | libc::EOPNOTSUPP))
}

/// The same on every kind of processor that Linux desktops run on. Missing in `libc`.
const F_SETSIG: libc::c_int = 10;

fn look(at: &Path) -> Option<Stat> {
    fs::symlink_metadata(at).ok().map(|m| Stat::of(&m))
}

/// The file was just renamed to a name that nobody knows, so no program can open it
/// any more. One that had it open before may still write. Gives it a moment.
fn wait_for_writers(at: &Path) {
    let Ok(f) = OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(at) else {
        return;
    };
    for _ in 0..20 {
        // SAFETY: plain system calls on an open descriptor. The kernel gives this lease
        // only while nobody else has the file open. SIGURG is ignored, unlike the SIGIO
        // that would come if somebody opened the file right now.
        let got = unsafe {
            libc::fcntl(f.as_raw_fd(), F_SETSIG, libc::SIGURG);
            libc::fcntl(f.as_raw_fd(), libc::F_SETLEASE, libc::F_WRLCK)
        };
        if got == 0 {
            // SAFETY: as above.
            unsafe { libc::fcntl(f.as_raw_fd(), libc::F_SETLEASE, libc::F_UNLCK) };
            return;
        }
        if std::io::Error::last_os_error().raw_os_error() != Some(libc::EAGAIN) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

/// Puts the new file `temp` in the place of `p`, if that is still as `saved`.
///
/// Looking first and renaming then would lose what another program writes in between.
/// So the two files trade places at once, and then we look at what came out. If it is
/// not what was saved, it goes back. Afterwards `temp` is something that may be deleted.
fn put(root: &Path, p: &RepoPath, temp: &Path, saved: Option<&Stat>) -> Result<()> {
    expect_unchanged(root, p, saved)?;
    let target = p.on_disk(root);
    let Some(saved) = saved else {
        return match rename(temp, &target, libc::RENAME_NOREPLACE) {
            Err(e) if e.kind() == ErrorKind::AlreadyExists => Err(changed_meanwhile(p)),
            Err(e) if is_missing(&e) => io_at(p, fs::rename(temp, &target)),
            r => io_at(p, r),
        };
    };
    let ours = look(temp);
    match rename(temp, &target, libc::RENAME_EXCHANGE) {
        Ok(()) => {}
        Err(e) if e.kind() == ErrorKind::NotFound => return Err(changed_meanwhile(p)),
        Err(e) if is_missing(&e) => return io_at(p, fs::rename(temp, &target)),
        Err(e) => return io_at(p, Err(e)),
    }
    wait_for_writers(temp);
    if look(temp).is_some_and(|s| s.same_but_renamed(saved)) {
        return Ok(());
    }
    // Back with it. If somebody wrote again meanwhile, the newest one stays.
    let mut old = ours;
    loop {
        let new = look(temp);
        match rename(temp, &target, libc::RENAME_EXCHANGE) {
            Ok(()) => {}
            Err(e) if e.kind() == ErrorKind::NotFound => {
                let _ = rename(temp, &target, libc::RENAME_NOREPLACE);
                break;
            }
            Err(e) => return io_at(p, Err(e)),
        }
        wait_for_writers(temp);
        let out = look(temp);
        if out.zip(old).is_some_and(|(a, b)| a.same_but_renamed(&b)) {
            break;
        }
        old = new;
    }
    Err(changed_meanwhile(p))
}

fn temp_name(target: &Path) -> PathBuf {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    target.with_file_name(format!(".headrail-{}-{}.tmp", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)))
}

fn io_at<T>(p: &RepoPath, r: std::io::Result<T>) -> Result<T> {
    r.map_err(|e| Error::io(&format!("\u{201c}{p}\u{201d} could not be written"), &e))
}

/// Creates the folders above `p`. Refuses to go through a symlink.
fn make_parents(root: &Path, p: &RepoPath) -> Result<()> {
    let mut dir = root.to_owned();
    let parts: Vec<_> = p.as_bytes().split(|b| *b == b'/').collect();
    for part in &parts[..parts.len() - 1] {
        dir.push(std::ffi::OsStr::from_bytes(part));
        match fs::symlink_metadata(&dir) {
            Ok(m) if m.is_dir() => {}
            Ok(_) => {
                return Err(Error::new(
                    Kind::Io,
                    format!(
                        "\u{201c}{p}\u{201d} could not be written because a file or link is in the way of its folder."
                    ),
                ));
            }
            Err(e) if e.kind() == ErrorKind::NotFound => io_at(p, fs::create_dir(&dir))?,
            Err(e) => return io_at(p, Err(e)),
        }
    }
    Ok(())
}

/// A new version of a file. It replaces the old one only when complete.
pub struct Replacement {
    root: PathBuf,
    path: RepoPath,
    temp: PathBuf,
    file: Option<File>,
}

impl Replacement {
    pub fn new(root: &Path, path: &RepoPath, git_mode: u32) -> Result<Self> {
        if !path.is_safe() {
            return Err(Error::unsupported(format!(
                "\u{201c}{path}\u{201d} is not a safe file name, so Headrail did not write it."
            )));
        }
        make_parents(root, path)?;
        let target = path.on_disk(root);
        let temp = temp_name(&target);
        let exec = git_mode == 0o100755;
        let open = OpenOptions::new().write(true).create_new(true).mode(if exec { 0o777 } else { 0o666 }).open(&temp);
        let file = io_at(path, open)?;
        // Keep unusual permissions, unless the executable bit must change.
        if let Ok(m) = fs::symlink_metadata(&target)
            && m.is_file()
            && (m.mode() & 0o100 != 0) == exec
        {
            let _ = file.set_permissions(Permissions::from_mode(m.mode() & 0o777));
        }
        Ok(Self { root: root.to_owned(), path: path.clone(), temp, file: Some(file) })
    }

    /// Gives it exactly these permissions. Some disks cannot keep them, and
    /// that only matters for a file that was private.
    pub fn set_permissions(&self, mode: u32) -> Result<()> {
        let f = self.file.as_ref().expect("the file is open until finish");
        let done = f.set_permissions(Permissions::from_mode(mode));
        if mode & 0o077 == 0 { io_at(&self.path, done) } else { Ok(()) }
    }

    pub fn write(&mut self, data: &[u8]) -> Result<()> {
        let f = self.file.as_mut().expect("the file is open until finish");
        io_at(&self.path, f.write_all(data))
    }

    /// Puts the new version in place if the old one is still as `saved`.
    pub fn finish(mut self, saved: Option<&Stat>) -> Result<()> {
        if let Some(f) = self.file.take() {
            io_at(&self.path, f.sync_data())?;
        }
        put(&self.root, &self.path, &self.temp, saved)
    }

    /// Like `finish`, for content that a commit has too. Waiting for the disk after
    /// each of many files would take long.
    pub fn finish_committed(mut self, saved: Option<&Stat>) -> Result<()> {
        self.file.take();
        put(&self.root, &self.path, &self.temp, saved)
    }

    /// Like `finish`, but the content is where a symlink points.
    pub fn finish_symlink(mut self, target: &[u8], saved: Option<&Stat>) -> Result<()> {
        self.file.take();
        io_at(&self.path, fs::remove_file(&self.temp))?;
        io_at(&self.path, std::os::unix::fs::symlink(std::ffi::OsStr::from_bytes(target), &self.temp))?;
        put(&self.root, &self.path, &self.temp, saved)
    }
}

impl Drop for Replacement {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.temp);
    }
}

/// Deletes a file that was saved before, and folders that became empty.
pub fn remove(root: &Path, p: &RepoPath, saved: Option<&Stat>) -> Result<()> {
    expect_unchanged(root, p, saved)?;
    let Some(saved) = saved else { return Ok(()) };
    let failed = |e| Error::io(&format!("\u{201c}{p}\u{201d} could not be deleted"), &e);
    let target = p.on_disk(root);
    let temp = temp_name(&target);
    // Out of the way first, then a look at it. See `put`.
    match rename(&target, &temp, libc::RENAME_NOREPLACE) {
        Ok(()) => {
            wait_for_writers(&temp);
            if !look(&temp).is_some_and(|s| s.same_but_renamed(saved)) {
                if rename(&temp, &target, libc::RENAME_NOREPLACE).is_err_and(|e| e.kind() == ErrorKind::AlreadyExists) {
                    // There is a newer one already.
                    let _ = fs::remove_file(&temp);
                }
                return Err(changed_meanwhile(p));
            }
            fs::remove_file(&temp).map_err(failed)?;
        }
        Err(e) if e.kind() == ErrorKind::NotFound => return Err(changed_meanwhile(p)),
        Err(e) if is_missing(&e) => fs::remove_file(&target).map_err(failed)?,
        Err(e) => return Err(failed(e)),
    }
    let mut dir = p.as_path().parent();
    while let Some(d) = dir.filter(|d| !d.as_os_str().is_empty()) {
        // Only works on empty folders, which is exactly what we want.
        if fs::remove_dir(root.join(d)).is_err() {
            break;
        }
        dir = d.parent();
    }
    Ok(())
}
