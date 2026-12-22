//! A list of changed files, used by all three views.

use crate::ui;
use adw::prelude::*;
use gtk::{gdk, gio, glib};
use perch_core::RepoPath;
use perch_core::history::FileKind;
use perch_core::status::Change;
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tick {
    Off,
    Some,
    On,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    New,
    Modified,
    Deleted,
    Renamed,
    Other,
    Conflict,
}

impl From<Change> for Kind {
    fn from(c: Change) -> Self {
        match c {
            Change::New => Self::New,
            Change::Modified => Self::Modified,
            Change::Deleted => Self::Deleted,
            Change::TypeChanged | Change::Submodule => Self::Other,
            Change::Conflicted(_) => Self::Conflict,
        }
    }
}

impl From<FileKind> for Kind {
    fn from(c: FileKind) -> Self {
        match c {
            FileKind::Added => Self::New,
            FileKind::Modified => Self::Modified,
            FileKind::Deleted => Self::Deleted,
            FileKind::Renamed => Self::Renamed,
            FileKind::TypeChanged => Self::Other,
        }
    }
}

impl Kind {
    /// A letter, a style and a word. The letter keeps this clear without colour.
    fn look(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Self::New => ("A", "kind-new", "New file"),
            Self::Modified => ("M", "kind-modified", "Changed"),
            Self::Deleted => ("D", "kind-deleted", "Deleted"),
            Self::Renamed => ("R", "kind-modified", "Renamed"),
            Self::Other => ("T", "kind-modified", "Type changed"),
            Self::Conflict => ("!", "kind-conflict", "Conflict"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileRow {
    pub path: RepoPath,
    pub kind: Kind,
    /// `None` hides the tick.
    pub tick: Option<Tick>,
    pub counts: Option<(usize, usize)>,
    /// How many warnings, and whether one is serious.
    pub warnings: (usize, bool),
    /// Finished files step back.
    pub done: bool,
}

impl FileRow {
    pub fn new(path: RepoPath, kind: Kind) -> Self {
        Self {
            path,
            kind,
            tick: None,
            counts: None,
            warnings: (0, false),
            done: false,
        }
    }
}

struct Widgets {
    root: gtk::Box,
    tick: gtk::CheckButton,
    name: gtk::Label,
    folder: gtk::Label,
    warn: gtk::Image,
    counts: gtk::Label,
    kind: gtk::Label,
    path: RefCell<Option<RepoPath>>,
    updating: Cell<bool>,
}

type PathAction = RefCell<Option<Box<dyn Fn(&RepoPath)>>>;
type MenuAction = RefCell<Option<Box<dyn Fn(&RepoPath, &gtk::Widget, gdk::Rectangle)>>>;

pub struct Inner {
    pub root: gtk::ScrolledWindow,
    pub list: gtk::ListView,
    store: gio::ListStore,
    selection: gtk::SingleSelection,
    filter: gtk::CustomFilter,
    find: Rc<RefCell<String>>,
    live: RefCell<Vec<Weak<Widgets>>>,
    quiet: Cell<bool>,
    selected: PathAction,
    ticked: PathAction,
    activated: PathAction,
    menu: MenuAction,
    /// What screen readers call the tick.
    tick_label: &'static str,
}

#[derive(Clone)]
pub struct FileList(Rc<Inner>);

impl std::ops::Deref for FileList {
    type Target = Inner;
    fn deref(&self) -> &Inner {
        &self.0
    }
}

fn read(o: &glib::Object) -> Option<FileRow> {
    let o = o.downcast_ref::<glib::BoxedAnyObject>()?;
    Some(o.borrow::<FileRow>().clone())
}

impl FileList {
    pub fn new(label: &str, tick_label: &'static str) -> Self {
        let store = gio::ListStore::new::<glib::BoxedAnyObject>();
        let find: Rc<RefCell<String>> = Rc::default();
        let f = find.clone();
        let filter = gtk::CustomFilter::new(move |o| {
            let f = f.borrow();
            f.is_empty()
                || read(o).is_some_and(|r| r.path.to_string().to_lowercase().contains(f.as_str()))
        });
        let filtered = gtk::FilterListModel::new(Some(store.clone()), Some(filter.clone()));
        let selection = gtk::SingleSelection::builder()
            .model(&filtered)
            .autoselect(false)
            .can_unselect(true)
            .build();
        let list = gtk::ListView::builder()
            .model(&selection)
            .css_classes(["files"])
            .build();
        list.update_property(&[gtk::accessible::Property::Label(label)]);
        let root = gtk::ScrolledWindow::builder()
            .child(&list)
            .vexpand(true)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .build();
        let me = Self(Rc::new(Inner {
            root,
            list,
            store,
            selection,
            filter,
            find,
            live: RefCell::default(),
            quiet: Cell::new(false),
            selected: RefCell::default(),
            ticked: RefCell::default(),
            activated: RefCell::default(),
            menu: RefCell::default(),
            tick_label,
        }));
        me.list.set_factory(Some(&me.factory()));
        let w = Rc::downgrade(&me.0);
        me.selection.connect_selected_item_notify(move |_| {
            if let Some(v) = w.upgrade()
                && !v.quiet.get()
                && let Some(p) = v.current()
                && let Some(f) = v.selected.borrow().as_ref()
            {
                f(&p);
            }
        });
        let w = Rc::downgrade(&me.0);
        me.list.connect_activate(move |_, at| {
            if let Some(v) = w.upgrade()
                && let Some(r) = v.selection.item(at).and_then(|o| read(&o))
                && let Some(f) = v.activated.borrow().as_ref()
            {
                f(&r.path);
            }
        });
        let keys = gtk::EventControllerKey::new();
        let w = Rc::downgrade(&me.0);
        keys.connect_key_pressed(move |_, key, _, _| {
            if key == gdk::Key::space
                && let Some(v) = w.upgrade()
                && let Some(p) = v.current()
                && let Some(f) = v.ticked.borrow().as_ref()
            {
                f(&p);
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        me.list.add_controller(keys);
        me
    }

    fn factory(&self) -> gtk::SignalListItemFactory {
        let f = gtk::SignalListItemFactory::new();
        let w = Rc::downgrade(&self.0);
        f.connect_setup(move |_, o| {
            let (Some(v), Some(item)) = (w.upgrade(), o.downcast_ref::<gtk::ListItem>()) else {
                return;
            };
            let ws = v.widgets();
            item.set_child(Some(&ws.root));
            v.live.borrow_mut().push(Rc::downgrade(&ws));
            // SAFETY: only read below, as the same type.
            unsafe { item.set_data("row", ws) };
        });
        let w = Rc::downgrade(&self.0);
        f.connect_bind(move |_, o| {
            let (Some(v), Some(item)) = (w.upgrade(), o.downcast_ref::<gtk::ListItem>()) else {
                return;
            };
            // SAFETY: set in setup with this type.
            let ws = unsafe { item.data::<Rc<Widgets>>("row").map(|p| p.as_ref().clone()) };
            if let (Some(ws), Some(r)) = (ws, item.item().and_then(|o| read(&o))) {
                v.load(&ws, &r);
                item.set_accessible_label(&describe(&r));
            }
        });
        f
    }

    /// Shows these files, which must be sorted by path. Rows that stay keep
    /// their place, and so does the selection.
    pub fn set_rows(&self, rows: Vec<FileRow>) {
        let current = self.current();
        self.quiet.set(true);
        let mut at = 0u32;
        let mut new = rows.into_iter().peekable();
        let mut batch: Vec<glib::BoxedAnyObject> = Vec::new();
        loop {
            let old = self.store.item(at).and_downcast::<glib::BoxedAnyObject>();
            let order = match (&old, new.peek()) {
                (None, None) => break,
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (Some(o), Some(n)) => o.borrow::<FileRow>().path.cmp(&n.path),
            };
            match order {
                std::cmp::Ordering::Greater => {
                    // Collect a run of new files and add them at once.
                    let limit = old.as_ref().map(|o| o.borrow::<FileRow>().path.clone());
                    while let Some(n) = new.next_if(|n| limit.as_ref().is_none_or(|l| n.path < *l))
                    {
                        batch.push(glib::BoxedAnyObject::new(n));
                    }
                    self.store.splice(at, 0, &batch);
                    at += batch.len() as u32;
                    batch.clear();
                }
                std::cmp::Ordering::Less => {
                    let mut n = 1;
                    let next = new.peek().map(|n| n.path.clone());
                    while let Some(o) = self
                        .store
                        .item(at + n)
                        .and_downcast::<glib::BoxedAnyObject>()
                    {
                        if next
                            .as_ref()
                            .is_some_and(|p| o.borrow::<FileRow>().path >= *p)
                        {
                            break;
                        }
                        n += 1;
                    }
                    self.store.splice(at, n, &[] as &[glib::Object]);
                }
                std::cmp::Ordering::Equal => {
                    if let (Some(o), Some(n)) = (old, new.next()) {
                        o.replace(n);
                    }
                    at += 1;
                }
            }
        }
        self.reload();
        match current {
            Some(p) if self.current().as_ref() == Some(&p) => {}
            Some(p) => drop(self.select(&p)),
            None => self.selection.set_selected(gtk::INVALID_LIST_POSITION),
        }
        self.quiet.set(false);
    }

    /// Marks a file as selected without calling back.
    pub fn select(&self, p: &RepoPath) -> bool {
        let was = self.quiet.replace(true);
        let at = (0..self.selection.n_items()).find(|i| {
            self.selection
                .item(*i)
                .and_then(|o| read(&o))
                .is_some_and(|r| r.path == *p)
        });
        self.selection
            .set_selected(at.unwrap_or(gtk::INVALID_LIST_POSITION));
        if let Some(at) = at {
            self.list.scroll_to(at, gtk::ListScrollFlags::NONE, None);
        }
        self.quiet.set(was);
        at.is_some()
    }

    pub fn first(&self) -> Option<RepoPath> {
        self.selection
            .item(0)
            .and_then(|o| read(&o))
            .map(|r| r.path)
    }

    /// The next file after `p` for which `want` is true, starting over at the end.
    pub fn next_after(&self, p: &RepoPath, want: impl Fn(&FileRow) -> bool) -> Option<RepoPath> {
        let rows: Vec<FileRow> = (0..self.selection.n_items())
            .filter_map(|i| self.selection.item(i).and_then(|o| read(&o)))
            .collect();
        let at = rows.iter().position(|r| r.path == *p)?;
        rows[at + 1..]
            .iter()
            .chain(&rows[..at])
            .find(|r| want(r))
            .map(|r| r.path.clone())
    }

    pub fn set_filter(&self, text: &str) {
        *self.find.borrow_mut() = text.trim().to_lowercase();
        self.filter.changed(gtk::FilterChange::Different);
    }

    pub fn connect_selected(&self, f: impl Fn(&RepoPath) + 'static) {
        *self.selected.borrow_mut() = Some(Box::new(f));
    }
    pub fn connect_ticked(&self, f: impl Fn(&RepoPath) + 'static) {
        *self.ticked.borrow_mut() = Some(Box::new(f));
    }
    pub fn connect_activated(&self, f: impl Fn(&RepoPath) + 'static) {
        *self.activated.borrow_mut() = Some(Box::new(f));
    }
    pub fn connect_menu(&self, f: impl Fn(&RepoPath, &gtk::Widget, gdk::Rectangle) + 'static) {
        *self.menu.borrow_mut() = Some(Box::new(f));
    }
}

fn describe(r: &FileRow) -> String {
    let mut s = format!("{}, {}", r.path, r.kind.look().2);
    if let Some((a, d)) = r.counts {
        s.push_str(&format!(", {a} added, {d} deleted"));
    }
    if r.warnings.0 > 0 {
        s.push_str(&format!(
            ", {}",
            ui::count(r.warnings.0, "warning", "warnings")
        ));
    }
    if r.done {
        s.push_str(", reviewed");
    }
    s
}

impl Inner {
    pub fn current(&self) -> Option<RepoPath> {
        self.selection
            .selected_item()
            .and_then(|o| read(&o))
            .map(|r| r.path)
    }

    fn row(&self, p: &RepoPath) -> Option<FileRow> {
        (0..self.store.n_items()).find_map(|i| {
            self.store
                .item(i)
                .and_then(|o| read(&o))
                .filter(|r| r.path == *p)
        })
    }

    fn reload(&self) {
        self.live.borrow_mut().retain(|w| w.strong_count() > 0);
        let live: Vec<_> = self
            .live
            .borrow()
            .iter()
            .filter_map(Weak::upgrade)
            .filter(|w| w.root.is_mapped())
            .collect();
        for w in live {
            let p = w.path.borrow().clone();
            if let Some(r) = p.and_then(|p| self.row(&p)) {
                self.load(&w, &r);
            }
        }
    }

    fn load(&self, w: &Widgets, r: &FileRow) {
        w.updating.set(true);
        *w.path.borrow_mut() = Some(r.path.clone());
        w.tick.set_visible(r.tick.is_some());
        w.tick.set_inconsistent(r.tick == Some(Tick::Some));
        w.tick.set_active(r.tick == Some(Tick::On));
        w.name.set_text(&r.path.file_name());
        let folder = r.path.folder();
        w.folder.set_text(&folder);
        w.folder.set_visible(!folder.is_empty());
        let (letter, style, word) = r.kind.look();
        w.kind.set_text(letter);
        w.kind.set_css_classes(&["kind", style]);
        w.kind.set_tooltip_text(Some(word));
        w.warn.set_visible(r.warnings.0 > 0);
        w.warn.set_css_classes(if r.warnings.1 {
            &["warning"]
        } else {
            &["dim-label"]
        });
        w.warn.set_tooltip_text(Some(&ui::count(
            r.warnings.0,
            "thing to look at",
            "things to look at",
        )));
        match r.counts {
            Some((a, d)) if a + d > 0 => {
                w.counts.set_markup(
                    &format!("<span class=\"a\">+{a}</span> \u{2212}{d}")
                        .replace(" class=\"a\"", ""),
                );
                w.counts.set_visible(true);
            }
            _ => w.counts.set_visible(false),
        }
        if r.done {
            w.root.add_css_class("done");
        } else {
            w.root.remove_css_class("done");
        }
        w.root.set_tooltip_text(Some(&r.path.to_string()));
        w.updating.set(false);
    }

    fn widgets(self: &Rc<Self>) -> Rc<Widgets> {
        let root = ui::row(8);
        let tick = gtk::CheckButton::builder()
            .valign(gtk::Align::Center)
            .focusable(false)
            .build();
        tick.update_property(&[gtk::accessible::Property::Label(self.tick_label)]);
        let texts = ui::column(0);
        texts.set_hexpand(true);
        texts.set_valign(gtk::Align::Center);
        let name = ui::label("", &["file-name"]);
        name.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        let folder = ui::label("", &["caption", "dim-label"]);
        folder.set_ellipsize(gtk::pango::EllipsizeMode::Start);
        texts.append(&name);
        texts.append(&folder);
        let warn = gtk::Image::from_icon_name("dialog-warning-symbolic");
        let counts = ui::label("", &["caption", "dim-label", "numeric"]);
        let kind = gtk::Label::builder()
            .css_classes(["kind"])
            .valign(gtk::Align::Center)
            .build();
        root.append(&tick);
        root.append(&texts);
        root.append(&warn);
        root.append(&counts);
        root.append(&kind);
        let w = Rc::new(Widgets {
            root,
            tick,
            name,
            folder,
            warn,
            counts,
            kind,
            path: RefCell::default(),
            updating: Cell::new(false),
        });
        let (me, ws) = (Rc::downgrade(self), Rc::downgrade(&w));
        w.tick.connect_toggled(move |_| {
            let (Some(v), Some(w)) = (me.upgrade(), ws.upgrade()) else {
                return;
            };
            if w.updating.get() {
                return;
            }
            let p = w.path.borrow().clone();
            if let (Some(p), Some(f)) = (p, v.ticked.borrow().as_ref()) {
                f(&p);
            }
        });
        let click = gtk::GestureClick::builder().button(3).build();
        let (me, ws) = (Rc::downgrade(self), Rc::downgrade(&w));
        click.connect_pressed(move |_, _, x, y| {
            let (Some(v), Some(w)) = (me.upgrade(), ws.upgrade()) else {
                return;
            };
            let p = w.path.borrow().clone();
            if let (Some(p), Some(f)) = (p, v.menu.borrow().as_ref()) {
                f(
                    &p,
                    w.root.upcast_ref(),
                    gdk::Rectangle::new(x as i32, y as i32, 1, 1),
                );
            }
        });
        w.root.add_controller(click);
        w
    }
}
