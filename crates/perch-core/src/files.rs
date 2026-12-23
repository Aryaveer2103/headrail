//! Careful file access inside a repo's working folder.
//!
//! Rules: never follow a symlink out of the repo, never leave a half-written
//! file, and never replace a file that changed since it was saved.

use crate::error::{Error, Kind, Result};
use crate::path::RepoPath;
use std::collections::HashMap;
use std::fs::{self, File, Metadata, OpenOptions, Permissions};
use std::io::{ErrorKind, Write};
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

/// Stops if the file is not what it was when we saved it.
pub fn expect_unchanged(root: &Path, p: &RepoPath, saved: Option<&Stat>) -> Result<()> {
    if stat(root, p)?.as_ref() == saved {
        Ok(())
    } else {
        Err(Error::new(
            Kind::ChangedMeanwhile,
            format!(
                "\u{201c}{p}\u{201d} changed while Perch was working, so Perch stopped. Wait until nothing is writing to the repo and try again."
            ),
        ))
    }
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
                "\u{201c}{path}\u{201d} is not a safe file name, so Perch did not write it."
            )));
        }
        make_parents(root, path)?;
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let target = path.on_disk(root);
        let name = format!(".perch-{}-{}.tmp", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
        let temp = target.with_file_name(name);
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
        expect_unchanged(&self.root, &self.path, saved)?;
        io_at(&self.path, fs::rename(&self.temp, self.path.on_disk(&self.root)))
    }

    /// Like `finish`, but the content is where a symlink points.
    pub fn finish_symlink(mut self, target: &[u8], saved: Option<&Stat>) -> Result<()> {
        self.file.take();
        io_at(&self.path, fs::remove_file(&self.temp))?;
        io_at(&self.path, std::os::unix::fs::symlink(std::ffi::OsStr::from_bytes(target), &self.temp))?;
        expect_unchanged(&self.root, &self.path, saved)?;
        io_at(&self.path, fs::rename(&self.temp, self.path.on_disk(&self.root)))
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
    if saved.is_none() {
        return Ok(());
    }
    fs::remove_file(p.on_disk(root))
        .map_err(|e| Error::io(&format!("\u{201c}{p}\u{201d} could not be deleted"), &e))?;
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
