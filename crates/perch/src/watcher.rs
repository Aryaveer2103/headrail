//! Tells the window when files change, so that nobody has to press refresh.

use notify::{Config, Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher as _};
use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Touched {
    Something,
    /// Folders came or went, so the list of watched folders is out of date.
    Folders,
}

struct Inner {
    watcher: Option<RecommendedWatcher>,
    folders: BTreeSet<PathBuf>,
    /// Not every folder could be watched.
    partly: bool,
}

/// Cheap to copy, and can be updated from another thread.
#[derive(Clone)]
pub struct Watcher(Arc<Mutex<Inner>>);

/// More folders than this are not watched. Linux shares its limit between all
/// programs of a user, and Perch should not use it up.
const MOST: usize = 30_000;

impl Watcher {
    pub fn new(tell: async_channel::Sender<Touched>) -> Self {
        let on_event = move |e: notify::Result<Event>| {
            // The channel holds one message. If it is full, a refresh is due anyway.
            if let Some(t) = e.map_or(Some(Touched::Folders), |e| sort(&e)) {
                if t == Touched::Folders {
                    let _ = tell.force_send(t);
                } else {
                    let _ = tell.try_send(t);
                }
            }
        };
        let watcher =
            RecommendedWatcher::new(on_event, Config::default().with_follow_symlinks(false)).ok();
        Self(Arc::new(Mutex::new(Inner {
            partly: watcher.is_none(),
            watcher,
            folders: BTreeSet::new(),
        })))
    }

    /// Watches exactly these folders. Returns whether new ones were added.
    pub fn set(&self, want: BTreeSet<PathBuf>) -> bool {
        let Ok(mut me) = self.0.lock() else {
            return false;
        };
        let me = &mut *me;
        let Some(w) = me.watcher.as_mut() else {
            return false;
        };
        for gone in me.folders.difference(&want) {
            // Fails when the folder was deleted, which is fine.
            let _ = w.unwatch(gone);
        }
        me.partly = want.len() > MOST;
        let mut now: BTreeSet<PathBuf> = me.folders.intersection(&want).cloned().collect();
        let mut added = false;
        for new in want {
            if now.contains(&new) || now.len() >= MOST {
                continue;
            }
            match w.watch(&new, RecursiveMode::NonRecursive) {
                Ok(()) => {
                    added = true;
                    now.insert(new);
                }
                Err(_) if !new.exists() => {}
                Err(_) => {
                    me.partly = true;
                    break;
                }
            }
        }
        me.folders = now;
        added
    }

    /// Some changes will be missed, so look again from time to time.
    pub fn is_partial(&self) -> bool {
        self.0.lock().is_ok_and(|m| m.partly)
    }
}

/// Reading files is no news, and neither are git's own lock files.
fn sort(e: &Event) -> Option<Touched> {
    if e.need_rescan() {
        return Some(Touched::Folders);
    }
    if matches!(e.kind, EventKind::Access(_)) {
        return None;
    }
    if !e.paths.is_empty()
        && e.paths.iter().all(|p| {
            p.extension() == Some(OsStr::new("lock"))
                && p.components().any(|c| c.as_os_str() == ".git")
        })
    {
        return None;
    }
    let came_or_went = matches!(
        e.kind,
        EventKind::Create(_)
            | EventKind::Remove(_)
            | EventKind::Modify(notify::event::ModifyKind::Name(_))
    );
    let folder = came_or_went && e.paths.iter().any(|p| p.is_dir() || !p.exists());
    Some(if folder {
        Touched::Folders
    } else {
        Touched::Something
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn wait(rx: &async_channel::Receiver<Touched>) -> Option<Touched> {
        for _ in 0..100 {
            if let Ok(t) = rx.try_recv() {
                return Some(t);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        None
    }

    #[test]
    fn reports_edits_but_not_reads() {
        let d = std::env::temp_dir().join(format!("perch-watch-{}", std::process::id()));
        std::fs::create_dir_all(d.join("a")).unwrap();
        std::fs::write(d.join("a/f"), "1").unwrap();
        let (tx, rx) = async_channel::bounded(1);
        let w = Watcher::new(tx);
        assert!(w.set(BTreeSet::from([d.clone(), d.join("a"), d.join("missing")])));
        assert!(!w.is_partial());
        std::fs::read(d.join("a/f")).unwrap();
        std::thread::sleep(Duration::from_millis(60));
        assert_eq!(rx.try_recv().ok(), None);
        std::fs::write(d.join("a/f"), "2").unwrap();
        assert_eq!(wait(&rx), Some(Touched::Something));
        std::thread::sleep(Duration::from_millis(60));
        while rx.try_recv().is_ok() {}
        std::fs::create_dir(d.join("b")).unwrap();
        assert_eq!(wait(&rx), Some(Touched::Folders));
        std::fs::remove_dir_all(d).unwrap();
    }
}
