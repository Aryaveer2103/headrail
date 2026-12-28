//! The frame around all views: the bar at the top, the list of views and
//! branches at the side, the line at the foot, and the split into a list and
//! what it shows.

use crate::glyph;
use crate::ui;
use adw::prelude::*;
use gtk::{gio, glib, pango};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// How much room there is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Room {
    #[default]
    Wide,
    /// The views are shown as icons only.
    Medium,
    /// One panel at a time.
    Narrow,
}

/// A button in the top bar that says what is open and lets you change it.
pub struct Pick {
    pub button: gtk::MenuButton,
    what: &'static str,
    name: gtk::Label,
}

impl Pick {
    fn new(what: &'static str, icon: Option<&str>, class: &str) -> Self {
        let name = ui::label("", &[class]);
        let line = ui::row(7);
        if let Some(i) = icon {
            let g = glyph::new(i, 14);
            g.add_css_class("dim");
            line.append(&g);
        }
        line.append(&name);
        let g = glyph::new("down", 11);
        g.add_css_class("faint");
        line.append(&g);
        let button = gtk::MenuButton::builder().child(&line).css_classes(["pick"]).valign(gtk::Align::Center).build();
        Self { button, what, name }
    }

    pub fn set(&self, name: &str) {
        self.name.set_text(name);
        self.button.set_tooltip_text(Some(name));
        ui::name(&self.button, &format!("{}: {name}", self.what));
    }
}

pub struct TopBar {
    pub root: gtk::WindowHandle,
    pub repo: Pick,
    pub branch: Pick,
    slash: gtk::Label,
    pub go_to: gtk::MenuButton,
    go_to_words: [gtk::Label; 2],
    pub fetch: gtk::Button,
    pub fetch_when: gtk::Label,
    /// Push, Pull or Publish, when there is something to do.
    pub next: gtk::Button,
    pub next_word: gtk::Label,
    pub next_count: gtk::Label,
}

impl TopBar {
    pub fn new() -> Self {
        let repo = Pick::new("Current repo", None, "b");
        let branch = Pick::new("Current branch", Some("branch"), "m");
        repo.set("No repo open");
        let slash = ui::label("/", &["faint"]);

        let words = [ui::label("Go to anything", &[]), ui::label("Ctrl K", &["m", "faint", "key"])];
        let line = ui::row(6);
        line.append(&glyph::new("search", 14));
        words.iter().for_each(|w| line.append(w));
        let go_to = gtk::MenuButton::builder()
            .child(&line)
            .css_classes(["txt"])
            .valign(gtk::Align::Center)
            .tooltip_text("Go to anything (Ctrl+K)")
            .build();
        ui::name(&go_to, "Go to anything");
        go_to.set_margin_end(6);

        let fetch_when = ui::label("", &["faint"]);
        let line = ui::row(6);
        line.append(&ui::label("Fetch", &[]));
        line.append(&fetch_when);
        let fetch = gtk::Button::builder().child(&line).action_name("win.fetch").valign(gtk::Align::Center).build();
        let (next_word, next_count) = (ui::label("", &[]), ui::label("", &["m"]));
        let line = ui::row(6);
        line.append(&next_word);
        line.append(&next_count);
        let next = gtk::Button::builder()
            .child(&line)
            .action_name("win.sync")
            .css_classes(["suggested-action"])
            .valign(gtk::Align::Center)
            .build();
        next.set_margin_start(6);

        let menu = gtk::MenuButton::builder()
            .child(&glyph::new("menu", 14))
            .menu_model(&main_menu())
            .tooltip_text("Menu")
            .valign(gtk::Align::Center)
            .css_classes(["sq"])
            .build();
        menu.set_margin_start(8);
        ui::name(&menu, "Menu");

        let bar = ui::row(0);
        bar.add_css_class("headrail-bar");
        let controls = |side| {
            let c = gtk::WindowControls::new(side);
            c.bind_property("empty", &c, "visible").invert_boolean().sync_create().build();
            c
        };
        bar.append(&controls(gtk::PackType::Start));
        bar.append(&repo.button);
        bar.append(&slash);
        bar.append(&branch.button);
        let space = ui::row(0);
        space.set_hexpand(true);
        bar.append(&space);
        bar.append(&go_to);
        bar.append(&fetch);
        bar.append(&next);
        bar.append(&menu);
        bar.append(&controls(gtk::PackType::End));
        let root = gtk::WindowHandle::builder().child(&bar).build();
        Self { root, repo, branch, slash, go_to, go_to_words: words, fetch, fetch_when, next, next_word, next_count }
    }

    /// Hides what needs an open repo.
    pub fn set_open(&self, open: bool) {
        self.branch.button.set_visible(open);
        self.slash.set_visible(open);
        if !open {
            self.fetch.set_visible(false);
            self.next.set_visible(false);
        }
    }

    fn fit(&self, room: Room) {
        self.go_to_words.iter().for_each(|w| w.set_visible(room != Room::Narrow));
        self.fetch_when.set_visible(room != Room::Narrow);
        let most = if room == Room::Narrow { 12 } else { 28 };
        for p in [&self.repo, &self.branch] {
            p.name.set_max_width_chars(most);
        }
    }
}

fn main_menu() -> gio::Menu {
    let menu = gio::Menu::new();
    for part in [
        &[("Fetch", "win.fetch"), ("Pull", "win.pull"), ("Push", "win.push"), ("Force push\u{2026}", "win.force-push")]
            [..],
        &[
            ("Open in editor", "win.open-editor"),
            ("Open in terminal", "win.open-terminal"),
            ("Show in file manager", "win.open-folder"),
            ("Show on the web", "win.view-online"),
        ],
        &[
            ("Save checkpoint", "win.checkpoint"),
            ("Checkpoints and recovery points\u{2026}", "win.saved-states"),
            ("Stash changes\u{2026}", "win.stash"),
            ("Discard all changes\u{2026}", "win.discard-all"),
            ("Remove repo from list\u{2026}", "win.forget-repo"),
        ],
        &[("Settings", "win.settings"), ("Keyboard shortcuts", "win.shortcuts"), ("About Headrail", "win.about")],
    ] {
        let s = gio::Menu::new();
        part.iter().for_each(|(label, action)| s.append(Some(label), Some(action)));
        menu.append_section(None, &s);
    }
    menu
}

/// The views in their order: name, title, and the keys for the tip.
pub static VIEWS: &[(&str, &str, &str)] = &[
    ("changes", "Changes", "Ctrl+1"),
    ("review", "Review", "Ctrl+2"),
    ("agents", "Agents", "Ctrl+3"),
    ("history", "History", "Ctrl+4"),
    ("pulls", "Pull requests", "Ctrl+5"),
    ("stashes", "Stashes", "Ctrl+6"),
    ("recover", "Recover", "Ctrl+7"),
];

struct NavItem {
    name: &'static str,
    title: &'static str,
    button: gtk::ToggleButton,
    label: gtk::Label,
    count: gtk::Label,
}

/// One branch in the list at the side.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NavBranch {
    pub name: String,
    pub current: bool,
    pub ahead: u32,
    pub behind: u32,
}

type OnBranch = RefCell<Option<Rc<dyn Fn(Option<&str>)>>>;

pub struct Nav {
    pub root: gtk::Box,
    items: Vec<NavItem>,
    title: gtk::Label,
    branches: gtk::Box,
    scroll: gtk::ScrolledWindow,
    shown: RefCell<(Vec<NavBranch>, bool)>,
    on_branch: OnBranch,
}

impl Nav {
    pub fn new() -> Self {
        let root = ui::column(0);
        root.add_css_class("nav");
        // The labels inside want all the room there is. The side does not.
        root.set_hexpand(false);
        ui::name(&root, "Views");
        let mut items: Vec<NavItem> = Vec::new();
        for (name, title, _) in VIEWS {
            let label = ui::label(title, &[]);
            label.set_hexpand(true);
            let count = ui::label("", &["m", "count"]);
            let line = ui::row(9);
            line.append(&glyph::new(name, 14));
            line.append(&label);
            line.append(&count);
            let button = gtk::ToggleButton::builder().child(&line).build();
            if let Some(first) = items.first() {
                button.set_group(Some(&first.button));
            }
            root.append(&button);
            items.push(NavItem { name, title, button, label, count });
        }
        let title = ui::label("Branches", &["lab"]);
        let branches = ui::column(0);
        let scroll = gtk::ScrolledWindow::builder()
            .child(&branches)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .build();
        root.append(&title);
        root.append(&scroll);
        let nav =
            Self { root, items, title, branches, scroll, shown: RefCell::default(), on_branch: RefCell::default() };
        VIEWS.iter().for_each(|v| nav.set_count(v.0, "", ""));
        nav.fit(Room::Wide);
        nav
    }

    pub fn connect_view(&self, f: impl Fn(&'static str) + Clone + 'static) {
        for i in &self.items {
            let (f, name) = (f.clone(), i.name);
            i.button.connect_toggled(move |b| {
                if b.is_active() {
                    f(name);
                }
            });
        }
    }

    /// Called with a branch, or with nothing for "all branches".
    pub fn connect_branch(&self, f: impl Fn(Option<&str>) + 'static) {
        self.on_branch.replace(Some(Rc::new(f)));
    }

    pub fn button(&self, name: &str) -> Option<&gtk::ToggleButton> {
        self.items.iter().find(|i| i.name == name).map(|i| &i.button)
    }

    pub fn active(&self) -> Option<&gtk::ToggleButton> {
        self.items.iter().find(|i| i.button.is_active()).map(|i| &i.button)
    }

    /// A short count at the end of a view, and the same in words.
    pub fn set_count(&self, name: &str, count: &str, words: &str) {
        let Some(i) = self.items.iter().find(|i| i.name == name) else { return };
        i.count.set_text(count);
        let keys = VIEWS.iter().find(|v| v.0 == name).map_or("", |v| v.2);
        let tip = if words.is_empty() { i.title.to_owned() } else { format!("{}, {words}", i.title) };
        i.button.set_tooltip_text(Some(&format!("{tip} ({keys})")));
        ui::name(&i.button, &tip);
    }

    /// Shows these branches. `more` adds a way to all the others.
    pub fn set_branches(&self, list: Vec<NavBranch>, more: bool) {
        if *self.shown.borrow() == (list.clone(), more) {
            return;
        }
        while let Some(c) = self.branches.first_child() {
            self.branches.remove(&c);
        }
        for b in &list {
            let star = gtk::Label::builder().label(if b.current { "*" } else { "" }).css_classes(["m", "acc"]).build();
            star.set_width_request(14);
            let name = ui::label(&b.name, &["m"]);
            name.set_hexpand(true);
            name.set_ellipsize(pango::EllipsizeMode::Middle);
            let mut far = Vec::new();
            if b.ahead > 0 {
                far.push(format!("+{}", b.ahead));
            }
            if b.behind > 0 {
                far.push(format!("-{}", b.behind));
            }
            let line = ui::row(9);
            line.append(&star);
            line.append(&name);
            line.append(&ui::label(&far.join(" "), &["m", "count"]));
            let button = self.branch_button(&line, Some(b.name.clone()));
            let mut words = if b.current { format!("{}, current branch", b.name) } else { b.name.clone() };
            if b.ahead + b.behind > 0 {
                words.push_str(&format!(", {} to push, {} to pull", b.ahead, b.behind));
            }
            button.set_tooltip_text(Some(&words));
            ui::name(&button, &words);
            if b.current {
                button.add_css_class("here");
            }
            self.branches.append(&button);
        }
        if more {
            let l = ui::label("All branches\u{2026}", &["faint"]);
            l.set_margin_start(23);
            self.branches.append(&self.branch_button(&l, None));
        }
        self.shown.replace((list, more));
    }

    fn branch_button(&self, child: &impl IsA<gtk::Widget>, name: Option<String>) -> gtk::Button {
        let b = gtk::Button::builder().child(child).build();
        let f = self.on_branch.borrow().clone();
        b.connect_clicked(move |_| {
            if let Some(f) = &f {
                f(name.as_deref());
            }
        });
        b
    }

    fn fit(&self, room: Room) {
        let wide = room == Room::Wide;
        self.root.set_width_request(if wide { 178 } else { 40 });
        for i in &self.items {
            i.label.set_visible(wide);
            i.count.set_visible(wide);
        }
        self.title.set_visible(wide);
        // It stays, because it takes up the room below the views.
        self.scroll.set_visible(true);
        self.branches.set_visible(wide);
    }
}

/// The line at the foot. It shows only what Headrail really knows.
pub struct StatusBar {
    pub root: gtk::Box,
    pub branch: gtk::Label,
    pub sync: gtk::Label,
    pub checkpoint: gtk::Button,
    pub agents: gtk::Button,
    pub warnings: gtk::Button,
    pub path: gtk::Label,
}

impl StatusBar {
    pub fn new() -> Self {
        let button = |action: &str, tip: &str, class: &str| {
            let b = gtk::Button::builder().label("").action_name(action).tooltip_text(tip).visible(false).build();
            b.set_css_classes(&[class]);
            b
        };
        let s = Self {
            root: ui::row(16),
            branch: ui::label("", &["m"]),
            sync: ui::label("", &[]),
            checkpoint: button("win.show-review", "Review compares with this checkpoint", "point"),
            agents: button("win.show-agents", "Go to Agents", "run"),
            warnings: button("win.show-review", "Go to Review", "warn"),
            path: ui::label("", &["m"]),
        };
        s.root.add_css_class("stat");
        s.branch.set_max_width_chars(32);
        s.path.set_ellipsize(pango::EllipsizeMode::Start);
        s.root.append(&s.branch);
        s.root.append(&s.sync);
        s.root.append(&s.checkpoint);
        let space = ui::row(0);
        space.set_hexpand(true);
        s.root.append(&space);
        s.root.append(&s.agents);
        s.root.append(&s.warnings);
        s.root.append(&s.path);
        s
    }

    pub fn say(b: &gtk::Button, text: Option<String>) {
        b.set_visible(text.is_some());
        b.set_label(&text.unwrap_or_default());
    }

    fn fit(&self, room: Room) {
        self.path.set_visible(room != Room::Narrow);
    }
}

/// A list on the left and what it shows on the right. In a narrow window only
/// one of the two is there, with a way back.
pub struct Split {
    pub paned: gtk::Paned,
    side: gtk::Widget,
    main: gtk::Widget,
    back: gtk::Button,
    narrow: Cell<bool>,
    inside: Cell<bool>,
    /// The size of the list that the user chose, and the most that there was room for.
    wanted: Cell<i32>,
    room: Cell<i32>,
}

/// As wide as the lists were drawn.
pub const SIDE: i32 = 312;

impl Split {
    pub fn new(side: &impl IsA<gtk::Widget>, main: &impl IsA<gtk::Widget>, back: &gtk::Button) -> Rc<Self> {
        let paned = gtk::Paned::builder()
            .start_child(side)
            .end_child(main)
            .position(SIDE)
            .resize_start_child(false)
            .shrink_start_child(false)
            .shrink_end_child(false)
            .build();
        side.as_ref().add_css_class("panel");
        main.as_ref().add_css_class("main");
        // Enough for "Amend last commit" beside "Commit 4 to main".
        side.as_ref().set_size_request(300, -1);
        back.set_visible(false);
        let s = Rc::new(Self {
            paned,
            side: side.clone().upcast(),
            main: main.clone().upcast(),
            back: back.clone(),
            narrow: Cell::new(false),
            inside: Cell::new(false),
            wanted: Cell::new(SIDE),
            room: Cell::new(-1),
        });
        s.paned.connect_position_notify(glib::clone!(
            #[weak]
            s,
            // In a smaller window the list gives way, which is not a choice of the user.
            move |p| {
                if s.room.get() == p.max_position() && !s.narrow.get() {
                    s.wanted.set(p.position());
                }
            }
        ));
        s.paned.connect_max_position_notify(glib::clone!(
            #[weak]
            s,
            move |_| {
                glib::idle_add_local_once(move || s.fit());
            }
        ));
        back.connect_clicked(glib::clone!(
            #[weak]
            s,
            move |_| s.leave()
        ));
        let keys = gtk::EventControllerKey::new();
        keys.connect_key_pressed(glib::clone!(
            #[weak]
            s,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, key, _, _| {
                if key == gtk::gdk::Key::Escape && s.narrow.get() && s.inside.get() {
                    s.leave();
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            }
        ));
        s.main.add_controller(keys);
        s
    }

    /// How much of the room the list gets, if there is enough.
    pub fn set_wanted(&self, size: i32) {
        self.wanted.set(size);
        self.fit();
    }

    pub fn wanted(&self) -> i32 {
        self.wanted.get()
    }

    /// After the window became wider or narrower.
    fn fit(&self) {
        let most = self.paned.max_position();
        self.room.set(-1);
        if self.paned.position() != self.wanted.get().min(most) {
            self.paned.set_position(self.wanted.get().min(most));
        }
        self.room.set(most);
    }

    /// The list above what it shows, and not beside it.
    pub fn stack_up(&self) {
        self.paned.set_orientation(gtk::Orientation::Vertical);
        self.paned.set_resize_start_child(true);
        self.side.set_size_request(-1, 160);
        self.main.set_size_request(-1, 200);
        self.side.remove_css_class("panel");
        self.side.add_css_class("main");
        // As it was drawn, until the user moves it.
        self.set_wanted(526);
    }

    fn show(&self) {
        let narrow = self.narrow.get();
        self.side.set_visible(!narrow || !self.inside.get());
        self.main.set_visible(!narrow || self.inside.get());
        self.back.set_visible(narrow);
    }

    pub fn set_narrow(&self, narrow: bool) {
        self.narrow.set(narrow);
        self.show();
    }

    pub fn is_narrow(&self) -> bool {
        self.narrow.get()
    }

    /// A click opens something where there is one panel at a time.
    pub fn enter_if_narrow(&self) {
        if self.narrow.get() {
            self.enter();
        }
    }

    /// Something in the list was opened.
    pub fn enter(&self) {
        self.inside.set(true);
        self.show();
        if self.narrow.get() {
            self.main.child_focus(gtk::DirectionType::TabForward);
        }
    }

    /// Back to the list.
    pub fn leave(&self) {
        self.inside.set(false);
        self.show();
        if self.narrow.get() {
            self.side.child_focus(gtk::DirectionType::TabForward);
        }
    }
}

/// All parts of the frame change together.
pub fn fit(bar: &TopBar, nav: &Nav, stat: &StatusBar, room: Room) {
    bar.fit(room);
    nav.fit(room);
    stat.fit(room);
}
