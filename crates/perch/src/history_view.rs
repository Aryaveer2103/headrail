//! History: commits, what they changed, and what can be done with them.

use crate::dialogs::{self, Question, Tone};
use crate::diff_pane::{DiffPane, images};
use crate::diff_view::Purpose;
use crate::file_list::{FileList, FileRow};
use crate::graph_view::GraphCell;
use crate::ui;
use crate::window::App;
use adw::prelude::*;
use gtk::{gio, glib};
use perch_core::branch::Merged;
use perch_core::diff::{HUGE, LARGE};
use perch_core::graph::{self, Lanes, Name, NameKind, Tips};
use perch_core::history::{Commit, CommitFile, Start};
use perch_core::{Cancel, Kind, RepoPath};
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;

/// Commits are read in pages of this size as the user scrolls.
const PAGE: usize = 300;
const MOST_FOUND: usize = 500;

struct Row {
    commit: Commit,
    /// Not on any server yet.
    new: bool,
    /// Only while all branches are on show.
    graph: Option<graph::Row>,
    /// The commit that the folder is at.
    here: bool,
    names: Vec<Name>,
}

struct Widgets {
    graph: GraphCell,
    subject: gtk::Label,
    tag: gtk::Label,
    up: gtk::Image,
    /// Branches and tags of the graph, and how many more there are.
    chips: [gtk::Label; 2],
    more: gtk::Label,
    line: gtk::Label,
}

/// The graph so far. More rows are added at the end.
#[derive(Default)]
struct Graph {
    tips: Tips,
    lanes: Lanes,
    /// Without other branches there is nothing to switch to.
    others: bool,
}

impl Graph {
    fn rows(&mut self, list: Vec<Commit>, new: &HashSet<String>, draw: bool) -> Vec<Row> {
        list.into_iter()
            .map(|commit| Row {
                new: new.contains(&commit.id),
                graph: draw.then(|| self.lanes.push(&commit.id, &commit.parents)),
                here: draw && self.tips.head.as_deref() == Some(&commit.id),
                names: self.tips.names.get(&commit.id).cloned().unwrap_or_default(),
                commit,
            })
            .collect()
    }
}

fn kind_of(n: &Name) -> (&'static str, &'static str) {
    match n.kind {
        NameKind::Current => ("chip-current", "The branch you are on"),
        NameKind::Branch => ("chip-branch", "A branch"),
        NameKind::Tag => ("chip-tag", "A tag"),
        NameKind::Server => ("chip-server", "A branch on the server, when Perch last looked"),
    }
}

pub struct History {
    pub side: gtk::Box,
    pub main: gtk::Box,
    pub pane: DiffPane,
    pub search: gtk::SearchEntry,
    line: gtk::Box,
    menu: gtk::MenuButton,
    paned: gtk::Paned,
    files: FileList,
    store: gio::ListStore,
    selection: gtk::SingleSelection,
    list: gtk::ListView,
    stack: gtk::Stack,
    empty: adw::StatusPage,
    none: adw::StatusPage,
    branch: gtk::Label,
    top: gtk::Box,
    this: gtk::ToggleButton,
    every: gtk::ToggleButton,
    switch: gtk::Box,
    graph: RefCell<Graph>,
    detail: gtk::Stack,
    subject: gtk::Label,
    body: gtk::Label,
    body_scroll: gtk::ScrolledWindow,
    meta: gtk::Label,
    tags: gtk::Label,
    /// The branch on show, if it is not the current one.
    other: RefCell<Option<String>>,
    commit: RefCell<Option<Commit>>,
    /// The commits that may be cleaned up, newest first.
    pub own: RefCell<Vec<String>>,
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
    let app = Rc::downgrade(app);
    f.connect_setup(move |_, o| {
        let Some(item) = o.downcast_ref::<gtk::ListItem>() else { return };
        let b = ui::cell(gtk::Orientation::Vertical, 2);
        b.set_hexpand(true);
        b.set_valign(gtk::Align::Center);
        let first = ui::cell(gtk::Orientation::Horizontal, 6);
        let w = Rc::new(Widgets {
            graph: GraphCell::new(),
            subject: ui::label("", &[]),
            tag: ui::label("", &["tag"]),
            up: gtk::Image::builder()
                .icon_name("go-up-symbolic")
                .css_classes(["dim-label"])
                .tooltip_text("Not on the server yet")
                .build(),
            chips: [ui::label("", &[]), ui::label("", &[])],
            more: ui::label("", &["caption", "dim-label"]),
            line: ui::label("", &["caption", "dim-label"]),
        });
        w.subject.set_hexpand(true);
        first.append(&w.subject);
        first.append(&w.tag);
        first.append(&w.up);
        let second = ui::cell(gtk::Orientation::Horizontal, 4);
        for c in &w.chips {
            c.set_max_width_chars(18);
            c.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
            second.append(c);
        }
        second.append(&w.more);
        second.append(&w.line);
        b.append(&first);
        b.append(&second);
        let all = ui::cell(gtk::Orientation::Horizontal, 4);
        all.append(&w.graph);
        all.append(&b);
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
        w.subject.set_text(if c.subject.is_empty() { "(no message)" } else { &c.subject });
        w.up.set_visible(r.new);
        w.line.set_text(&format!("{} \u{b7} {}", c.author, ui::ago(c.when)));
        w.graph.show(r.graph.as_ref(), r.here);
        // The names of the graph include the tags.
        let named = !r.names.is_empty();
        w.tag.set_text(c.tags.first().map_or("", String::as_str));
        w.tag.set_visible(!c.tags.is_empty() && !named);
        for (i, chip) in w.chips.iter().enumerate() {
            chip.set_visible(i < r.names.len());
            if let Some(n) = r.names.get(i) {
                let (style, what) = kind_of(n);
                chip.set_text(&n.name);
                chip.set_css_classes(&["tag", style]);
                chip.set_tooltip_text(Some(&format!("{what}: {}", n.name)));
            }
        }
        let more = &r.names[r.names.len().min(w.chips.len())..];
        w.more.set_visible(!more.is_empty());
        w.more.set_text(&format!("+{}", more.len()));
        w.more.set_tooltip_text(Some(&more.iter().map(|n| n.name.as_str()).collect::<Vec<_>>().join("\n")));
        let mut text = format!("{}, {}, {}", c.subject, c.author, ui::ago(c.when));
        for n in &r.names {
            let what = match n.kind {
                NameKind::Current => "current branch",
                NameKind::Branch => "branch",
                NameKind::Tag => "tag",
                NameKind::Server => "on the server",
            };
            text.push_str(&format!(", {what} {}", n.name));
        }
        if r.here && !r.names.iter().any(|n| n.kind == NameKind::Current) {
            text.push_str(", you are here");
        }
        if r.graph.is_some() && c.is_merge() {
            text.push_str(", joins branches");
        }
        if r.new {
            text.push_str(", not on the server yet");
        }
        item.set_accessible_label(&text);
    });
    f
}

/// What can be done with a commit, for the button and for a right click.
fn commit_menu() -> gio::Menu {
    let m = gio::Menu::new();
    let part = |list: &[(&str, &str)]| {
        let s = gio::Menu::new();
        list.iter().for_each(|(text, action)| s.append(Some(text), Some(action)));
        s
    };
    m.append_section(
        None,
        &part(&[
            ("Undo what this commit did (revert)\u{2026}", "win.revert"),
            ("Copy it to the current branch (cherry-pick)\u{2026}", "win.cherry-pick"),
            ("New branch from here\u{2026}", "win.branch-here"),
        ]),
    );
    let clean = gio::Menu::new();
    clean.append_submenu(
        Some("Clean up"),
        &part(&[
            ("Change the message\u{2026}", "win.reword"),
            ("Combine with the older one below\u{2026}", "win.combine"),
            ("Split into two\u{2026}", "win.split"),
            ("Move up (newer)", "win.commit-newer"),
            ("Move down (older)", "win.commit-older"),
        ]),
    );
    m.append_section(None, &clean);
    m.append_section(None, &part(&[("Give it a tag\u{2026}", "win.tag"), ("Delete a tag\u{2026}", "win.delete-tag")]));
    m.append_section(None, &part(&[("Copy the commit number", "win.copy-hash")]));
    m
}

impl History {
    pub fn new() -> Self {
        let store = gio::ListStore::new::<glib::BoxedAnyObject>();
        let selection = gtk::SingleSelection::builder().model(&store).autoselect(false).can_unselect(true).build();
        let list = gtk::ListView::builder().model(&selection).css_classes(["commits"]).build();
        list.update_property(&[gtk::accessible::Property::Label("Commits")]);
        let scroll =
            gtk::ScrolledWindow::builder().child(&list).vexpand(true).hscrollbar_policy(gtk::PolicyType::Never).build();
        let empty = adw::StatusPage::builder().css_classes(["compact"]).build();
        let stack = gtk::Stack::builder().vexpand(true).build();
        stack.add_named(&scroll, Some("list"));
        stack.add_named(&empty, Some("empty"));

        let branch = ui::label("", &["heading"]);
        branch.set_hexpand(true);
        let pick = gtk::Button::builder()
            .label("Other branch\u{2026}")
            .action_name("win.history-branch")
            .css_classes(["flat", "caption"])
            .tooltip_text("Look at the commits of another branch")
            .build();
        let top = ui::row(6);
        top.add_css_class("history-branch");
        top.append(&branch);
        top.append(&pick);
        // The names say what they do, so nothing else has to.
        let this = gtk::ToggleButton::builder().label("This branch").active(true).hexpand(true).build();
        let every = gtk::ToggleButton::builder().label("All branches").group(&this).hexpand(true).build();
        this.set_tooltip_text(Some("Only the commits of the branch named above"));
        every.set_tooltip_text(Some("A picture of all branches and how they came together"));
        let switch = ui::row(0);
        switch.set_css_classes(&["linked", "which"]);
        switch.set_homogeneous(true);
        switch.set_visible(false);
        switch.append(&this);
        switch.append(&every);
        let search =
            gtk::SearchEntry::builder().placeholder_text("Search messages, people, tags").search_delay(250).build();
        let bar = ui::column(6);
        bar.add_css_class("bar");
        bar.append(&top);
        bar.append(&switch);
        bar.append(&search);
        let side = ui::column(0);
        side.append(&bar);
        side.append(&stack);

        let subject = ui::text("", &["title-4"]);
        subject.set_selectable(true);
        subject.set_lines(4);
        subject.set_ellipsize(gtk::pango::EllipsizeMode::End);
        subject.set_hexpand(true);
        let body = ui::text("", &[]);
        body.set_selectable(true);
        let body_scroll = gtk::ScrolledWindow::builder()
            .child(&body)
            .propagate_natural_height(true)
            .max_content_height(140)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .build();
        let meta = ui::label("", &["dim-label"]);
        meta.set_selectable(true);
        let tags = ui::label("", &["tag"]);
        let menu = gtk::MenuButton::builder()
            .label("This commit")
            .menu_model(&commit_menu())
            .valign(gtk::Align::Start)
            .build();
        let line = ui::row(12);
        line.append(&subject);
        line.append(&menu);
        let info = ui::row(8);
        info.append(&meta);
        info.append(&tags);
        let head = ui::column(6);
        head.add_css_class("commit-head");
        head.append(&line);
        head.append(&body_scroll);
        head.append(&info);

        let files = FileList::new("Files in this commit", "");
        files.root.set_size_request(120, 90);
        let pane = DiffPane::new(Purpose::Read);
        let paned = gtk::Paned::builder()
            .start_child(&files.root)
            .end_child(&pane.root)
            .position(230)
            .resize_start_child(false)
            .shrink_start_child(false)
            .vexpand(true)
            .build();
        let all = ui::column(0);
        all.append(&head);
        all.append(&paned);
        let none = adw::StatusPage::builder()
            .icon_name("document-open-recent-symbolic")
            .title("Pick a commit")
            .description("Its changes show up here.")
            .build();
        let detail = gtk::Stack::new();
        detail.add_named(&none, Some("none"));
        detail.add_named(&all, Some("commit"));
        let main = ui::column(0);
        detail.set_vexpand(true);
        main.append(&detail);
        Self {
            side,
            main,
            pane,
            search,
            paned,
            line,
            menu,
            files,
            store,
            selection,
            list,
            stack,
            empty,
            none,
            branch,
            top,
            this,
            every,
            switch,
            graph: RefCell::default(),
            detail,
            subject,
            body,
            body_scroll,
            meta,
            tags,
            other: RefCell::default(),
            commit: RefCell::default(),
            own: RefCell::default(),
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

    /// Puts the files above the diff instead of next to it.
    pub fn make_narrow(&self, b: &adw::Breakpoint) {
        b.add_setter(&self.paned, "orientation", Some(&gtk::Orientation::Vertical.to_value()));
        b.add_setter(&self.paned, "position", Some(&150.to_value()));
        b.add_setter(&self.line, "orientation", Some(&gtk::Orientation::Vertical.to_value()));
        b.add_setter(&self.line, "spacing", Some(&6.to_value()));
        b.add_setter(&self.menu, "halign", Some(&gtk::Align::Start.to_value()));
        b.add_setter(&self.body_scroll, "max-content-height", Some(&70.to_value()));
    }

    pub fn reset(&self) {
        for c in [&self.working, &self.showing, &self.diffing] {
            c.replace(Cancel::new()).cancel();
        }
        self.search.set_text("");
        self.other.replace(None);
        self.this.set_active(true);
        self.graph.take();
        self.commit.replace(None);
        self.own.replace(Vec::new());
        self.next.replace(None);
        self.commit_files.replace(Vec::new());
        self.made_from.replace(String::new());
        self.huge.replace(None);
        self.store.remove_all();
        self.files.set_rows(Vec::new());
        self.pane.say("", "", "");
        self.detail.set_visible_child_name("none");
        self.loading.set(false);
    }

    /// Whether the list is the graph of all branches.
    pub fn shows_all(&self) -> bool {
        self.every.is_active()
    }

    pub fn toggle_all(&self) {
        if self.every.is_active() { &self.this } else { &self.every }.set_active(true);
    }

    pub fn id_at(&self, i: usize) -> Option<String> {
        let o = self.store.item(i as u32)?;
        get(&o).map(|r| r.commit.id.clone())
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
                h.top.set_visible(!b.is_active());
                if b.is_active() {
                    h.list.add_css_class("with-graph");
                } else {
                    h.list.remove_css_class("with-graph");
                }
                // Not the scroll position of the other list.
                h.store.remove_all();
                app.refresh_history();
            }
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
        h.branch.set_text(&match (&*h.other.borrow(), every) {
            (_, true) => "All branches".to_owned(),
            (Some(b), _) => b.clone(),
            _ => st.branch().unwrap_or("This commit").to_owned(),
        });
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
        ui::spawn(glib::clone!(
            #[weak(rename_to = app)]
            self,
            async move {
                let r = ui::blocking(move || {
                    if every {
                        let mut g = Graph { tips: repo.tips()?, ..Graph::default() };
                        let list = if searching {
                            repo.search_log(Start::All(&g.tips.commits), &text, count, &stop)?
                        } else {
                            repo.log_all(&g.tips, 0, count, &stop)?
                        };
                        let new = unsent_of(&repo, Start::All(&g.tips.commits), &stop);
                        // What was found has gaps, so there is nothing to draw.
                        let rows = g.rows(list, &new, !searching);
                        return Ok((rows, Vec::new(), g));
                    }
                    let list = if searching {
                        repo.search_log(Start::One(&from), &text, count, &stop)?
                    } else {
                        repo.log(&from, 0, count, &stop)?
                    };
                    // Only what is on show in full order can be dragged around.
                    let own = if from == "HEAD" && !searching { repo.own_commits(&stop)? } else { Vec::new() };
                    let new = unsent_of(&repo, Start::One(&from), &stop);
                    let mut g = Graph::default();
                    let rows = g.rows(list, &new, false);
                    g.others = repo.tips()?.has_other_branches();
                    Ok((rows, own, g))
                })
                .await;
                if cancel.is_cancelled() || !app.is_current(&s) {
                    return;
                }
                let h = &app.history;
                h.loading.set(false);
                match r {
                    Ok((list, own, graph)) => {
                        h.switch.set_visible(graph.others || h.shows_all());
                        h.graph.replace(graph);
                        h.own.replace(own.into_iter().map(|c| c.id).collect());
                        h.end.set(searching || list.len() < count);
                        app.history_arrived(list, searching);
                    }
                    Err(e) if e.kind == Kind::Cancelled => {}
                    Err(e) => {
                        h.store.remove_all();
                        h.empty.set_title("The commits could not be read");
                        h.empty.set_description(Some(&glib::markup_escape_text(&e.message)));
                        h.stack.set_visible_child_name("empty");
                    }
                }
            }
        ));
    }

    fn history_arrived(self: &Rc<Self>, list: Vec<Row>, searching: bool) {
        let h = &self.history;
        let keep = h.next.take().or_else(|| h.commit.borrow().as_ref().map(|c| c.id.clone()));
        let at = keep.and_then(|k| list.iter().position(|r| r.commit.id == k));
        let first = h.store.item(0).and_then(|o| get(&o).map(|r| r.commit.id.clone()));
        // Usually only new commits came on top. Then the rest stays in place.
        let added = first.and_then(|f| list.iter().position(|r| r.commit.id == f));
        let rows: Vec<_> = list.into_iter().map(glib::BoxedAnyObject::new).collect();
        let n = rows.len();
        let place = h.list.vadjustment().map(|a| a.value());
        h.store.splice(0, h.store.n_items(), &rows);
        if n > 0 {
            h.none.set_title("Pick a commit");
            h.none.set_description(Some("Its changes show up here."));
        } else {
            h.empty.set_title(if searching { "Nothing found" } else { "No commits yet" });
            h.none.set_title(if searching { "Pick a commit" } else { "The history is empty" });
            h.none.set_description(Some(if searching {
                "Its changes show up here."
            } else {
                "Every commit you make is kept here."
            }));
            h.empty.set_description(Some(if searching {
                "Try fewer or other words."
            } else {
                "They show up here after the first commit."
            }));
            self.show_no_commit();
        }
        h.stack.set_visible_child_name(if n == 0 { "empty" } else { "list" });
        match at {
            Some(i) => h.selection.set_selected(i as u32),
            None if n > 0 => h.selection.set_selected(0),
            None => {}
        }
        if added == Some(0)
            && let (Some(a), Some(v)) = (h.list.vadjustment(), place)
        {
            a.set_value(v);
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
                    let start = if every { Start::All(&g.tips.commits) } else { Start::One(&from) };
                    let list = if every {
                        repo.log_all(&g.tips, skip, PAGE, &stop)?
                    } else {
                        repo.log(&from, skip, PAGE, &stop)?
                    };
                    let new = unsent_of(&repo, start, &stop);
                    let last = list.len() < PAGE;
                    Ok((g.rows(list, &new, every), last, g))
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
                h.graph.replace(g);
                h.end.set(last);
                let rows: Vec<_> = list.into_iter().map(glib::BoxedAnyObject::new).collect();
                h.store.splice(h.store.n_items(), 0, &rows);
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
        let date = glib::DateTime::from_unix_local(c.when)
            .and_then(|d| d.format("%-d %b %Y, %H:%M"))
            .map(|d| d.to_string())
            .unwrap_or_default();
        h.meta.set_text(&format!(
            "{} \u{b7} {date} \u{b7} {}{}",
            c.author,
            c.short(),
            if c.is_merge() { " \u{b7} joins two branches" } else { "" }
        ));
        h.tags.set_text(&c.tags.join(", "));
        h.tags.set_visible(!c.tags.is_empty());
        h.detail.set_visible_child_name("commit");
        h.commit.replace(Some(c.clone()));
        let cancel = Cancel::new();
        h.showing.replace(cancel.clone()).cancel();
        h.diffing.replace(Cancel::new()).cancel();
        let (repo, stop) = (s.repo.clone(), cancel.clone());
        ui::spawn(glib::clone!(
            #[weak(rename_to = app)]
            self,
            async move {
                let r = ui::blocking(move || repo.commit_files(&c, &stop)).await;
                if cancel.is_cancelled() {
                    return;
                }
                let h = &app.history;
                let mut list = match r {
                    Ok(l) => l,
                    Err(e) => {
                        return h.pane.say("dialog-information-symbolic", "This commit could not be read", &e.message);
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
                    None => h.pane.say("object-select-symbolic", "This commit changed no files", ""),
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
            "Perch makes a new commit that takes back what \u{201c}{}\u{201d} did. The old commit stays in the history, so this is safe for commits that others already have.",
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
        r: perch_core::Result<(Merged, Option<perch_core::snapshot::Point>)>,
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
        let send = adw::SwitchRow::builder().title("Send it to the server too").active(true).build();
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

/// Without a server every commit would count, which says nothing.
fn unsent_of(repo: &perch_core::Repo, from: Start<'_>, cancel: &Cancel) -> HashSet<String> {
    match repo.default_remote() {
        Ok(Some(_)) => repo.unpushed_from(from, MOST_FOUND, cancel).unwrap_or_default(),
        _ => HashSet::new(),
    }
}
