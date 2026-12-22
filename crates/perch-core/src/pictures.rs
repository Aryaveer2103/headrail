//! The old and the new version of a changed picture.

use crate::error::{Error, Result};
use crate::files;
use crate::history::{Commit, CommitFile, FileKind};
use crate::path::RepoPath;
use crate::repo::Repo;
use crate::review::{ReviewFile, Source};
use crate::status::FileChange;
use std::io::Read;

/// Files above this are not shown.
const MOST_BYTES: usize = 32 * 1024 * 1024;
/// A small file can unpack to an enormous picture, so look at its size first.
const MOST_PIXELS: u64 = 50_000_000;

/// `None` on a side where there is no such file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Pictures {
    pub old: Option<Vec<u8>>,
    pub new: Option<Vec<u8>>,
}

pub fn is_picture(p: &RepoPath) -> bool {
    let name = p.file_name().to_lowercase();
    [".png", ".jpg", ".jpeg", ".gif", ".webp"].iter().any(|e| name.ends_with(e))
}

/// Width and height from the first bytes of a PNG, GIF, JPEG or WebP file.
pub fn size(b: &[u8]) -> Option<(u32, u32)> {
    let be16 = |i: usize| Some(u32::from(u16::from_be_bytes(b.get(i..i + 2)?.try_into().ok()?)));
    let le16 = |i: usize| Some(u32::from(u16::from_le_bytes(b.get(i..i + 2)?.try_into().ok()?)));
    let be32 = |i: usize| Some(u32::from_be_bytes(b.get(i..i + 4)?.try_into().ok()?));
    let le24 = |i: usize| b.get(i..i + 3).map(|v| u32::from(v[0]) | u32::from(v[1]) << 8 | u32::from(v[2]) << 16);
    if b.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some((be32(16)?, be32(20)?));
    }
    if b.starts_with(b"GIF8") {
        return Some((le16(6)?, le16(8)?));
    }
    if b.starts_with(b"RIFF") && b.get(8..12)? == b"WEBP" {
        return match b.get(12..16)? {
            b"VP8X" => Some((le24(24)? + 1, le24(27)? + 1)),
            b"VP8 " => Some((le16(26)? & 0x3fff, le16(28)? & 0x3fff)),
            b"VP8L" => {
                let v = u32::from_le_bytes(b.get(21..25)?.try_into().ok()?);
                Some(((v & 0x3fff) + 1, (v >> 14 & 0x3fff) + 1))
            }
            _ => None,
        };
    }
    if b.starts_with(&[0xff, 0xd8]) {
        let mut i = 2;
        loop {
            if *b.get(i)? != 0xff {
                return None;
            }
            match *b.get(i + 1)? {
                0xff => i += 1,
                0xc0..=0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf => return Some((be16(i + 7)?, be16(i + 5)?)),
                0x01 | 0xd0..=0xd8 => i += 2,
                _ => i += 2 + be16(i + 2)? as usize,
            }
        }
    }
    None
}

/// Keeps only what is safe to unpack.
fn usable(b: Vec<u8>) -> Result<Vec<u8>> {
    match size(&b) {
        Some((w, h)) if w > 0 && h > 0 && u64::from(w) * u64::from(h) <= MOST_PIXELS => Ok(b),
        _ => Err(Error::unsupported("This picture is damaged or too large to show.")),
    }
}

impl Repo {
    fn stored(&self, oid: &str) -> Result<Option<Vec<u8>>> {
        if oid.is_empty() || oid.bytes().all(|b| b == b'0') {
            return Ok(None);
        }
        usable(self.blob(oid, MOST_BYTES)?).map(Some)
    }

    fn on_disk(&self, p: &RepoPath) -> Result<Option<Vec<u8>>> {
        let mut b = Vec::new();
        files::open_file(self.root(), p)
            .and_then(|f| f.take(MOST_BYTES as u64 + 1).read_to_end(&mut b))
            .map_err(|e| Error::io("The picture could not be read", &e))?;
        if b.len() > MOST_BYTES {
            return Err(Error::unsupported("This picture is too large to show."));
        }
        usable(b).map(Some)
    }

    pub fn change_pictures(&self, f: &FileChange) -> Result<Pictures> {
        let old = if f.head_mode == 0 { None } else { self.stored(&f.head_oid)? };
        Ok(Pictures { old, new: if f.work_mode == 0 { None } else { self.on_disk(&f.path)? } })
    }

    pub fn review_pictures(&self, f: &ReviewFile) -> Result<Pictures> {
        match &f.source {
            Source::Commit(c) => self.change_pictures(c),
            Source::Point { old, new } => Ok(Pictures {
                old: old.as_ref().map_or(Ok(None), |e| self.stored(&e.oid))?,
                new: new.as_ref().map_or(Ok(None), |_| self.on_disk(&f.path))?,
            }),
        }
    }

    pub fn commit_pictures(&self, c: &Commit, f: &CommitFile) -> Result<Pictures> {
        let at = |c: &str, p: &RepoPath| usable(self.blob_at(c, p, MOST_BYTES)?).map(Some);
        let old = match (c.parents.first(), f.kind) {
            (None, _) | (_, FileKind::Added) => None,
            (Some(p), _) => at(p, f.old_path.as_ref().unwrap_or(&f.path))?,
        };
        Ok(Pictures { old, new: if f.kind == FileKind::Deleted { None } else { at(&c.id, &f.path)? } })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_are_read_and_bombs_refused() {
        let png =
            |w: u32, h: u32| [b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".as_slice(), &w.to_be_bytes(), &h.to_be_bytes()].concat();
        assert_eq!(size(&png(3, 7)), Some((3, 7)));
        assert_eq!(size(b"GIF89a\x05\x00\x09\x00"), Some((5, 9)));
        let jpeg = [0xff, 0xd8, 0xff, 0xe0, 0, 4, 1, 2, 0xff, 0xc0, 0, 17, 8, 0, 9, 0, 5];
        assert_eq!(size(&jpeg), Some((5, 9)));
        assert_eq!(size(b"RIFF....WEBPVP8X\x0a\0\0\0\0\0\0\0\x04\0\0\x08\0\0"), Some((5, 9)));
        assert!(usable(png(100, 100)).is_ok());
        for bad in
            [png(60_000, 60_000), png(0, 1), b"\xff\xd8\xff".to_vec(), b"version https://git-lfs".to_vec(), vec![]]
        {
            assert!(usable(bad).is_err());
        }
        // Cut off anywhere, it must not panic.
        for b in [&png(3, 7)[..], &jpeg[..], b"RIFF....WEBPVP8X\x0a\0\0\0\0\0\0\0\x04\0\0\x08\0\0"] {
            for n in 0..b.len() {
                let _ = size(&b[..n]);
            }
        }
    }
}
