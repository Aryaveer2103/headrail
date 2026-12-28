//! History: commits, what they changed, and what can be done with them.

use crate::dialogs::{self, Question, Tone};
use crate::diff_pane::{DiffPane, images};
use crate::diff_view::Purpose;
use crate::file_list::{FileList, FileRow};
use crate::glyph;
use crate::graph_view::{GraphCell, Picture, Room};
use crate::shell::Split;
use crate::ui;
use crate::window::App;
use adw::prelude::*;
use gtk::subclass::prelude::ObjectSubclassIsExt;
use gtk::{gio, glib};
use headrail_core::branch::Merged;
use headrail_core::diff::{HUGE, LARGE};
use headrail_core::graph::{Lanes, Name, NameKind, Tips};
use headrail_core::history::{Commit, CommitFile, Start};
use headrail_core::{Cancel, Kind, RepoPath};
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;

/// Commits are read in pages of this size as the user scrolls.
const PAGE: usize = 300;
const MOST_FOUND: usize = 500;

struct Row {
    commit: Commit,
    /// Not on any server yet.
    new: bool,
    /// What was found by searching has gaps, so there is nothing to draw.
    graph: Option<Picture>,
    names: Vec<Name>,
}

struct Widgets {
    graph: GraphCell,
    subject: gtk::Label,
    /// Branches and tags, and how many more there are.
    chips: [gtk::Label; 2],
    more: gtk::Label,
    author: gtk::Label,
    hash: gtk::Label,
    when: gtk::Label,
}

/// The two groups of the list, in words.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Heads {
    /// Where the second group begins. 0 if there is only one.
    at: u32,
    first: String,
    hint: &'static str,
    second: String,
}

mod list {
    use super::*;
    use gtk::subclass::prelude::*;

    #[derive(Default)]
    pub struct Commits {
        pub rows: RefCell<Vec<glib::BoxedAnyObject>>,
        pub at: Cell<u32>,
    }
    #[glib::object_subclass]
    impl ObjectSubclass for Commits {
        const NAME: &'static str = "HeadrailCommits";
        type Type = super::Commits;
        type Interfaces = (gio::ListModel, gtk::SectionModel);
    }
    impl ObjectImpl for Commits {}
    impl ListModelImpl for Commits {
        fn item_type(&self) -> glib::Type {
            glib::BoxedAnyObject::static_type()
        }
        fn n_items(&self) -> u32 {
            self.rows.borrow().len() as u32
        }
        fn item(&self, i: u32) -> Option<glib::Object> {
            self.rows.borrow().get(i as usize).map(|o| o.clone().upcast())
        }
    }
    impl SectionModelImpl for Commits {
        fn section(&self, i: u32) -> (u32, u32) {
            let (n, at) = (self.n_items(), self.at.get());
            if i >= n {
                (n, u32::MAX)
            } else if at == 0 || at >= n {
                (0, n)
            } else if i < at {
                (0, at)
            } else {
                (at, n)
            }
        }
    }
}
glib::wrapper! {
    /// The commits of the list, in one or two groups.
    pub struct Commits(ObjectSubclass<list::Commits>) @implements gio::ListModel, gtk::SectionModel;
}

impl Commits {
    fn replace(&self, rows: Vec<Row>, at: u32) {
        let rows: Vec<_> = rows.into_iter().map(glib::BoxedAnyObject::new).collect();
        let n = rows.len() as u32;
        let old = self.imp().rows.replace(rows).len() as u32;
        self.imp().at.set(at);
        self.items_changed(0, old, n);
    }
    fn add(&self, rows: Vec<Row>) {
        let at = self.n_items();
        let n = rows.len() as u32;
        self.imp().rows.borrow_mut().extend(rows.into_iter().map(glib::BoxedAnyObject::new));
        self.items_changed(at, 0, n);
    }
    fn clear(&self) {
        self.replace(Vec::new(), 0);
    }
}

/// The graph so far. More rows are added at the end.
#[derive(Default)]
struct Graph {
    tips: Tips,
    lanes: Lanes,
    widest: u16,
    /// The last row, which gets to know the first one of the next page.
    last: Option<Picture>,
}

impl Graph {
    /// `gap` is a place where a line with words comes between two rows.
    fn rows(&mut self, list: Vec<Commit>, new: &HashSet<String>, draw: bool, gap: usize) -> Vec<Row> {
        let mut rows = Vec::with_capacity(list.len());
        for (i, commit) in list.into_iter().enumerate() {
            let hollow = new.contains(&commit.id);
            let graph = draw.then(|| {
                let row = Arc::new(self.lanes.push(&commit.id, &commit.parents));
                self.widest = self.widest.max(row.width());
                let above = self.last.take().filter(|_| i != gap || gap == 0);
                if let Some(up) = &above {
                    let _ = up.below.set(row.clone());
                }
                let p = Picture { row, above: above.map(|p| p.row), below: Arc::default(), hollow };
                self.last = Some(p.clone());
                p
            });
            rows.push(Row {
                new: hollow,
                graph,
                names: self.tips.names.get(&commit.id).cloned().unwrap_or_default(),
                commit,
            });
        }
        rows
    }
}

fn kind_of(n: &Name) -> &'static str {
    match n.kind {
        NameKind::Current => "The branch you are on",
        NameKind::Branch => "A branch",
        NameKind::Tag => "A tag",
        NameKind::Server => "A branch on the server, when Headrail last looked",
    }
}

/// How much room the columns after the message have.
const COLUMNS: [i32; 3] = [110, 74, 96];

pub struct History {
    pub split: Rc<Split>,
    /// For the click tests.
    #[cfg(debug_assertions)]
    pub side: gtk::Box,
    pub pane: DiffPane,
    pub search: gtk::SearchEntry,
    menu: gtk::MenuButton,
    /// The commit and its files on the left, the diff on the right.
    paned: gtk::Paned,
    files: FileList,
    store: Commits,
    selection: gtk::SingleSelection,
    list: gtk::ListView,
    stack: gtk::Stack,
    empty: gtk::Label,
    this: gtk::ToggleButton,
    every: gtk::ToggleButton,
    graph: RefCell<Graph>,
    room: Room,
    heads: Rc<RefCell<Heads>>,
    detail: gtk::Stack,
    subject: gtk::Label,
    body: gtk::Label,
    body_scroll: gtk::Box,
    /// Author, date and hash, where the list has no room for them.
    meta: gtk::Label,
    /// Reword, Split and Move to branch: only for commits that may change.
    change: [gtk::Button; 3],
    /// The branch on show, if it is not the current one.
    other: RefCell<Option<String>>,
    commit: RefCell<Option<Commit>>,
    /// The commits that may be cleaned up, newest first.
    pub own: RefCell<Vec<String>>,
    /// The one below them, which stays as it is.
    own_base: RefCell<Option<String>>,
    /// The commit to choose when the list was read again.
    next: RefCell<Option<String>>,
    commit_files: RefCell<Vec<CommitFile>>,
    /// What the list was made from, to skip needless work.
    made_from: RefCell<String>,
    end: Cell<bool>,
    loading: Cell<bool>,
    working: RefCell<Cancel>,
    showing: RefCell<Cancel>,
    diffing: RefCell<Cancel>,
    huge: RefCell<Option<RepoPath>>,
}

fn get(o: &glib::Object) -> Option<std::cell::Ref<'_, Row>> {
    o.downcast_ref::<glib::BoxedAnyObject>().map(glib::BoxedAnyObject::borrow)
}

fn factory(app: &Rc<App>) -> gtk::SignalListItemFactory {
    let f = gtk::SignalListItemFactory::new();
    let (room, meta) = (app.history.room.clone(), &app.history.meta);
    let app = Rc::downgrade(app);
    // Where there is little room, the details below have author and hash.
    let meta = meta.downgrade();
    f.connect_setup(move |_, o| {
        let Some(item) = o.downcast_ref::<gtk::ListItem>() else { return };
        let w = Rc::new(Widgets {
            graph: GraphCell::new(&room),
            subject: ui::label("", &[]),
            chips: [ui::label("", &[]), ui::label("", &[])],
            more: ui::label("", &["small", "faint"]),
            author: ui::label("", &["dim"]),
            hash: ui::label("", &["m", "faint"]),
            when: ui::label("", &["dim"]),
        });
        // Only a message that is cut off needs to be shown again.
        w.subject.set_has_tooltip(true);
        w.subject.connect_query_tooltip(|l, _, _, _, tip| {
            tip.set_text(Some(&l.text()));
            l.layout().is_ellipsized()
        });
        let words = ui::cell(gtk::Orientation::Horizontal, 8);
        words.set_hexpand(true);
        words.append(&w.subject);
        for c in &w.chips {
            c.set_max_width_chars(24);
            c.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
            c.set_valign(gtk::Align::Center);
            words.append(c);
        }
        words.append(&w.more);
        w.when.set_xalign(1.0);
        w.when.set_ellipsize(gtk::pango::EllipsizeMode::None);
        let all = ui::cell(gtk::Orientation::Horizontal, 0);
        all.append(&w.graph);
        all.append(&words);
        for (l, wide) in [&w.author, &w.hash, &w.when].into_iter().zip(COLUMNS) {
            l.set_size_request(wide, -1);
            l.set_max_width_chars(1);
            l.set_margin_start(12);
            all.append(l);
        }
        if let Some(meta) = meta.upgrade() {
            for l in [&w.author, &w.hash] {
                meta.bind_property("visible", l, "visible").invert_boolean().sync_create().build();
            }
        }
        // The date needs its room also where nothing else is left.
        w.when.set_max_width_chars(-1);
        item.set_child(Some(&all));
        // SAFETY: only read below, as the same type.
        unsafe { item.set_data("row", w) };
        let Some(app) = app.upgrade() else { return };
        let i = item.downgrade();
        app.connect_commit_row(&all, move || {
            let o = i.upgrade()?.item()?;
            get(&o).map(|r| r.commit.id.clone())
        });
        let click = gtk::GestureClick::builder().button(3).build();
        click.connect_pressed(glib::clone!(
            #[weak]
            app,
            #[weak]
            item,
            #[weak]
            all,
            move |_, _, x, y| {
                app.history.selection.set_selected(item.position());
                let place = gtk::gdk::Rectangle::new(x as i32, y as i32, 1, 1);
                app.pop_menu(&commit_menu(), all.upcast_ref(), place);
            }
        ));
        all.add_controller(click);
    });
    f.connect_bind(|_, o| {
        let Some(item) = o.downcast_ref::<gtk::ListItem>() else { return };
        // SAFETY: set in setup with this type.
        let w = unsafe { item.data::<Rc<Widgets>>("row").map(|p| p.as_ref().clone()) };
        let (Some(w), Some(o)) = (w, item.item()) else { return };
        let Some(r) = get(&o) else { return };
        let c = &r.commit;
        let when = ui::ago_short(c.when);
        w.subject.set_text(if c.subject.is_empty() { "(no message)" } else { &c.subject });
        w.author.set_text(&c.author);
        w.author.set_tooltip_text(Some(&format!("{} <{}>", c.author, c.email)));
        w.hash.set_text(c.short());
        w.when.set_text(&when);
        w.when.set_tooltip_text(Some(&exact(c.when)));
        w.graph.show(r.graph.as_ref());
        for (i, chip) in w.chips.iter().enumerate() {
            chip.set_visible(i < r.names.len());
            if let Some(n) = r.names.get(i) {
                let what = kind_of(n);
                chip.set_text(&n.name);
                chip.set_css_classes(if n.kind == NameKind::Current { &["ref", "me"] } else { &["ref"] });
                chip.set_tooltip_text(Some(&format!("{what}: {}", n.name)));
            }
        }
        let more = &r.names[r.names.len().min(w.chips.len())..];
        w.more.set_visible(!more.is_empty());
        w.more.set_text(&format!("+{}", more.len()));
        w.more.set_tooltip_text(Some(&more.iter().map(|n| n.name.as_str()).collect::<Vec<_>>().join("\n")));
        let mut text = format!("{}, {}, {when}", c.subject, c.author);
        for n in &r.names {
            let what = match n.kind {
                NameKind::Current => "current branch",
                NameKind::Branch => "branch",
                NameKind::Tag => "tag",
                NameKind::Server => "on the server",
            };
            text.push_str(&format!(", {what} {}", n.name));
        }
        if r.graph.is_some() && c.is_merge() {
            text.push_str(", joins branches");
        }
        if r.new {
            text.push_str(", not pushed");
        }
        item.set_accessible_label(&text);
    });
    f
}

fn exact(when: i64) -> String {
    let d = glib::DateTime::from_unix_local(when).and_then(|d| d.format("%-d %b %Y, %H:%M"));
    d.map(|d| d.to_string()).unwrap_or_default()
}

/// The line above each group. The lines of the graph go on behind it.
fn head_factory(app: &Rc<App>) -> gtk::SignalListItemFactory {
    let f = gtk::SignalListItemFactory::new();
    let (room, heads) = (app.history.room.clone(), app.history.heads.clone());
    let app = Rc::downgrade(app);
    f.connect_setup(move |_, o| {
        let Some(item) = o.downcast_ref::<gtk::ListHeader>() else { return };
        let line = ui::cell(gtk::Orientation::Horizontal, 0);
        line.add_css_class("group");
        line.append(&GraphCell::new(&room));
        line.append(&ui::label("", &["dim"]));
        let hint = ui::label("", &["faint"]);
        hint.set_margin_start(8);
        line.append(&hint);
        item.set_child(Some(&line));
        if let Some(app) = app.upgrade() {
            let i = item.downgrade();
            app.connect_commit_heading(&line, move || i.upgrade().map_or(0, |i| i.start() as usize));
        }
    });
    f.connect_bind(move |_, o| {
        let Some(item) = o.downcast_ref::<gtk::ListHeader>() else { return };
        let Some(line) = item.child() else { return };
        let (Some(cell), Some(hint)) =
            (line.first_child().and_downcast::<GraphCell>(), line.last_child().and_downcast::<gtk::Label>())
        else {
            return;
        };
        let Some(name) = hint.prev_sibling().and_downcast::<gtk::Label>() else { return };
        let h = heads.borrow();
        let second = item.start() > 0;
        name.set_text(if second { &h.second } else { &h.first });
        hint.set_text(if second { "" } else { h.hint });
        line.set_visible(!name.text().is_empty());
        let row = item.item().and_then(|o| get(&o).and_then(|r| r.graph.as_ref().map(|p| p.row.clone())));
        cell.pass(row.as_ref());
    });
    f
}

/// What can be done with a commit, for the button and for a right click.
fn commit_menu() -> gio::Menu {
    let m = gio::Menu::new();
    for part in [
        &[
            ("Revert\u{2026}", "win.revert"),
            ("Cherry-pick to the current branch\u{2026}", "win.cherry-pick"),
            ("New branch from here\u{2026}", "win.branch-here"),
        ][..],
        &[
            ("Reword\u{2026}", "win.reword"),
            ("Squash into the one below\u{2026}", "win.combine"),
            ("Split\u{2026}", "win.split"),
            ("Move up", "win.commit-newer"),
            ("Move down", "win.commit-older"),
        ],
        &[("Tag\u{2026}", "win.tag"), ("Delete a tag\u{2026}", "win.delete-tag")],
        &[("Copy hash", "win.copy-hash")],
    ] {
        let s = gio::Menu::new();
        part.iter().for_each(|(text, action)| s.append(Some(text), Some(action)));
        m.append_section(None, &s);
    }
    m
}

impl History {
    pub fn new() -> Self {
        let store: Commits = glib::Object::new();
        let selection = gtk::SingleSelection::builder().model(&store).autoselect(false).can_unselect(true).build();
        let list = gtk::ListView::builder().model(&selection).css_classes(["commits"]).build();
        ui::name(&list, "Commits");
        let scroll =
            gtk::ScrolledWindow::builder().child(&list).vexpand(true).hscrollbar_policy(gtk::PolicyType::Never).build();
        let empty = ui::text("", &["empty"]);
        empty.set_valign(gtk::Align::Start);
        let stack = gtk::Stack::builder().vexpand(true).build();
        stack.add_named(&scroll, Some("list"));
        stack.add_named(&empty, Some("empty"));
        let room = Room::default();
        let heads: Rc<RefCell<Heads>> = Rc::default();

        let this = gtk::ToggleButton::builder().active(true).css_classes(["m"]).build();
        let name = ui::label("", &["m"]);
        name.set_width_chars(4);
        name.set_max_width_chars(24);
        this.set_child(Some(&name));
        let every = gtk::ToggleButton::builder().label("All branches").group(&this).build();
        every.set_tooltip_text(Some("The commits of all branches, here and on the server"));
        let seg = ui::row(0);
        seg.add_css_class("seg");
        seg.set_valign(gtk::Align::Center);
        seg.append(&this);
        seg.append(&every);
        let pick = glyph::button("down", "Show another branch");
        pick.set_action_name(Some("win.history-branch"));
        let search = crate::changes::search_field("Message, author, hash or file");
        search.set_search_delay(250);
        search.set_hexpand(false);
        search.set_valign(gtk::Align::Center);
        search.set_size_request(120, -1);
        search.set_width_chars(9);
        search.set_max_width_chars(33);
        let space = ui::row(0);
        space.set_hexpand(true);
        let bar = ui::row(8);
        bar.add_css_class("head");
        bar.append(&seg);
        bar.append(&pick);
        bar.append(&space);
        bar.append(&search);
        let side = ui::column(0);
        side.append(&bar);
        side.append(&stack);

        let subject = ui::text("", &["commit-title"]);
        subject.set_selectable(true);
        subject.set_lines(4);
        subject.set_ellipsize(gtk::pango::EllipsizeMode::End);
        subject.set_hexpand(true);
        let body = ui::text("", &["dim"]);
        body.set_selectable(true);
        let body_scroll = ui::up_to(&body, 100);
        body_scroll.set_margin_top(3);
        let meta = ui::label("", &["faint"]);
        meta.set_selectable(true);
        meta.set_margin_top(3);
        meta.set_visible(false);
        let button = |label: &str, action: &str, tip: &str| {
            let b = gtk::Button::builder().label(label).action_name(action).tooltip_text(tip).build();
            b.set_valign(gtk::Align::Center);
            b
        };
        let change = [
            button("Reword", "win.reword", "Change the message"),
            button("Split", "win.split", "Make two commits of this one"),
            button("Move to branch", "win.move-to-branch", "Move this commit and all newer ones to a new branch"),
        ];
        let undo = button("Undo", "win.revert", "Make a new commit that takes this one back (git revert)");
        undo.add_css_class("txt");
        // Messages have an "Undo" too, which takes back the last action.
        ui::name(&undo, "Undo this commit");
        let menu = gtk::MenuButton::builder()
            .child(&glyph::new("more", 14))
            .css_classes(["sq"])
            .tooltip_text("More for this commit")
            .menu_model(&commit_menu())
            .valign(gtk::Align::Center)
            .build();
        ui::name(&menu, "More for this commit");
        let buttons = ui::row(5);
        buttons.set_margin_top(9);
        change.iter().for_each(|b| buttons.append(b));
        let space = ui::row(0);
        space.set_hexpand(true);
        buttons.append(&space);
        buttons.append(&undo);
        buttons.append(&menu);
        let back = glyph::button("back", "Back to the list (Esc)");
        back.add_css_class("back");
        back.set_valign(gtk::Align::Start);
        let line = ui::row(8);
        line.append(&back);
        line.append(&subject);
        let head = ui::column(0);
        head.add_css_class("commit-head");
        head.append(&line);
        head.append(&body_scroll);
        head.append(&meta);
        head.append(&buttons);

        let files = FileList::new("Files in this commit", "");
        files.root.set_size_request(-1, 60);
        let pane = DiffPane::new(Purpose::Read);
        pane.make_slim_with_place();
        let about = ui::column(0);
        about.add_css_class("panel");
        about.set_size_request(300, -1);
        about.append(&head);
        about.append(&files.root);
        let paned = gtk::Paned::builder()
            .start_child(&about)
            .end_child(&pane.root)
            .position(372)
            .resize_start_child(false)
            .shrink_start_child(false)
            .shrink_end_child(false)
            .vexpand(true)
            .build();
        let detail = gtk::Stack::new();
        detail.add_named(&gtk::Box::new(gtk::Orientation::Vertical, 0), Some("none"));
        detail.add_named(&paned, Some("commit"));
        detail.set_vexpand(true);
        let split = Split::new(&side, &detail, &back);
        split.stack_up();
        Self {
            split,
            #[cfg(debug_assertions)]
            side,
            pane,
            search,
            menu,
            paned,
            files,
            store,
            selection,
            list,
            stack,
            empty,
            this,
            every,
            graph: RefCell::default(),
            room,
            heads,
            detail,
            subject,
            body,
            body_scroll,
            meta,
            change,
            other: RefCell::default(),
            commit: RefCell::default(),
            own: RefCell::default(),
            own_base: RefCell::default(),
            next: RefCell::default(),
            commit_files: RefCell::default(),
            made_from: RefCell::default(),
            end: Cell::new(false),
            loading: Cell::new(false),
            working: RefCell::default(),
            showing: RefCell::default(),
            diffing: RefCell::default(),
            huge: RefCell::default(),
        }
    }

    /// Puts the files above the diff instead of next to it, and leaves only
    /// the message and the date in the list.
    pub fn set_narrow(&self, narrow: bool) {
        self.paned.set_orientation(if narrow { gtk::Orientation::Vertical } else { gtk::Orientation::Horizontal });
        self.paned.set_position(if narrow { 230 } else { 372 });
        self.meta.set_visible(narrow);
        if narrow {
            self.list.add_css_class("narrow");
        } else {
            self.list.remove_css_class("narrow");
        }
    }

    pub fn reset(&self) {
        for c in [&self.working, &self.showing, &self.diffing] {
            c.replace(Cancel::new()).cancel();
        }
        self.search.set_text("");
        self.other.replace(None);
        self.graph.take();
        self.commit.replace(None);
        self.own.replace(Vec::new());
        self.next.replace(None);
        self.commit_files.replace(Vec::new());
        self.made_from.replace(String::new());
        self.huge.replace(None);
        self.store.clear();
        self.own_base.replace(None);
        self.split.leave();
        self.files.set_rows(Vec::new());
        self.pane.say("");
        self.detail.set_visible_child_name("none");
        self.loading.set(false);
    }

    /// Whether the list is the graph of all branches.
    pub fn shows_all(&self) -> bool {
        self.every.is_active()
    }

    pub fn show_all(&self, on: bool) {
        if on { &self.every } else { &self.this }.set_active(true);
    }

    pub fn toggle_all(&self) {
        if self.every.is_active() { &self.this } else { &self.every }.set_active(true);
    }

    /// The commit below those that may change.
    pub fn is_own_base(&self, id: &str) -> bool {
        self.own_base.borrow().as_deref() == Some(id)
    }

    /// Reword and the like are only for commits that nobody else has.
    fn show_what_goes(&self) {
        let Some(c) = &*self.commit.borrow() else { return };
        let at = self.own.borrow().iter().position(|o| *o == c.id);
        for b in &self.change {
            b.set_visible(at.is_some());
        }
    }

    pub fn subject(&self, id: &str) -> Option<String> {
        let rows = (0..self.store.n_items()).filter_map(|i| self.store.item(i));
        rows.filter_map(|o| get(&o).filter(|r| r.commit.id == id).map(|r| r.commit.subject.clone())).next()
    }

    pub fn choose_next(&self, id: &str) {
        self.next.replace(Some(id.to_owned()));
    }

    fn from(&self) -> String {
        self.other.borrow().clone().unwrap_or_else(|| "HEAD".into())
    }
}

impl App {
    pub fn connect_history(self: &Rc<Self>) {
        let h = &self.history;
        h.list.set_factory(Some(&factory(self)));
        h.list.set_header_factory(Some(&head_factory(self)));
        let keys = gtk::EventControllerKey::new();
        keys.connect_key_pressed(glib::clone!(
            #[weak(rename_to = app)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, key, _, mods| {
                use gtk::gdk::{Key, ModifierType};
                if key == Key::Menu || (key == Key::F10 && mods.contains(ModifierType::SHIFT_MASK)) {
                    app.history.menu.popup();
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            }
        ));
        h.list.add_controller(keys);
        h.selection.connect_selected_item_notify(glib::clone!(
            #[weak(rename_to = app)]
            self,
            move |s| {
                let c = s.selected_item().and_then(|o| get(&o).map(|r| r.commit.clone()));
                let same = match (&c, &*app.history.commit.borrow()) {
                    (Some(a), Some(b)) => a.id == b.id,
                    _ => false,
                };
                if let Some(c) = c.filter(|_| !same) {
                    app.show_commit(c);
                }
            }
        ));
        h.every.connect_toggled(glib::clone!(
            #[weak(rename_to = app)]
            self,
            move |b| {
                let h = &app.history;
                app.settings.borrow_mut().all_branches = b.is_active();
                // Not the scroll position of the other list.
                h.store.clear();
                app.refresh_history();
            }
        ));
        let click = gtk::GestureClick::new();
        click.connect_released(glib::clone!(
            #[weak(rename_to = app)]
            self,
            move |_, _, _, _| {
                // After the list has chosen the row.
                glib::idle_add_local_once(move || app.history.split.enter_if_narrow());
            }
        ));
        h.list.add_controller(click);
        h.list.connect_activate(glib::clone!(
            #[weak(rename_to = app)]
            self,
            move |_, _| app.history.split.enter_if_narrow()
        ));
        h.files.connect_selected(glib::clone!(
            #[weak(rename_to = app)]
            self,
            move |p| app.show_commit_file(p)
        ));
        h.search.connect_search_changed(glib::clone!(
            #[weak(rename_to = app)]
            self,
            move |_| app.reload_history()
        ));
        if let Some(adj) = h.list.vadjustment() {
            adj.connect_value_changed(glib::clone!(
                #[weak(rename_to = app)]
                self,
                move |a| {
                    if a.value() + a.page_size() * 4.0 > a.upper() {
                        app.more_history();
                    }
                }
            ));
        }
        h.pane.load_anyway.connect_clicked(glib::clone!(
            #[weak(rename_to = app)]
            self,
            move |_| {
                if let Some(p) = app.history.pane.shown() {
                    app.history.huge.replace(Some(p.clone()));
                    app.show_commit_file(&p);
                }
            }
        ));
    }

    /// Reads the list again if something in it may be different.
    pub fn refresh_history(self: &Rc<Self>) {
        let h = &self.history;
        let Some(s) = self.session() else { return };
        if !self.is_showing("history") {
            return;
        }
        let st = s.status.borrow();
        let up = st.upstream.as_ref().map(|u| (u.ahead, u.behind));
        let every = h.every.is_active();
        let key = format!("{:?}{up:?}{:?}{:?}{every}", st.commit, h.other.borrow(), s.facts.borrow().last_fetch);
        let name = match &*h.other.borrow() {
            Some(b) => b.trim_start_matches("refs/heads/").trim_start_matches("refs/remotes/").to_owned(),
            None => st.branch().unwrap_or("This commit").to_owned(),
        };
        if let Some(l) = h.this.child().and_downcast::<gtk::Label>() {
            l.set_text(&name);
        }
        ui::name(&h.this, &format!("Only {name}"));
        h.this.set_tooltip_text(Some(&format!("Only the commits of {name}")));
        drop(st);
        if every && *h.made_from.borrow() == key {
            return self.refresh_graph();
        }
        if *h.made_from.borrow() != key {
            h.made_from.replace(key);
            self.reload_history();
        }
    }

    /// A branch that is not the current one may have moved.
    fn refresh_graph(self: &Rc<Self>) {
        let Some(s) = self.session() else { return };
        if self.history.loading.get() {
            return;
        }
        let app = self.clone();
        ui::spawn(async move {
            let repo = s.repo.clone();
            let now = ui::blocking(move || repo.tips()).await;
            let h = &app.history;
            if app.is_current(&s) && h.shows_all() && !h.loading.get() && now.is_ok_and(|t| t != h.graph.borrow().tips)
            {
                app.reload_history();
            }
        });
    }

    fn reload_history(self: &Rc<Self>) {
        self.read_history(HashSet::new());
    }

    /// `also` are commits that a search found by their files.
    fn read_history(self: &Rc<Self>, also: HashSet<String>) {
        let h = &self.history;
        let Some(s) = self.session() else { return };
        let cancel = Cancel::new();
        h.working.replace(cancel.clone()).cancel();
        h.loading.set(true);
        let text = h.search.text().trim().to_owned();
        let searching = !text.is_empty();
        // Keep as much as was loaded, so that the place in the list stays.
        let count = if searching { MOST_FOUND } else { PAGE.max(h.store.n_items() as usize).min(5000) };
        let (repo, from, stop, every) = (s.repo.clone(), h.from(), cancel.clone(), h.every.is_active());
        let (remote, second_look) = (s.facts.borrow().remote.clone(), !also.is_empty());
        let words = text.clone();
        ui::spawn(glib::clone!(
            #[weak(rename_to = app)]
            self,
            async move {
                let r = ui::blocking(move || {
                    let mut g = Graph { tips: repo.tips()?, ..Graph::default() };
                    let tips = g.tips.commits.clone();
                    let start = if every { Start::All(&tips) } else { Start::One(&from) };
                    let list = if searching {
                        repo.search_log(start, &text, &also, count, &stop)?
                    } else if every {
                        repo.log_all(&g.tips, 0, count, &stop)?
                    } else {
                        repo.log(&from, 0, count, &stop)?
                    };
                    let own =
                        if (from == "HEAD" || every) && !searching { repo.own_commits(&stop)? } else { Vec::new() };
                    let new = unsent_of(&repo, start, &stop);
                    let (list, heads) = in_groups(list, &new, remote.as_deref(), &own, searching);
                    let rows = g.rows(list, &new, !searching, heads.at as usize);
                    Ok((rows, own, g, heads))
                })
                .await;
                if cancel.is_cancelled() || !app.is_current(&s) {
                    return;
                }
                let h = &app.history;
                h.loading.set(false);
                match r {
                    Ok((list, own, graph, heads)) => {
                        h.room.set(graph.widest);
                        h.graph.replace(graph);
                        h.own_base.replace(own.last().and_then(|c| c.parents.first().cloned()));
                        h.own.replace(own.into_iter().map(|c| c.id).collect());
                        h.end.set(searching || list.len() < count);
                        app.history_arrived(list, searching, heads);
                        h.show_what_goes();
                        if searching && !second_look {
                            app.search_history_files(words, cancel);
                        }
                    }
                    Err(e) if e.kind == Kind::Cancelled => {}
                    Err(e) => {
                        h.store.clear();
                        h.empty.set_text(&e.message);
                        h.stack.set_visible_child_name("empty");
                    }
                }
            }
        ));
    }

    /// The slow half of a search. What it finds joins the list later.
    fn search_history_files(self: &Rc<Self>, text: String, cancel: Cancel) {
        let h = &self.history;
        let Some(s) = self.session() else { return };
        let (repo, from, every) = (s.repo.clone(), h.from(), h.every.is_active());
        let tips = h.graph.borrow().tips.commits.clone();
        if h.store.n_items() == 0 {
            h.empty.set_text("Looking at the files\u{2026}");
        }
        ui::spawn(glib::clone!(
            #[weak(rename_to = app)]
            self,
            async move {
                let stop = cancel.clone();
                let r = ui::blocking(move || {
                    let start = if every { Start::All(&tips) } else { Start::One(&from) };
                    repo.search_files(start, &text, MOST_FOUND, &stop)
                })
                .await;
                if cancel.is_cancelled() || !app.is_current(&s) {
                    return;
                }
                match r {
                    Ok(found) if !found.is_empty() => app.read_history(found),
                    _ => app.history.empty.set_text("Nothing found."),
                }
            }
        ));
    }

    fn history_arrived(self: &Rc<Self>, list: Vec<Row>, searching: bool, heads: Heads) {
        let h = &self.history;
        let keep = h.next.take().or_else(|| h.commit.borrow().as_ref().map(|c| c.id.clone()));
        let at = keep.and_then(|k| list.iter().position(|r| r.commit.id == k));
        let first = h.store.item(0).and_then(|o| get(&o).map(|r| r.commit.id.clone()));
        // Usually only new commits came on top. Then the rest stays in place.
        let added = first.and_then(|f| list.iter().position(|r| r.commit.id == f));
        let n = list.len();
        let place = h.list.vadjustment().map(|a| a.value());
        let at_group = heads.at;
        h.heads.replace(heads);
        h.store.replace(list, at_group);
        if n == 0 {
            h.empty.set_text(if searching {
                "Nothing found."
            } else {
                "No commits yet. Every commit you make is listed here."
            });
            self.show_no_commit();
        }
        h.stack.set_visible_child_name(if n == 0 { "empty" } else { "list" });
        match at {
            Some(i) => h.selection.set_selected(i as u32),
            None if n > 0 => h.selection.set_selected(0),
            None => {}
        }
        let (Some(a), Some(v)) = (h.list.vadjustment(), place) else { return };
        if added == Some(0) || (v < 1.0 && at.is_none_or(|i| i < 3)) {
            a.set_value(v);
            // The list puts its first commit at the top, not the line above
            // it, and does so only when it is laid out.
            let first = Cell::new(true);
            h.list.add_tick_callback(move |_, _| {
                if first.replace(false) {
                    return glib::ControlFlow::Continue;
                }
                a.set_value(v);
                glib::ControlFlow::Break
            });
        }
    }

    fn more_history(self: &Rc<Self>) {
        let h = &self.history;
        let Some(s) = self.session() else { return };
        if h.end.get() || h.loading.get() || h.store.n_items() == 0 {
            return;
        }
        h.loading.set(true);
        let skip = h.store.n_items() as usize;
        let cancel = h.working.borrow().clone();
        let (repo, from, stop, every) = (s.repo.clone(), h.from(), cancel.clone(), h.every.is_active());
        let mut g = h.graph.take();
        ui::spawn(glib::clone!(
            #[weak(rename_to = app)]
            self,
            async move {
                let r = ui::blocking(move || {
                    let tips = g.tips.commits.clone();
                    let start = if every { Start::All(&tips) } else { Start::One(&from) };
                    let list = if every {
                        repo.log_all(&g.tips, skip, PAGE, &stop)?
                    } else {
                        repo.log(&from, skip, PAGE, &stop)?
                    };
                    let new = unsent_of(&repo, start, &stop);
                    let last = list.len() < PAGE;
                    Ok((g.rows(list, &new, true, 0), last, g))
                })
                .await;
                if cancel.is_cancelled() || !app.is_current(&s) {
                    return;
                }
                let h = &app.history;
                h.loading.set(false);
                let Ok((list, last, g)) = r else {
                    // The lanes are gone with it, so the next page would not fit.
                    h.end.set(true);
                    return;
                };
                h.room.set(g.widest);
                h.graph.replace(g);
                h.end.set(last);
                h.store.add(list);
            }
        ));
    }

    fn show_no_commit(&self) {
        let h = &self.history;
        h.showing.replace(Cancel::new()).cancel();
        h.commit.replace(None);
        h.detail.set_visible_child_name("none");
    }

    fn show_commit(self: &Rc<Self>, c: Commit) {
        let h = &self.history;
        let Some(s) = self.session() else { return };
        h.subject.set_text(if c.subject.is_empty() { "(no message)" } else { &c.subject });
        h.body.set_text(&c.body);
        h.body_scroll.set_visible(!c.body.is_empty());
        h.meta.set_text(&format!("{}, {}, {}", c.author, exact(c.when), c.short()));
        h.detail.set_visible_child_name("commit");
        h.commit.replace(Some(c.clone()));
        h.show_what_goes();
        let cancel = Cancel::new();
        h.showing.replace(cancel.clone()).cancel();
        h.diffing.replace(Cancel::new()).cancel();
        let (repo, stop) = (s.repo.clone(), cancel.clone());
        ui::spawn(glib::clone!(
            #[weak(rename_to = app)]
            self,
            async move {
                let (r2, c2, stop2) = (repo.clone(), c.clone(), stop.clone());
                let r = ui::blocking(move || r2.commit_files(&c2, &stop2)).await;
                if cancel.is_cancelled() {
                    return;
                }
                let h = &app.history;
                let mut list = match r {
                    Ok(l) => l,
                    Err(e) => {
                        return h.pane.say(&e.message);
                    }
                };
                list.sort_by(|a, b| a.path.cmp(&b.path));
                h.files.set_rows(list.iter().map(|f| FileRow::new(f.path.clone(), f.kind.into())).collect());
                let first = list.first().map(|f| f.path.clone());
                h.commit_files.replace(list);
                match first {
                    Some(p) => {
                        h.files.select(&p);
                        app.show_commit_file(&p);
                    }
                    None => return h.pane.say("This commit changed no files."),
                }
                // Git has to read every file for this, so it comes later.
                let r = ui::blocking(move || repo.commit_counts(&c, &stop)).await;
                let h = &app.history;
                if let (Ok(n), false) = (r, cancel.is_cancelled()) {
                    let row = |f: &CommitFile| FileRow {
                        counts: n.get(&f.path).copied(),
                        ..FileRow::new(f.path.clone(), f.kind.into())
                    };
                    h.files.set_rows(h.commit_files.borrow().iter().map(row).collect());
                }
            }
        ));
    }

    fn show_commit_file(self: &Rc<Self>, p: &RepoPath) {
        let h = &self.history;
        let (Some(s), Some(c)) = (self.session(), h.commit.borrow().clone()) else { return };
        let Some(f) = h.commit_files.borrow().iter().find(|f| f.path == *p).cloned() else { return };
        let cancel = Cancel::new();
        h.diffing.replace(cancel.clone()).cancel();
        let limit = if h.huge.borrow().as_ref() == Some(p) { HUGE } else { LARGE };
        let (repo, p, stop) = (s.repo.clone(), p.clone(), cancel.clone());
        ui::spawn(glib::clone!(
            #[weak(rename_to = app)]
            self,
            async move {
                let old = f.old_path.clone();
                let r = ui::blocking(move || {
                    let d = repo.commit_diff(&c, &f, limit, &stop)?;
                    let i = images(&f.path, &d, || repo.commit_pictures(&c, &f));
                    Ok((d, i))
                })
                .await;
                if cancel.is_cancelled() {
                    return;
                }
                let pane = &app.history.pane;
                match r {
                    Ok((d, i)) => {
                        pane.show(&p, d);
                        if let Some(i) = i {
                            pane.show_images(i);
                        }
                        pane.clear_notes();
                        if let Some(o) = old {
                            let l = ui::label(&format!("Renamed from {o}"), &["note", "calm"]);
                            pane.notes.append(&l);
                        }
                    }
                    Err(e) if e.kind == Kind::Cancelled => {}
                    Err(e) => pane.show_error(&p, &e),
                }
            }
        ));
    }

    // --------------------------------------------------------------- actions

    pub async fn history_branch(self: Rc<Self>) {
        let Some(b) = self.pick_branch("Show the commits of", "", |_| true).await else { return };
        let full =
            if b.remote.is_some() { format!("refs/remotes/{}", b.name) } else { format!("refs/heads/{}", b.name) };
        self.history.other.replace((!b.current).then_some(full));
        self.history.this.set_active(true);
        self.history.search.set_text("");
        // Otherwise a commit that both branches have would stay chosen.
        self.show_no_commit();
        self.refresh_history();
    }

    pub fn back_to_own_history(&self) {
        self.history.other.replace(None);
    }

    pub fn picked(&self) -> Option<Commit> {
        self.history.commit.borrow().clone().filter(|_| self.is_showing("history"))
    }

    pub async fn revert(self: Rc<Self>) {
        let Some(c) = self.picked() else { return };
        let body = format!(
            "Headrail makes a new commit that takes back what \u{201c}{}\u{201d} did. The old commit stays in the history, so this is safe for commits that others already have.",
            c.subject
        );
        if !dialogs::confirm(&self, "Undo what this commit did?", &body, "Make the commit", Tone::Normal).await {
            return;
        }
        let r = self.act("Reverting", move |r, cache, cancel, on_line| r.revert(&c, cache, cancel, on_line)).await;
        self.after_replay(r, "Made a commit that takes it back").await;
    }

    pub async fn cherry_pick(self: Rc<Self>) {
        let Some(c) = self.picked() else { return };
        let Some(s) = self.session() else { return };
        let here = s.status.borrow().branch().unwrap_or("this commit").to_owned();
        let (repo, id) = (s.repo.clone(), c.id.clone());
        // If git cannot tell, it says so when it copies.
        if ui::blocking(move || repo.is_on_this_branch(&id)).await.unwrap_or(false) {
            let body = format!(
                "This commit is already on \u{201c}{here}\u{201d}. To copy a commit from somewhere else, first show \u{201c}All branches\u{201d} or another branch. To copy this one, switch to the branch that should get it."
            );
            dialogs::tell(&self, "Nothing to copy", &body).await;
            return;
        }
        let body =
            format!("\u{201c}{here}\u{201d} gets a new commit with the same changes as \u{201c}{}\u{201d}.", c.subject);
        if !dialogs::confirm(
            &self,
            &format!("Copy this commit to \u{201c}{here}\u{201d}?"),
            &body,
            "Copy it",
            Tone::Normal,
        )
        .await
        {
            return;
        }
        let r = self
            .act("Copying the commit", move |r, cache, cancel, on_line| r.cherry_pick(&c, cache, cancel, on_line))
            .await;
        self.after_replay(r, &format!("Copied to \u{201c}{here}\u{201d}")).await;
    }

    async fn after_replay(
        self: &Rc<Self>,
        r: headrail_core::Result<(Merged, Option<headrail_core::snapshot::Point>)>,
        done: &str,
    ) {
        match r {
            Ok((Merged::Conflicts, _)) => self.tell_conflicts(),
            Ok((Merged::AlreadyUpToDate, _)) => self.toast("This changes nothing here"),
            Ok(_) => {
                self.back_to_own_history();
                self.show_no_commit();
                self.refresh();
                self.toast(done);
            }
            Err(e) if e.kind == Kind::WouldOverwrite => self.offer_stash(&e, "").await,
            Err(e) => dialogs::show_error(self, &e).await,
        }
    }

    pub async fn tag_commit(self: Rc<Self>) {
        let (Some(c), Some(s)) = (self.picked(), self.session()) else { return };
        let send = adw::SwitchRow::builder().title("Push it to the server too").active(true).build();
        let remote = s.facts.borrow().remote.is_some();
        let group = dialogs::group(&[send.upcast_ref()]);
        let hint =
            format!("A tag is a name for one commit, such as a version. This is for \u{201c}{}\u{201d}.", c.subject);
        let q = Question {
            title: "Give this commit a tag",
            hint: &hint,
            label: "Name, for example v1.0.0",
            yes: "Create tag",
            extra: remote.then(|| group.upcast()),
            ..Default::default()
        };
        let repo = s.repo.clone();
        let check = move |t: &str| repo.check_tag_name(t).err().map(|e| e.message);
        let Some(name) = dialogs::ask_text(&self, q, check).await else { return };
        let send = remote && send.is_active();
        let r = self
            .act("Creating the tag", move |r, _, cancel, on_line| {
                r.create_tag(&name, &c.id, "")?;
                if send { r.push_tag(&name, cancel, on_line) } else { Ok(()) }
            })
            .await;
        self.history.made_from.replace(String::new());
        self.refresh();
        match r {
            Ok(()) => self.toast("Tag created"),
            Err(e) => dialogs::show_error(&self, &e).await,
        }
    }

    pub async fn delete_tag(self: Rc<Self>) {
        let Some(c) = self.picked() else { return };
        let name = match c.tags.as_slice() {
            [] => return self.toast("This commit has no tag"),
            [one] => one.clone(),
            many => {
                let ways: Vec<(&str, &str)> = many.iter().map(|t| (t.as_str(), t.as_str())).collect();
                match dialogs::choose(&self, "Delete which tag?", "", &ways).await {
                    Some(i) => many[i].clone(),
                    None => return,
                }
            }
        };
        if !dialogs::confirm(
            &self,
            &format!("Delete the tag \u{201c}{name}\u{201d}?"),
            "Only on this computer. If it is on the server, it stays there. The commit stays too.",
            "Delete",
            Tone::Danger,
        )
        .await
        {
            return;
        }
        let r = self.act("Deleting the tag", move |r, _, _, _| r.delete_tag(&name)).await;
        self.history.made_from.replace(String::new());
        self.refresh();
        if let Err(e) = r {
            dialogs::show_error(&self, &e).await;
        }
    }

    pub async fn branch_here(self: Rc<Self>) {
        if let Some(c) = self.picked() {
            self.new_branch(Some(c.id)).await;
        }
    }

    pub fn copy_hash(&self) {
        if let Some(c) = self.picked() {
            self.window.clipboard().set_text(&c.id);
            self.toast("Copied");
        }
    }
}

/// Commits that are on no server come first. Nothing on a server can have one
/// of them as its parent, so a child still never comes after its parent.
fn in_groups(
    list: Vec<Commit>,
    new: &HashSet<String>,
    remote: Option<&str>,
    own: &[Commit],
    searching: bool,
) -> (Vec<Commit>, Heads) {
    if searching {
        return (list, Heads::default());
    }
    let hint = if own.len() > 1 { "drag to reorder, drop one on another to squash" } else { "" };
    let Some(remote) = remote else {
        let first = if list.is_empty() { String::new() } else { "Only on this computer".to_owned() };
        return (list, Heads { first, hint, ..Heads::default() });
    };
    let here = list.iter().filter(|c| new.contains(&c.id)).count();
    // If some of them are further down than this page, the groups would lie.
    if here == 0 || here < new.len() {
        return (list, Heads::default());
    }
    let (mut first, rest): (Vec<Commit>, Vec<Commit>) = list.into_iter().partition(|c| new.contains(&c.id));
    let at = if rest.is_empty() { 0 } else { first.len() as u32 };
    first.extend(rest);
    (first, Heads { at, first: "Not pushed".into(), hint, second: format!("On {remote}") })
}

/// Without a server every commit would count, which says nothing.
fn unsent_of(repo: &headrail_core::Repo, from: Start<'_>, cancel: &Cancel) -> HashSet<String> {
    match repo.default_remote() {
        Ok(Some(_)) => repo.unpushed_from(from, MOST_FOUND, cancel).unwrap_or_default(),
        _ => HashSet::new(),
    }
}
