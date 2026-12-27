//! A list of changed files, used by all three views.

use crate::theme;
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
    /// For two workspaces next to each other.
    First,
    Second,
    Both,
    Same,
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
            Self::New => ("A", "letter-a", "New file"),
            Self::Modified => ("M", "letter-m", "Changed"),
            Self::Deleted => ("D", "letter-d", "Deleted"),
            Self::Renamed => ("R", "letter-m", "Renamed"),
            Self::Other => ("T", "letter-m", "Type changed"),
            Self::Conflict => ("U", "letter-m", "Conflict"),
            Self::First => ("1", "letter-m", "Changed only in the first"),
            Self::Second => ("2", "letter-m", "Changed only in the second"),
            Self::Both => ("\u{2260}", "letter-m", "Different in both"),
            Self::Same => ("=", "dim", "The same in both"),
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
        Self { path, kind, tick: None, counts: None, warnings: (0, false), done: false }
    }

    /// Conflicts come first, then everything by its path.
    pub fn place(&self) -> (bool, &RepoPath) {
        (self.kind != Kind::Conflict, &self.path)
    }
}

struct Widgets {
    root: gtk::Box,
    tick: gtk::CheckButton,
    path_label: gtk::Label,
    warn: gtk::Label,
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
    clicked: PathAction,
    menu: MenuAction,
    /// What screen readers call the tick.
    tick_label: &'static str,
}

#[derive(Clone)]
pub struct FileList(Rc<Inner>);

impl From<Rc<Inner>> for FileList {
    fn from(i: Rc<Inner>) -> Self {
        Self(i)
    }
}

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
            f.is_empty() || read(o).is_some_and(|r| r.path.to_string().to_lowercase().contains(f.as_str()))
        });
        let filtered = gtk::FilterListModel::new(Some(store.clone()), Some(filter.clone()));
        let selection = gtk::SingleSelection::builder().model(&filtered).autoselect(false).can_unselect(true).build();
        let list = gtk::ListView::builder().model(&selection).css_classes(["files"]).build();
        ui::name(&list, label);
        let root =
            gtk::ScrolledWindow::builder().child(&list).vexpand(true).hscrollbar_policy(gtk::PolicyType::Never).build();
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
            clicked: RefCell::default(),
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
        // Parts of the text have colours of their own.
        let w = Rc::downgrade(&me.0);
        adw::StyleManager::default().connect_dark_notify(move |_| {
            if let Some(v) = w.upgrade() {
                v.reload();
            }
        });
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

    /// For handlers that the list itself holds.
    pub fn weak(&self) -> Weak<Inner> {
        Rc::downgrade(&self.0)
    }

    /// Shows these files, which must be sorted by [`FileRow::place`]. Rows that stay keep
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
                (Some(o), Some(n)) => o.borrow::<FileRow>().place().cmp(&n.place()),
            };
            match order {
                std::cmp::Ordering::Greater => {
                    // Collect a run of new files and add them at once.
                    let limit = old.as_ref().map(|o| o.borrow::<FileRow>().clone());
                    while let Some(n) = new.next_if(|n| limit.as_ref().is_none_or(|l| n.place() < l.place())) {
                        batch.push(glib::BoxedAnyObject::new(n));
                    }
                    self.store.splice(at, 0, &batch);
                    at += batch.len() as u32;
                    batch.clear();
                }
                std::cmp::Ordering::Less => {
                    let mut n = 1;
                    let next = new.peek().cloned();
                    while let Some(o) = self.store.item(at + n).and_downcast::<glib::BoxedAnyObject>() {
                        if next.as_ref().is_some_and(|n| o.borrow::<FileRow>().place() >= n.place()) {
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
        let at = (0..self.selection.n_items())
            .find(|i| self.selection.item(*i).and_then(|o| read(&o)).is_some_and(|r| r.path == *p));
        self.selection.set_selected(at.unwrap_or(gtk::INVALID_LIST_POSITION));
        if let Some(at) = at {
            self.list.scroll_to(at, gtk::ListScrollFlags::NONE, None);
        }
        self.quiet.set(was);
        at.is_some()
    }

    pub fn first(&self) -> Option<RepoPath> {
        self.selection.item(0).and_then(|o| read(&o)).map(|r| r.path)
    }

    /// The next file after `p` for which `want` is true, starting over at the end.
    pub fn next_after(&self, p: &RepoPath, want: impl Fn(&FileRow) -> bool) -> Option<RepoPath> {
        let rows: Vec<FileRow> =
            (0..self.selection.n_items()).filter_map(|i| self.selection.item(i).and_then(|o| read(&o))).collect();
        let at = rows.iter().position(|r| r.path == *p)?;
        rows[at + 1..].iter().chain(&rows[..at]).find(|r| want(r)).map(|r| r.path.clone())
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
    /// Clicked with the mouse or a finger, but not on the tick.
    pub fn connect_clicked(&self, f: impl Fn(&RepoPath) + 'static) {
        *self.clicked.borrow_mut() = Some(Box::new(f));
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
        s.push_str(&format!(", {}", ui::count(r.warnings.0, "warning", "warnings")));
    }
    if r.done {
        s.push_str(", reviewed");
    }
    s
}

fn color(hex: u32, range: std::ops::Range<usize>) -> gtk::pango::AttrColor {
    let (r, g, b) = theme::wide(hex);
    let mut a = gtk::pango::AttrColor::new_foreground(r, g, b);
    a.set_start_index(range.start as u32);
    a.set_end_index(range.end as u32);
    a
}

/// The folder steps back, so that the name of the file is easy to find.
pub fn show_path(l: &gtk::Label, p: &RepoPath) {
    let (folder, name) = (p.folder(), p.file_name());
    let start = if folder.is_empty() { String::new() } else { format!("{folder}/") };
    let attrs = gtk::pango::AttrList::new();
    attrs.insert(color(theme::now().faint, 0..start.len()));
    l.set_text(&format!("{start}{name}"));
    l.set_attributes(Some(&attrs));
}

pub fn show_counts(l: &gtk::Label, added: usize, deleted: usize) {
    let one = format!("+{added}");
    let all = format!("{one} -{deleted}");
    let (c, attrs) = (theme::changed_now(), gtk::pango::AttrList::new());
    attrs.insert(color(c.add, 0..one.len()));
    attrs.insert(color(c.del, one.len()..all.len()));
    l.set_text(&all);
    l.set_attributes(Some(&attrs));
}

impl Inner {
    pub fn current(&self) -> Option<RepoPath> {
        self.selection.selected_item().and_then(|o| read(&o)).map(|r| r.path)
    }

    fn row(&self, p: &RepoPath) -> Option<FileRow> {
        (0..self.store.n_items()).find_map(|i| self.store.item(i).and_then(|o| read(&o)).filter(|r| r.path == *p))
    }

    fn reload(&self) {
        self.live.borrow_mut().retain(|w| w.strong_count() > 0);
        let live: Vec<_> = self.live.borrow().iter().filter_map(Weak::upgrade).filter(|w| w.root.is_mapped()).collect();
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
        show_path(&w.path_label, &r.path);
        let (letter, style, word) = r.kind.look();
        w.kind.set_text(letter);
        w.kind.set_css_classes(&["m", "letter", style]);
        w.kind.set_tooltip_text(Some(word));
        w.warn.set_visible(r.warnings.0 > 0);
        w.warn.set_css_classes(&["m", "warn"]);
        w.warn.set_tooltip_text(Some(&ui::count(r.warnings.0, "thing to look at", "things to look at")));
        match r.counts {
            Some((a, d)) if a + d > 0 => {
                show_counts(&w.counts, a, d);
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
        let root = ui::cell(gtk::Orientation::Horizontal, 8);
        let tick = gtk::CheckButton::builder().valign(gtk::Align::Center).focusable(false).build();
        ui::name(&tick, self.tick_label);
        let path_label = ui::label("", &["m", "path"]);
        path_label.set_hexpand(true);
        path_label.set_ellipsize(gtk::pango::EllipsizeMode::Start);
        let warn = ui::label("!", &[]);
        let counts = ui::label("", &["m", "counts"]);
        let kind = gtk::Label::new(None);
        root.append(&tick);
        root.append(&path_label);
        root.append(&warn);
        root.append(&counts);
        root.append(&kind);
        let w = Rc::new(Widgets {
            root,
            tick,
            path_label,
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
        let click = gtk::GestureClick::new();
        let (me, ws) = (Rc::downgrade(self), Rc::downgrade(&w));
        click.connect_released(move |_, _, _, _| {
            let (Some(v), Some(w)) = (me.upgrade(), ws.upgrade()) else { return };
            let p = w.path.borrow().clone();
            if let (Some(p), Some(f)) = (p, v.clicked.borrow().as_ref()) {
                // The list would choose the row after this, but by then it can
                // be hidden, as there is one panel at a time in a narrow window.
                let same = |i: &u32| v.selection.item(*i).and_then(|o| read(&o)).is_some_and(|r| r.path == p);
                if let Some(at) = (0..v.selection.n_items()).find(same) {
                    v.selection.set_selected(at);
                }
                f(&p);
            }
        });
        w.root.add_controller(click);
        let click = gtk::GestureClick::builder().button(3).build();
        let (me, ws) = (Rc::downgrade(self), Rc::downgrade(&w));
        click.connect_pressed(move |_, _, x, y| {
            let (Some(v), Some(w)) = (me.upgrade(), ws.upgrade()) else {
                return;
            };
            let p = w.path.borrow().clone();
            if let (Some(p), Some(f)) = (p, v.menu.borrow().as_ref()) {
                f(&p, w.root.upcast_ref(), gdk::Rectangle::new(x as i32, y as i32, 1, 1));
            }
        });
        w.root.add_controller(click);
        w
    }
}
