//! What Perch remembers between runs. Plain JSON in the user's config folder.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Theme {
    #[default]
    System,
    Light,
    Dark,
}

/// A window to open again at the next start.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct OpenWindow {
    pub repo: PathBuf,
    pub width: i32,
    pub height: i32,
    pub maximized: bool,
}

impl Default for OpenWindow {
    fn default() -> Self {
        Self { repo: PathBuf::new(), width: 1180, height: 760, maximized: false }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub repos: Vec<PathBuf>,
    pub last_repo: Option<PathBuf>,
    /// What was open when Perch was closed.
    pub windows: Vec<OpenWindow>,
    /// Repos whose own programs the user agreed to, with what was agreed.
    pub trusted: BTreeMap<PathBuf, String>,
    pub width: i32,
    pub height: i32,
    pub maximized: bool,
    pub sidebar: i32,
    pub theme: Theme,
    pub side_by_side: bool,
    /// History shows all branches and not only the current one.
    pub all_branches: bool,
    /// Blue and orange instead of green and red.
    pub other_colors: bool,
    pub editor: String,
    pub terminal: String,
    pub clone_folder: Option<PathBuf>,
    /// For each repo: the checkpoint that Review compares with.
    pub compare_with: BTreeMap<PathBuf, String>,
    /// The git folders of repos that get a checkpoint when an agent starts whose
    /// settings are the same for all repos.
    pub agent_checkpoints: BTreeSet<PathBuf>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            repos: Vec::new(),
            last_repo: None,
            windows: Vec::new(),
            trusted: BTreeMap::new(),
            width: 1180,
            height: 760,
            maximized: false,
            sidebar: crate::shell::SIDE,
            theme: Theme::System,
            side_by_side: false,
            all_branches: false,
            other_colors: false,
            editor: String::new(),
            terminal: String::new(),
            clone_folder: None,
            compare_with: BTreeMap::new(),
            agent_checkpoints: BTreeSet::new(),
        }
    }
}

impl Settings {
    pub fn file() -> PathBuf {
        gtk::glib::user_config_dir().join("perch/settings.json")
    }

    /// Falls back to defaults if the file is missing or damaged. A damaged file
    /// is kept next to the new one.
    pub fn load(file: &Path) -> Self {
        let Ok(data) = std::fs::read(file) else {
            return Self::default();
        };
        serde_json::from_slice(&data).unwrap_or_else(|_| {
            let _ = std::fs::rename(file, file.with_extension("json.damaged"));
            Self::default()
        })
    }

    /// Reads them and leaves the file alone, also when it is damaged.
    pub fn peek(file: &Path) -> Self {
        std::fs::read(file).ok().and_then(|d| serde_json::from_slice(&d).ok()).unwrap_or_default()
    }

    pub fn save(&self, file: &Path) -> std::io::Result<()> {
        let dir = file.parent().unwrap_or(Path::new("."));
        std::fs::create_dir_all(dir)?;
        let temp = file.with_extension("json.new");
        let mut f = std::fs::File::create(&temp)?;
        f.write_all(&serde_json::to_vec_pretty(self)?)?;
        f.sync_all()?;
        std::fs::rename(temp, file)
    }

    /// Puts a repo first in the list.
    pub fn remember(&mut self, repo: &Path) {
        if !self.repos.iter().any(|r| r == repo) {
            self.repos.push(repo.to_owned());
        }
        self.last_repo = Some(repo.to_owned());
    }

    pub fn forget(&mut self, repo: &Path) {
        self.repos.retain(|r| r != repo);
        self.trusted.remove(repo);
        self.compare_with.remove(repo);
        self.windows.retain(|w| w.repo != repo);
        if self.last_repo.as_deref() == Some(repo) {
            self.last_repo = None;
        }
    }
}

pub fn state_dir() -> PathBuf {
    let base = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| gtk::glib::home_dir().join(".local/state"));
    base.join("perch")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn survives_damage_and_missing_fields() {
        let d = std::env::temp_dir().join(format!("perch-settings-{}", std::process::id()));
        let f = d.join("a/settings.json");
        assert_eq!(Settings::load(&f), Settings::default());
        let mut s = Settings::default();
        s.remember(Path::new("/x"));
        s.save(&f).unwrap();
        assert_eq!(Settings::load(&f), s);
        std::fs::write(&f, r#"{"theme":"dark"}"#).unwrap();
        assert_eq!(Settings::load(&f).theme, Theme::Dark);
        std::fs::write(&f, "{").unwrap();
        assert_eq!(Settings::load(&f), Settings::default());
        assert!(d.join("a/settings.json.damaged").exists());
        std::fs::remove_dir_all(d).unwrap();
    }
}
