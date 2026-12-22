//! Getting a repo onto this computer: clone or create.

use crate::error::{Error, Kind, Result};
use crate::git::{Cancel, Git, OnLine};
use crate::repo::Repo;
use std::path::Path;

/// Accepts normal git addresses, and `owner/name` for GitHub.
pub fn expand_url(typed: &str) -> String {
    let t = typed.trim();
    let part = |s: &str| {
        !s.is_empty()
            && !s.starts_with('.')
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
    };
    match t.split_once('/') {
        Some((a, b)) if part(a) && part(b) => format!("https://github.com/{t}"),
        _ => t.to_owned(),
    }
}

/// Refuses addresses that git would read as an option or as a command.
pub fn check_url(url: &str) -> Result<()> {
    let bad = url.is_empty()
        || url.starts_with('-')
        || url.contains("::")
        || url.chars().any(char::is_control);
    // ssh reads a host that starts with "-" as an option.
    let host = url.split_once("://").map_or(url, |(_, r)| r);
    let host = host
        .split(['/', ':'])
        .next()
        .unwrap_or("")
        .rsplit('@')
        .next()
        .unwrap_or("");
    if bad || host.starts_with('-') {
        return Err(Error::new(
            Kind::Invalid,
            "This is not an address that Perch can clone. Use one that starts with https:// or git@, or a folder.",
        ));
    }
    Ok(())
}

/// The folder name git would choose.
pub fn folder_name(url: &str) -> String {
    let u = url.trim().trim_end_matches('/');
    let u = u.strip_suffix(".git").unwrap_or(u);
    u.rsplit(['/', ':']).next().unwrap_or("").to_owned()
}

/// Clones into `dest`, which must be missing or empty. The second value is a
/// problem with submodules that did not stop the clone.
pub fn clone(
    url: &str,
    dest: &Path,
    cancel: &Cancel,
    on_line: OnLine<'_>,
) -> Result<(Repo, Option<Error>)> {
    check_url(url)?;
    let existed = dest.exists();
    if existed && std::fs::read_dir(dest).map_or(true, |mut d| d.next().is_some()) {
        return Err(Error::new(
            Kind::Invalid,
            "This folder already exists and is not empty. Choose another one.",
        ));
    }
    let parent = dest
        .parent()
        .ok_or_else(|| Error::new(Kind::Invalid, "Choose a folder to clone into."))?;
    std::fs::create_dir_all(parent)
        .map_err(|e| Error::io("The folder could not be created", &e))?;
    let r = Git::at(parent)
        .user(["clone", "--progress", "--", url])
        .arg(dest)
        .cancel(cancel)
        .with_progress(on_line);
    if let Err(e) = r {
        // Git cleans up after itself unless it was killed. The folder is new,
        // so everything in it came from this clone.
        if !existed && dest.exists() {
            let _ = std::fs::remove_dir_all(dest);
        }
        return Err(e);
    }
    let repo = Repo::open_ready(dest)?;
    let mut problem = None;
    if repo.root().join(".gitmodules").exists() {
        problem = repo
            .git()
            .user(["submodule", "update", "--init", "--recursive", "--progress"])
            .cancel(cancel)
            .with_progress(on_line)
            .err();
    }
    Ok((repo, problem))
}

/// Creates a new repo with a README, or turns an existing folder into one.
/// Existing files are never changed.
pub fn create(dir: &Path, readme: bool) -> Result<Repo> {
    if dir.join(".git").exists() {
        return Err(Error::new(
            Kind::Invalid,
            "This folder is already a git repo. Add it instead.",
        ));
    }
    std::fs::create_dir_all(dir).map_err(|e| Error::io("The folder could not be created", &e))?;
    let git = Git::at(dir);
    let default = git
        .quiet(["config", "--get", "init.defaultBranch"])
        .output()?;
    let branch = if default.ok() {
        default.text()
    } else {
        "main".into()
    };
    git.user(["init", "--quiet", &format!("--initial-branch={branch}")])
        .checked()?;
    if readme {
        let name = dir.file_name().unwrap_or_default().to_string_lossy();
        let f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(dir.join("README.md"));
        if let Ok(mut f) = f {
            use std::io::Write;
            f.write_all(format!("# {name}\n").as_bytes())
                .map_err(|e| Error::io("The README could not be written", &e))?;
        }
    }
    Repo::open_ready(dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses() {
        assert_eq!(
            expand_url("gtk-rs/gtk4-rs"),
            "https://github.com/gtk-rs/gtk4-rs"
        );
        assert_eq!(expand_url("../x"), "../x");
        assert_eq!(folder_name("git@github.com:a/b.git"), "b");
        for bad in [
            "",
            "--upload-pack=x",
            "ext::sh -c x",
            "ssh://-oProxyCommand=x/y",
            "-oProxyCommand=x:y",
            "git@-x:y",
            "a\nb",
        ] {
            assert!(check_url(bad).is_err(), "{bad}");
        }
        for good in [
            "https://github.com/a/b",
            "git@github.com:a/b",
            "/tmp/x",
            "file:///tmp/x",
        ] {
            check_url(good).unwrap();
        }
    }
}
