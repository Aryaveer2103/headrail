//! Git object ids, computed without starting git.

use crate::repo::hex;
use sha1::Sha1;
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{self, Read};

/// The id git would give this content.
pub fn id(sha256: bool, kind: &str, content: &[u8]) -> String {
    let header = format!("{kind} {}\0", content.len());
    if sha256 {
        hex(&Sha256::new()
            .chain_update(header)
            .chain_update(content)
            .finalize())
    } else {
        hex(&Sha1::new()
            .chain_update(header)
            .chain_update(content)
            .finalize())
    }
}

/// Hashes an open file in pieces. Fails if its size changes while reading.
pub fn id_of_file(sha256: bool, file: &mut File, size: u64) -> io::Result<String> {
    fn go<D: Digest>(mut h: D, file: &mut File, size: u64) -> io::Result<String> {
        h.update(format!("blob {size}\0"));
        let mut buf = vec![0u8; 128 * 1024];
        let mut seen = 0u64;
        loop {
            match file.read(&mut buf)? {
                0 => break,
                n => {
                    seen += n as u64;
                    h.update(&buf[..n]);
                }
            }
        }
        if seen != size {
            return Err(io::Error::other("the file changed while it was being read"));
        }
        Ok(hex(&h.finalize()))
    }
    if sha256 {
        go(Sha256::new(), file, size)
    } else {
        go(Sha1::new(), file, size)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn ids_match_git() {
        assert_eq!(
            super::id(false, "tree", b""),
            "4b825dc642cb6eb9a060e54bf8d69288fbee4904"
        );
        assert_eq!(
            super::id(false, "blob", b"hello\n"),
            "ce013625030ba8dba906f756967f9e9ca394464a"
        );
        assert_eq!(
            super::id(true, "tree", b""),
            "6ef19b41225c5369f1c104d45d8d85efa9b057b53b14b4b9b939dd74decc5321"
        );
    }
}
