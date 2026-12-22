//! Which folders to watch for changes.

use crate::error::Result;
use crate::git::Cancel;
use crate::path::RepoPath;
use crate::repo::Repo;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

impl Repo {
    /// Every folder with files that git cares about, plus the places where git
    /// writes down branches and the current commit. Ignored folders such as
    /// `node_modules` are left out, as they can hold very many folders.
    pub fn watch_folders(&self, cancel: &Cancel) -> Result<BTreeSet<PathBuf>> {
        let out = self
            .git()
            .quiet([
                "ls-files",
                "-z",
                "--cached",
                "--others",
                "--exclude-standard",
            ])
            .cancel(cancel)
            .checked()?;
        let root = self.root();
        let mut all = BTreeSet::from([
            root.to_owned(),
            self.git_dir().to_owned(),
            self.common_dir().to_owned(),
        ]);
        let mut last = PathBuf::new();
        for p in out
            .stdout
            .split(|b| *b == 0)
            .filter(|p| !p.is_empty())
            .map(RepoPath::new)
        {
            let full = p.on_disk(root);
            let Some(mut dir) = full.parent() else {
                continue;
            };
            // Files of one folder come together, so most are skipped here.
            if dir == last {
                continue;
            }
            last = dir.to_owned();
            while dir.starts_with(root) && all.insert(dir.to_owned()) {
                let Some(up) = dir.parent() else { break };
                dir = up;
            }
        }
        for refs in ["refs/heads", "refs/remotes", "refs/tags"] {
            add_tree(&self.common_dir().join(refs), &mut all, 0);
        }
        all.retain(|d| std::fs::symlink_metadata(d).is_ok_and(|m| m.is_dir()));
        Ok(all)
    }
}

fn add_tree(dir: &Path, all: &mut BTreeSet<PathBuf>, depth: usize) {
    let Ok(list) = std::fs::read_dir(dir) else {
        return;
    };
    all.insert(dir.to_owned());
    if depth > 8 {
        return;
    }
    for e in list.flatten() {
        if e.file_type().is_ok_and(|t| t.is_dir()) {
            add_tree(&e.path(), all, depth + 1);
        }
    }
}
