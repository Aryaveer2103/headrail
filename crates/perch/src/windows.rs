//! All open windows. There is one program, and each repo is open in one window
//! at most. A window only ever knows its own repo.

use crate::dialogs::short;
use crate::picker::{Item, Picker};
use crate::settings::{OpenWindow, Settings};
use crate::window::App;
use adw::prelude::*;
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

/// Windows that close this close together were closed by one step, such as
/// logging out. All of them come back.
const TOGETHER: Duration = Duration::from_secs(2);

pub struct Windows {
    gtk: adw::Application,
    pub settings: Rc<RefCell<Settings>>,
    all: RefCell<Vec<Rc<App>>>,
    closed: RefCell<Vec<(Instant, OpenWindow)>>,
    /// While all windows close, the list of open ones stays as it is.
    quitting: Cell<bool>,
    started: Instant,
}

impl Windows {
    pub fn new(gtk: &adw::Application, started: Instant) -> Rc<Self> {
        Rc::new(Self {
            gtk: gtk.clone(),
            settings: Rc::new(RefCell::new(Settings::load(&Settings::file()))),
            all: RefCell::default(),
            closed: RefCell::default(),
            quitting: Cell::new(false),
            started,
        })
    }

    pub fn all(&self) -> Vec<Rc<App>> {
        self.all.borrow().clone()
    }

    /// The window in which this folder is open.
    pub fn with(&self, root: &Path) -> Option<Rc<App>> {
        self.all.borrow().iter().find(|a| a.session().is_some_and(|s| s.repo.root() == root)).cloned()
    }

    fn add(self: &Rc<Self>, size: Option<&OpenWindow>) -> Rc<App> {
        let app = App::new(self, &self.gtk, size, self.started);
        self.all.borrow_mut().push(app.clone());
        app
    }

    /// Perch was started, maybe while it runs already.
    pub fn activate(self: &Rc<Self>) {
        self.quitting.set(false);
        if let Some(a) = self.newest() {
            return a.window.present();
        }
        let s = self.settings.borrow();
        let mut list = s.windows.clone();
        if list.is_empty()
            && let Some(r) = &s.last_repo
        {
            list.push(OpenWindow { repo: r.clone(), ..OpenWindow::default() });
        }
        drop(s);
        if list.is_empty() {
            let a = self.add(None);
            a.start(None);
            return a.window.present();
        }
        for w in list {
            let a = self.add(Some(&w));
            a.start(Some(w.repo));
            a.window.present();
        }
    }

    /// The window that was used last.
    fn newest(&self) -> Option<Rc<App>> {
        let all = self.all.borrow();
        let active = self.gtk.active_window();
        all.iter().find(|a| active.as_ref() == Some(a.window.upcast_ref())).or(all.last()).cloned()
    }

    /// Opens a folder in a window of its own, or shows the window that has it.
    pub fn open(self: &Rc<Self>, path: PathBuf) {
        self.quitting.set(false);
        let path = path.canonicalize().unwrap_or(path);
        // A folder inside an open repo belongs to that repo's window.
        let root = path.ancestors().find(|p| p.join(".git").exists()).unwrap_or(&path);
        let a = self.with(root).unwrap_or_else(|| {
            // An empty window is better than one more.
            let empty = self.all.borrow().iter().find(|a| a.is_empty()).cloned();
            let a = empty.unwrap_or_else(|| self.add(None));
            a.start(Some(path.clone()));
            a
        });
        a.window.present();
    }

    /// Remembers what is open, so that a crash or a logout forgets nothing.
    pub fn remember(&self) {
        if !self.quitting.get() {
            self.settings.borrow_mut().windows = self.all.borrow().iter().filter_map(|a| a.as_open()).collect();
        }
    }

    /// A window is about to go away.
    pub fn closing(&self, app: &Rc<App>) {
        let now = Instant::now();
        let mut closed = self.closed.borrow_mut();
        closed.retain(|(t, _)| now - *t < TOGETHER);
        if let Some(w) = app.as_open() {
            closed.push((now, w));
        }
        self.all.borrow_mut().retain(|a| !Rc::ptr_eq(a, app));
        if self.quitting.get() {
            return;
        }
        if self.all.borrow().is_empty() {
            self.settings.borrow_mut().windows = closed.iter().map(|(_, w)| w.clone()).collect();
        } else {
            self.remember();
        }
    }

    /// Closes every window. If one is in the middle of something, none closes.
    pub fn quit(&self) {
        let all = self.all();
        if let Some(a) = all.iter().find(|a| a.is_busy()) {
            a.window.present();
            a.toast("Wait until this is done, or cancel it first");
            return;
        }
        self.remember();
        self.quitting.set(true);
        for a in all {
            a.close_dialogs();
            a.window.close();
        }
    }
}

impl App {
    /// Lets the user pick a repo for a new window.
    pub async fn new_window(self: Rc<Self>) {
        let Some(all) = self.windows() else { return };
        let here: Vec<PathBuf> = all.settings.borrow().repos.clone();
        let here: Vec<PathBuf> = here.into_iter().filter(|p| !self.has_open(p)).collect();
        if here.is_empty() {
            if let Some(p) = crate::dialogs::pick_folder(&self, "Open a repo in a new window", None).await {
                all.open(p);
            }
            return;
        }
        let picker = Picker::new("Find a repo", "Repos");
        picker.set_empty("No repos here", "Try another name.");
        let other = here.len();
        let mut items: Vec<Item> = here
            .iter()
            .map(|p| Item {
                title: name(p),
                detail: p.parent().map(short).unwrap_or_default(),
                icon: "folder-symbolic",
                note: if all.with(p).is_some() { "Open".into() } else { String::new() },
                ..Default::default()
            })
            .collect();
        items.push(Item { title: "Another folder\u{2026}".into(), icon: "folder-open-symbolic", ..Default::default() });
        picker.set_items(items);
        match self.pick_from("Open in a new window", "", &picker).await {
            Some(i) if i == other => {
                if let Some(p) = crate::dialogs::pick_folder(&self, "Open a repo in a new window", None).await {
                    all.open(p);
                }
            }
            Some(i) => all.open(here[i].clone()),
            None => {}
        }
    }

    fn has_open(&self, p: &Path) -> bool {
        self.session().is_some_and(|s| s.repo.root() == p)
    }
}

fn name(p: &Path) -> String {
    p.file_name().map_or_else(|| p.display().to_string(), |n| n.to_string_lossy().into_owned())
}

/// Runs `f` for each window that is open now.
pub fn each(windows: &std::rc::Weak<Windows>, f: impl Fn(&Rc<App>)) {
    if let Some(w) = windows.upgrade() {
        w.all().iter().for_each(f);
    }
}
