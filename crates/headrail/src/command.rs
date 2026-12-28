//! `headrail checkpoint --agent NAME`, which agents run before each prompt.
//!
//! It must never get in the agent's way: it opens no window, prints nothing,
//! gives up after a few seconds, and always succeeds. The agent sends the
//! user's prompt along; it is thrown away unread.

use crate::settings::{Settings, old_state_dir, state_dir};
use headrail_core::repo::Opened;
use headrail_core::snapshot::IdCache;
use headrail_core::{Cancel, Kind, Repo};
use serde::{Deserialize, Serialize};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

/// Agents wait for this, so a huge repo goes without a checkpoint instead.
const LONGEST: Duration = Duration::from_secs(5);

/// Why the last automatic checkpoint is missing. The app shows it.
#[derive(Serialize, Deserialize)]
struct Failure {
    problem: String,
}

/// The second one is from an entry that still starts the old Perch.
fn notes_of(repo: &Repo) -> [PathBuf; 2] {
    [state_dir(), old_state_dir()].map(|d| d.join("automatic").join(format!("{}.json", repo.id())))
}

pub fn last_problem(repo: &Repo) -> Option<String> {
    let data = notes_of(repo).iter().find_map(|f| std::fs::read(f).ok())?;
    serde_json::from_slice::<Failure>(&data).ok().map(|f| f.problem)
}

fn remember(repo: &Repo, problem: Option<String>) {
    let [file, old] = notes_of(repo);
    let _ = std::fs::remove_file(old);
    let Some(problem) = problem else {
        let _ = std::fs::remove_file(file);
        return;
    };
    if let (Some(dir), Ok(data)) = (file.parent(), serde_json::to_vec(&Failure { problem })) {
        let _ = std::fs::create_dir_all(dir);
        let _ = std::fs::write(&file, data);
    }
}

/// Handles the command, if this is one.
pub fn run(args: &[OsString]) -> bool {
    if args.first().is_none_or(|a| a != "checkpoint") {
        return false;
    }
    std::panic::set_hook(Box::new(|_| {}));
    // An agent could wait until someone takes the prompt.
    std::thread::spawn(|| std::io::copy(&mut std::io::stdin().lock(), &mut std::io::sink()));
    let agent = args.iter().skip_while(|a| *a != "--agent").nth(1).map(|a| a.to_string_lossy().into_owned());
    let only_chosen = args.iter().any(|a| a == "--only-chosen");
    let cancel = Cancel::new();
    let (done, wait) = mpsc::channel();
    let stop = cancel.clone();
    std::thread::spawn(move || {
        save(&agent.unwrap_or_default(), only_chosen, &stop);
        let _ = done.send(());
    });
    if wait.recv_timeout(LONGEST) == Err(mpsc::RecvTimeoutError::Timeout) {
        // Ends the git programs that still run.
        cancel.cancel();
        let _ = wait.recv_timeout(Duration::from_secs(1));
    }
    true
}

fn save(agent: &str, only_chosen: bool, cancel: &Cancel) {
    let settings = Settings::now();
    let Some(repo) = std::env::current_dir().ok().and_then(|here| open(&here, &settings)) else { return };
    if only_chosen && !settings.agent_checkpoints.contains(repo.common_dir()) {
        return;
    }
    let in_use = settings.compare_with.get(repo.root()).map(String::as_str);
    let r = repo.automatic_checkpoint(agent, in_use, &IdCache::default(), cancel);
    remember(
        &repo,
        r.err().map(|e| match e.kind {
            Kind::Cancelled => "It took too long, and Headrail does not keep your agent waiting.".to_owned(),
            _ => e.message,
        }),
    );
}

/// Only if the user agreed to the programs in the repo's settings, if any.
fn open(here: &Path, settings: &Settings) -> Option<Repo> {
    let ready = |trusted: Option<&str>| match Repo::open(here, trusted) {
        Ok(Opened::Ready(r)) => Some(r),
        _ => None,
    };
    ready(None).or_else(|| {
        let root = here.ancestors().find(|p| p.join(".git").exists())?;
        ready(Some(settings.trusted.get(root)?))
    })
}
