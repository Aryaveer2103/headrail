//! Agents: several copies of the repo, with an agent in each, next to each
//! other. It only shows and starts things. The work of a copy comes over when
//! the user asks for it, as ordinary changes.

use crate::dialogs::{self, Form, Tone};
use crate::diff_pane::DiffPane;
use crate::diff_view::DiffView;
use crate::diff_view::Purpose;
use crate::file_list::{show_counts, show_path};
use crate::glyph;
use crate::shell::{Room, Split, StatusBar};
use crate::tools::{self, Agent};
use crate::ui;
use crate::window::App;
use adw::prelude::*;
use gtk::{gio, glib};
use headrail_core::diff::LARGE;
use headrail_core::parallel::{Compared, Glance, Ignored, Removed, Sides, Workspace, folder_for, running_in};
use headrail_core::review::{ReviewFile, Summary, SummaryCache};
use headrail_core::snapshot::IdCache;
use headrail_core::status::Change;
use headrail_core::warnings::Rule;
use headrail_core::{Cancel, Kind, Repo, RepoPath, Result};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// How long to wait between two looks at the copies.
const PAUSE: Duration = Duration::from_millis(1500);
/// While another view is open, only every so many looks count the agents.
const SELDOM: u32 = 4;

/// What makes the next look at a copy fast.
#[derive(Default)]
struct Memory {
    ids: IdCache,
    sums: Mutex<SummaryCache>,
}

type Seen = (Workspace, Result<Glance>);

/// One file in the list: what the copies did to it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Row {
    path: RepoPath,
    note: String,
    warn: bool,
    counts: [Option<(usize, usize)>; 2],
}

/// Which diff a panel shows, so that it is read again only after a change.
#[derive(Clone, PartialEq, Eq)]
enum Showing {
    Own(PathBuf, ReviewFile),
    /// This copy's version of a file against the other one's.
    Direct(PathBuf, PathBuf, Compared),
    Nothing(PathBuf, RepoPath),
}

/// One copy: what it is, how it is doing, and what it did to the chosen file.
struct Panel {
    root: gtk::Box,
    title: gtk::Label,
    choose: gtk::MenuButton,
    state: gtk::Label,
    terminal: gtk::Button,
    keep: gtk::Button,
    more: gtk::MenuButton,
    branch: gtk::Label,
    files: gtk::Label,
    counts: gtk::Label,
    commits: gtk::Label,
    warn: gtk::Label,
    pane: DiffPane,
    path: RefCell<Option<PathBuf>>,
    /// Compares with the panel next to it, and not with the start.
    direct: Cell<bool>,
    showing: RefCell<Option<Showing>>,
    working: RefCell<Cancel>,
    loading: Cell<bool>,
    /// Its diff is new here, so it has no place yet to stay at.
    fresh: Cell<bool>,
}

impl Panel {
    /// Whether it shows what was done to this file.
    fn has_diff_of(&self, path: &RepoPath) -> bool {
        match self.showing.borrow().as_ref() {
            Some(Showing::Own(_, f)) => f.path == *path,
            Some(Showing::Direct(_, _, c)) => c.path == *path,
            _ => false,
        }
    }
}

impl Panel {
    fn new() -> Self {
        let title = ui::label("", &["b"]);
        title.set_ellipsize(gtk::pango::EllipsizeMode::None);
        let choose = gtk::MenuButton::builder()
            .child(&glyph::new("down", 11))
            .css_classes(["sq", "tight"])
            .valign(gtk::Align::Center)
            .tooltip_text("Show another agent here")
            .visible(false)
            .build();
        ui::name(&choose, "Show another agent here");
        let state = ui::label("", &["dim"]);
        state.set_hexpand(true);
        let button = |class: &str, name: &str, tip: &str| {
            gtk::Button::builder().label(name).tooltip_text(tip).css_classes([class]).valign(gtk::Align::Center).build()
        };
        let terminal = button("txt", "Terminal", "Opens a terminal in this folder");
        let keep = button("suggested-action", "Keep", "Brings the result into your folder, as uncommitted changes");
        let more = gtk::MenuButton::builder()
            .child(&glyph::new("more", 14))
            .css_classes(["sq"])
            .valign(gtk::Align::Center)
            .build();
        let first = ui::row(8);
        first.set_size_request(-1, 26);
        for w in [title.upcast_ref::<gtk::Widget>(), choose.upcast_ref(), state.upcast_ref()] {
            first.append(w);
        }
        first.append(&terminal);
        first.append(&more);
        first.append(&keep);
        let branch = ui::label("", &["m", "dim"]);
        let small = |class| {
            let l = ui::label("", class);
            l.set_ellipsize(gtk::pango::EllipsizeMode::None);
            l
        };
        let (files, counts, commits) = (small(&["m", "dim"]), small(&["m"]), small(&["m", "dim"]));
        let warn = ui::label("", &["warn"]);
        let second = ui::row(12);
        second.set_size_request(-1, 26);
        for l in [&branch, &files, &counts, &commits, &warn] {
            second.append(l);
        }
        let head = ui::column(0);
        head.add_css_class("agent-head");
        head.append(&first);
        head.append(&second);
        let pane = DiffPane::new(Purpose::Read);
        pane.make_slim();
        let root = ui::column(0);
        root.add_css_class("agent");
        root.set_hexpand(true);
        root.append(&head);
        root.append(&pane.root);
        Self {
            root,
            title,
            choose,
            state,
            terminal,
            keep,
            more,
            branch,
            files,
            counts,
            commits,
            warn,
            pane,
            path: RefCell::default(),
            direct: Cell::default(),
            showing: RefCell::default(),
            working: RefCell::default(),
            loading: Cell::default(),
            fresh: Cell::default(),
        }
    }

    fn at(&self) -> Option<PathBuf> {
        self.path.borrow().clone()
    }
}

pub struct Agents {
    pub root: gtk::Stack,
    pub split: Rc<Split>,
    title: gtk::Label,
    from_word: gtk::Label,
    from: gtk::Label,
    age: gtk::Label,
    bring_back: gtk::Button,
    remove_all: gtk::Button,
    empty_text: gtk::Label,
    empty_back: gtk::Button,
    /// "3 of 4 files differ"
    differ: gtk::Label,
    names: [gtk::Label; 2],
    columns: gtk::Box,
    /// The copies as rows, for a narrow window.
    rows: gtk::Box,
    list: gtk::ListView,
    store: gio::ListStore,
    selection: gtk::SingleSelection,
    /// The row changes because of us and not because of the user.
    quiet: Cell<bool>,
    wide: Rc<[Cell<i32>; 2]>,
    /// Chooses the panel in a narrow window.
    one: gtk::Box,
    tabs: [gtk::ToggleButton; 2],
    panels: [Panel; 2],
    seen: RefCell<Vec<Seen>>,
    memory: RefCell<HashMap<PathBuf, Arc<Memory>>>,
    gone: Cell<usize>,
    chosen: RefCell<Option<RepoPath>>,
    /// The file that was opened at its first change. Later news about it must
    /// not move what the user reads.
    opened: RefCell<Option<RepoPath>>,
    /// The user chose it, so it stays.
    by_hand: Cell<bool>,
    /// Copies that belong to Headrail.
    ours: Cell<usize>,
    running: Cell<bool>,
    /// Looks that started, and the newest one that was shown.
    turn: Cell<(u64, u64)>,
    scrolling: Rc<Cell<bool>>,
}

impl Agents {
    pub fn new() -> Self {
        let title = ui::label("", &["b"]);
        let from_word = ui::label("from", &["faint"]);
        let from = ui::label("", &["m", "dim"]);
        let age = ui::label("", &["faint"]);
        age.set_hexpand(true);
        let button = |label: &str, tip: &str, class: &[&str]| {
            gtk::Button::builder().label(label).tooltip_text(tip).css_classes(class).valign(gtk::Align::Center).build()
        };
        let bring_back = button("Bring back\u{2026}", "Get back a copy that was removed", &["txt"]);
        let add = button("Add agent", "Make another copy of the repo", &[]);
        add.set_action_name(Some("win.add-agent"));
        let remove_all = button("Remove all", "Remove all copies. You can bring them back.", &["txt"]);
        remove_all.set_action_name(Some("win.remove-agents"));
        let head = ui::row(8);
        head.add_css_class("head");
        for w in [&title, &from_word, &from, &age] {
            head.append(w);
        }
        head.append(&bring_back);
        head.append(&add);
        head.append(&remove_all);

        let differ = ui::label("", &["dim"]);
        differ.set_hexpand(true);
        let names = [(); 2].map(|()| {
            let l = ui::label("", &["m", "dim"]);
            l.set_xalign(1.0);
            l
        });
        let columns = ui::row(8);
        columns.add_css_class("agent-columns");
        columns.append(&differ);
        names.iter().for_each(|n| columns.append(n));
        let rows = ui::column(0);
        rows.set_visible(false);
        let store = gio::ListStore::new::<glib::BoxedAnyObject>();
        let selection = gtk::SingleSelection::builder().model(&store).autoselect(false).can_unselect(true).build();
        let list = gtk::ListView::builder().model(&selection).css_classes(["agent-files"]).build();
        ui::name(&list, "Files the agents changed");
        let wide: Rc<[Cell<i32>; 2]> = Rc::new([Cell::new(44), Cell::new(44)]);
        list.set_factory(Some(&factory(&wide)));
        let scroll =
            gtk::ScrolledWindow::builder().child(&list).vexpand(true).hscrollbar_policy(gtk::PolicyType::Never).build();
        let foot = ui::text(
            "Keep copies the work into your folder as uncommitted changes. You can undo it.",
            &["dim", "agent-foot"],
        );
        let side = ui::column(0);
        for w in [rows.upcast_ref::<gtk::Widget>(), columns.upcast_ref(), scroll.upcast_ref(), foot.upcast_ref()] {
            side.append(w);
        }

        let panels = [Panel::new(), Panel::new()];
        let both = ui::row(0);
        both.set_homogeneous(true);
        panels.iter().for_each(|p| both.append(&p.root));
        let back = glyph::button("back", "Back to the list (Esc)");
        back.add_css_class("back");
        let tabs = [(); 2].map(|()| gtk::ToggleButton::new());
        tabs[1].set_group(Some(&tabs[0]));
        tabs[0].set_active(true);
        let seg = ui::row(0);
        seg.add_css_class("seg");
        seg.set_valign(gtk::Align::Center);
        tabs.iter().for_each(|t| seg.append(t));
        let one = ui::row(8);
        one.add_css_class("head");
        one.append(&back);
        one.append(&seg);
        one.set_visible(false);
        let main = ui::column(0);
        main.append(&one);
        main.append(&both);
        let split = Split::new(&side, &main, &back);
        split.paned.set_vexpand(true);
        let board = ui::column(0);
        board.append(&head);
        board.append(&split.paned);

        let empty_text = ui::text("", &["dim"]);
        empty_text.set_justify(gtk::Justification::Center);
        empty_text.set_xalign(0.5);
        empty_text.set_max_width_chars(60);
        let empty_add = gtk::Button::builder().label("Add agents").action_name("win.add-agent").build();
        let empty_back = button("Bring back\u{2026}", "Get back a copy that was removed", &["txt"]);
        let line = ui::row(8);
        line.set_halign(gtk::Align::Center);
        line.append(&empty_add);
        line.append(&empty_back);
        let empty = ui::column(12);
        empty.set_valign(gtk::Align::Center);
        empty.set_margin_start(16);
        empty.set_margin_end(16);
        empty.append(&empty_text);
        empty.append(&line);
        let root = gtk::Stack::builder().vhomogeneous(false).hhomogeneous(false).css_classes(["main"]).build();
        root.add_named(&gtk::Box::new(gtk::Orientation::Vertical, 0), Some("reading"));
        root.add_named(&board, Some("board"));
        root.add_named(&empty, Some("empty"));
        Self {
            root,
            split,
            title,
            from_word,
            from,
            age,
            bring_back,
            remove_all,
            empty_text,
            empty_back,
            differ,
            names,
            columns,
            rows,
            list,
            store,
            selection,
            quiet: Cell::default(),
            wide,
            one,
            tabs,
            panels,
            seen: RefCell::default(),
            memory: RefCell::default(),
            gone: Cell::default(),
            chosen: RefCell::default(),
            opened: RefCell::default(),
            by_hand: Cell::default(),
            ours: Cell::default(),
            running: Cell::default(),
            turn: Cell::default(),
            scrolling: Rc::default(),
        }
    }

    pub fn panes(&self) -> [&DiffPane; 2] {
        [&self.panels[0].pane, &self.panels[1].pane]
    }

    /// Both panels scroll together, so the change that comes first decides.
    fn open_at_change(&self) {
        let Some(path) = self.chosen.borrow().clone() else { return };
        let same = |p: &&Panel| p.has_diff_of(&path);
        let first = |p: &Panel| p.pane.view.first_change().map(|row| (row, p.pane.view.clone()));
        if let Some((row, view)) = self.panels.iter().filter(same).filter_map(first).min_by_key(|v| v.0) {
            view.open_at(row);
        }
    }

    /// A panel got a diff. `place` is where the other one was before that.
    fn give_place(&self, i: usize, place: f64) {
        if self.panels.iter().any(|p| p.loading.get()) {
            return; // The last one does it for both.
        }
        let fresh = [0, 1].map(|n| self.panels[n].fresh.take());
        let path = self.chosen.borrow().clone();
        let other = &self.panels[1 - i];
        if !fresh[i] && !fresh[1 - i] {
            return;
        }
        if fresh[i] && !fresh[1 - i] && path.is_some_and(|p| other.has_diff_of(&p)) {
            // The second agent changed this file later. Its diff comes to where
            // the other one is, as somebody may be reading there.
            let views = [other, &self.panels[i]].map(|p| p.pane.view.clone());
            DiffView::put_at(views, place, &self.scrolling);
        } else {
            self.open_at_change();
        }
    }

    pub fn reset(&self) {
        // Looks that are under way belong to the old repo.
        let (started, _) = self.turn.get();
        self.turn.set((started, started));
        self.memory.borrow_mut().clear();
        self.seen.borrow_mut().clear();
        self.chosen.replace(None);
        self.opened.replace(None);
        self.by_hand.set(false);
        self.ours.set(0);
        self.gone.set(0);
        self.store.remove_all();
        for p in &self.panels {
            p.working.replace(Cancel::new()).cancel();
            p.path.replace(None);
            p.showing.replace(None);
            p.direct.set(false);
            p.loading.set(false);
            p.fresh.set(false);
            p.pane.say("");
        }
        self.split.leave();
        self.root.set_visible_child_name("reading");
    }

    pub fn fit(&self, room: Room) {
        let narrow = room == Room::Narrow;
        // It is in the menu too, and there how an agent is doing matters more.
        self.panels.iter().for_each(|p| p.terminal.set_visible(room != Room::Medium));
        self.one.set_visible(narrow);
        self.rows.set_visible(narrow);
        self.columns.set_css_classes(if narrow { &["agent-columns"] } else { &["agent-columns", "tall"] });
        self.show_panels();
        self.show_from();
    }

    /// Where the copies come from is left out where the task needs the room.
    fn show_from(&self) {
        let on = !self.split.is_narrow() && !self.from.text().is_empty();
        self.from_word.set_visible(on);
        self.from.set_visible(on);
        self.age.set_opacity(if on { 1.0 } else { 0.0 });
    }

    fn show_panels(&self) {
        let two = self.panels[1].path.borrow().is_some();
        let narrow = self.split.is_narrow();
        let second = two && self.tabs[1].is_active();
        self.panels[0].root.set_visible(!narrow || !second);
        self.panels[1].root.set_visible(two && (!narrow || second));
        self.tabs[1].set_visible(two);
    }

    fn find(&self, path: &Path) -> Option<(Workspace, Result<Glance>)> {
        self.seen.borrow().iter().find(|s| s.0.path == path).cloned()
    }

    fn glance(&self, path: Option<&PathBuf>) -> Option<Glance> {
        self.find(path?)?.1.ok()
    }

    /// The first two copies, unless the user chose others that are still there.
    fn choose_panels(&self) {
        let seen = self.seen.borrow();
        let mut order: Vec<&Workspace> = seen.iter().map(|s| &s.0).collect();
        order.sort_by_key(|w| !w.is_ours());
        for p in &self.panels {
            if p.at().is_some_and(|at| !order.iter().any(|w| w.path == at)) {
                p.path.replace(None);
                p.showing.replace(None);
                p.direct.set(false);
            }
        }
        // Whoever is left moves to the front.
        if self.panels[0].path.borrow().is_none() {
            self.panels[0].path.replace(self.panels[1].path.take());
        }
        for (i, p) in self.panels.iter().enumerate() {
            if p.path.borrow().is_none() {
                let other = self.panels[1 - i].at();
                let next = order.iter().find(|w| Some(&w.path) != other.as_ref());
                p.path.replace(next.map(|w| w.path.clone()));
            }
        }
    }

    fn current(&self) -> Option<Row> {
        read(self.selection.selected_item().as_ref())
    }

    /// Changes only rows that are different, so that the list stays in place.
    fn set_rows(&self, new: &[Row]) {
        let old: Vec<Row> = (0..self.store.n_items()).filter_map(|i| read(self.store.item(i).as_ref())).collect();
        let most = old.len().min(new.len());
        let start = (0..most).take_while(|i| old[*i] == new[*i]).count();
        let end = (0..most - start).take_while(|i| old[old.len() - 1 - i] == new[new.len() - 1 - i]).count();
        self.quiet.set(true);
        if start + end < old.len() || start + end < new.len() {
            let fresh: Vec<glib::BoxedAnyObject> =
                new[start..new.len() - end].iter().cloned().map(glib::BoxedAnyObject::new).collect();
            self.store.splice(start as u32, (old.len() - start - end) as u32, &fresh);
        }
        let want = self.chosen.borrow().clone();
        let at = want.and_then(|p| new.iter().position(|r| r.path == p)).or((!new.is_empty()).then_some(0));
        if self.selection.selected() != at.map_or(gtk::INVALID_LIST_POSITION, |a| a as u32) {
            self.selection.set_selected(at.map_or(gtk::INVALID_LIST_POSITION, |a| a as u32));
        }
        self.chosen.replace(at.map(|a| new[a].path.clone()));
        self.quiet.set(false);
    }
}

fn read(o: Option<&glib::Object>) -> Option<Row> {
    let o = o?.downcast_ref::<glib::BoxedAnyObject>()?;
    Some(o.borrow::<Row>().clone())
}

/// Two lines: the file, and what the copies did to it.
fn factory(wide: &Rc<[Cell<i32>; 2]>) -> gtk::SignalListItemFactory {
    let f = gtk::SignalListItemFactory::new();
    f.connect_setup(|_, o| {
        let Some(item) = o.downcast_ref::<gtk::ListItem>() else { return };
        let words = ui::cell(gtk::Orientation::Vertical, 0);
        words.set_hexpand(true);
        words.set_valign(gtk::Align::Center);
        let path = ui::label("", &["m"]);
        path.set_ellipsize(gtk::pango::EllipsizeMode::Start);
        words.append(&path);
        words.append(&ui::label("", &["small", "faint"]));
        let line = ui::cell(gtk::Orientation::Horizontal, 8);
        line.append(&words);
        for _ in 0..2 {
            let l = ui::label("", &["m"]);
            l.set_xalign(1.0);
            l.set_ellipsize(gtk::pango::EllipsizeMode::None);
            line.append(&l);
        }
        item.set_child(Some(&line));
    });
    let wide = wide.clone();
    f.connect_bind(move |_, o| {
        let Some(item) = o.downcast_ref::<gtk::ListItem>() else { return };
        let (Some(line), Some(r)) = (item.child(), read(item.item().as_ref())) else { return };
        let next = |w: &gtk::Widget| w.next_sibling();
        let Some(words) = line.first_child() else { return };
        let label = |w: Option<gtk::Widget>| w.and_downcast::<gtk::Label>();
        let (Some(path), Some(note)) = (label(words.first_child()), label(words.last_child())) else { return };
        let first = next(&words);
        let second = first.as_ref().and_then(next);
        show_path(&path, &r.path);
        path.set_tooltip_text(Some(&r.path.to_string()));
        note.set_text(&r.note);
        note.set_css_classes(&["small", if r.warn { "warn" } else { "faint" }]);
        let mut say = format!("{}, {}", r.path, r.note);
        for (i, w) in [first, second].into_iter().enumerate() {
            let Some(l) = label(w) else { continue };
            l.set_width_request(wide[i].get());
            l.set_visible(wide[i].get() > 0);
            l.set_text(&short_count(r.counts[i]));
            let all = r.counts[i].map(|(a, d)| format!("{a} added, {d} deleted"));
            l.set_tooltip_text(all.as_deref());
            if let Some(a) = all {
                say.push_str(&format!(", {a}"));
            }
        }
        item.set_accessible_label(&say);
    });
    f
}

/// The number that says most: what came, or else what went.
fn short_count(c: Option<(usize, usize)>) -> String {
    match c {
        Some((0, d)) if d > 0 => format!("-{d}"),
        Some((a, _)) => format!("+{a}"),
        None => String::new(),
    }
}

/// Copies from when the app was called Perch are in "perch-git". Git knows where
/// each one is, so they need nothing here.
const DATA: &str = "headrail";

fn data_dir() -> PathBuf {
    glib::user_data_dir().join(DATA)
}

/// One agent twice gets two names.
fn free_names(agents: &[Option<&Agent>], taken: &[String]) -> Vec<String> {
    let mut v: Vec<String> = Vec::new();
    for a in agents {
        let base = a.map_or("terminal", |a| a.program);
        let free = |n: &String| !v.contains(n) && !taken.contains(n);
        let name = (1..)
            .map(|i| if i == 1 { base.to_owned() } else { format!("{base}-{i}") })
            .find(free)
            .unwrap_or_else(|| base.to_owned());
        v.push(name);
    }
    v
}

/// "Claude Code 2" for the folder "claude-2". Others keep the name of their folder.
fn title_of(w: &Workspace) -> String {
    let name = w.name();
    if !w.is_ours() {
        return name;
    }
    let (base, number) = match name.rsplit_once('-') {
        Some((b, n)) if n.parse::<u32>().is_ok() => (b, format!(" {n}")),
        _ => (name.as_str(), String::new()),
    };
    match tools::AGENTS.iter().find(|a| a.program == base) {
        Some(a) => format!("{}{number}", a.name),
        None if base == "terminal" => format!("Terminal{number}"),
        None => name,
    }
}

fn is_agent(program: &str) -> bool {
    tools::AGENTS.iter().any(|a| a.program == program)
}

/// What runs in the folder. Headrail cannot know if an agent is finished.
fn doing(running: &[String]) -> String {
    if running.iter().any(|r| is_agent(r)) {
        return "running".into();
    }
    if running.is_empty() { "not running".into() } else { format!("{} is open", running.join(", ")) }
}

fn when(t: SystemTime) -> String {
    let passed = SystemTime::now().duration_since(t).unwrap_or_default().as_secs();
    match passed {
        0..3 => "just now".into(),
        3..60 => format!("{passed} s ago"),
        _ => ui::ago_short(t.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)),
    }
}

fn state_of(w: &Workspace, g: &Result<Glance>) -> String {
    let Ok(g) = g else {
        return if w.missing { "its folder is gone".into() } else { "cannot be read".into() };
    };
    let mut s = if w.is_ours() { String::new() } else { "other worktree, ".into() };
    s.push_str(&doing(&g.running));
    match g.last_change {
        Some(t) => s.push_str(&format!(", changed {}", when(t))),
        None => s.push_str(", no changes yet"),
    }
    s
}

/// A warning about a file of one copy: "codex deleted a test".
fn found(name: &str, s: &Summary) -> Option<(Rule, String)> {
    let rule = s.warnings.iter().map(|w| w.rule).min()?;
    let text = match rule {
        Rule::TestsDeleted => format!("{name} deleted a test"),
        Rule::TestsSkipped => format!("{name} skips a test"),
        Rule::ChecksRemoved => format!("{name} removed test checks"),
        _ => format!("{} in {name}", rule.title()),
    };
    Some((rule, text))
}

/// Every file that one of the two changed, those that are the same last.
fn rows_of(names: [&str; 2], a: &Glance, b: Option<&Glance>) -> Vec<Row> {
    let of = |g: &Glance, p: &RepoPath| {
        let at = g.files.iter().position(|f| f.path == *p)?;
        Some((g.files[at].change, g.summaries.get(at)?.clone()))
    };
    let compared: HashMap<RepoPath, Sides> = b
        .map(|b| Repo::compare_workspaces(a, b))
        .unwrap_or_default()
        .into_iter()
        .map(|c| (c.path.clone(), c.sides))
        .collect();
    let all: BTreeSet<&RepoPath> =
        a.files.iter().chain(b.iter().flat_map(|b| b.files.iter())).map(|f| &f.path).collect();
    let mut rows: Vec<(bool, Row)> = all
        .into_iter()
        .map(|p| {
            let (x, y) = (of(a, p), b.and_then(|b| of(b, p)));
            let warned = |i: usize, s: &Option<(Change, Summary)>| s.as_ref().and_then(|s| found(names[i], &s.1));
            let note = match (warned(0, &x), warned(1, &y)) {
                (Some(l), Some(r)) if l.0 == r.0 => Some(match l.0 {
                    Rule::TestsDeleted => "Both deleted a test".to_owned(),
                    Rule::TestsSkipped => "Both skip a test".to_owned(),
                    Rule::ChecksRemoved => "Both removed test checks".to_owned(),
                    rule => format!("{} in both", rule.title()),
                }),
                (l, r) => l.into_iter().chain(r).min_by_key(|w| w.0).map(|w| w.1),
            };
            let sides = compared.get(p).copied();
            let plain = || match (sides, x.as_ref().map(|x| x.0)) {
                (Some(Sides::OnlyFirst), _) => format!("Only in {}", names[0]),
                (Some(Sides::OnlySecond), _) => format!("Only in {}", names[1]),
                (Some(Sides::Same), _) => "Same change".to_owned(),
                (Some(Sides::Different), _) => "Different code".to_owned(),
                (None, Some(Change::New)) => "New file".to_owned(),
                (None, Some(Change::Deleted)) => "Deleted".to_owned(),
                (None, _) => "Changed".to_owned(),
            };
            let count = |s: Option<(Change, Summary)>| s.map(|s| (s.1.added, s.1.deleted));
            let (warn, note) = (note.is_some(), note.unwrap_or_else(plain));
            (sides == Some(Sides::Same), Row { path: p.clone(), note, warn, counts: [count(x), count(y)] })
        })
        .collect();
    rows.sort_by(|a, b| (a.0, &a.1.path).cmp(&(b.0, &b.1.path)));
    rows.into_iter().map(|r| r.1).collect()
}

impl App {
    pub fn connect_agents(self: &Rc<Self>) {
        let a = &self.agents;
        a.selection.connect_selected_item_notify(glib::clone!(
            #[weak(rename_to = app)]
            self,
            move |_| {
                if !app.agents.quiet.get()
                    && let Some(r) = app.agents.current()
                {
                    app.agents.chosen.replace(Some(r.path));
                    app.agents.by_hand.set(true);
                    app.show_agent_diffs();
                }
            }
        ));
        a.list.connect_activate(glib::clone!(
            #[weak(rename_to = app)]
            self,
            move |_, _| app.agents.split.enter_if_narrow()
        ));
        a.list.set_single_click_activate(false);
        let click = gtk::GestureClick::new();
        click.connect_released(glib::clone!(
            #[weak(rename_to = app)]
            self,
            move |_, _, _, _| {
                // After the list has chosen the row.
                glib::idle_add_local_once(move || app.agents.split.enter_if_narrow());
            }
        ));
        a.list.add_controller(click);
        for b in [&a.bring_back, &a.empty_back] {
            b.connect_clicked(glib::clone!(
                #[weak(rename_to = app)]
                self,
                move |_| ui::spawn(app.bring_back_agent())
            ));
        }
        a.tabs[1].connect_toggled(glib::clone!(
            #[weak(rename_to = app)]
            self,
            move |_| app.agents.show_panels()
        ));
        for (i, p) in a.panels.iter().enumerate() {
            self.connect_panel(i, p);
        }
        // Both diffs scroll together. Whichever moves takes the other along.
        for i in 0..2 {
            let other = a.panels[1 - i].pane.view.scroll().downgrade();
            let moving = a.scrolling.clone();
            a.panels[i].pane.view.scroll().connect_value_changed(move |s| {
                let Some(o) = other.upgrade().filter(|_| !moving.replace(true)) else { return };
                o.set_value(s.value().min(o.upper() - o.page_size()));
                moving.set(false);
            });
        }
    }

    fn connect_panel(self: &Rc<Self>, i: usize, p: &Panel) {
        let with = |f: fn(Rc<Self>, PathBuf)| {
            let app = Rc::downgrade(self);
            move || {
                if let Some(app) = app.upgrade()
                    && let Some(at) = app.agents.panels[i].at()
                {
                    f(app, at);
                }
            }
        };
        let f = with(|app, at| app.start_agent(&at, None));
        p.terminal.connect_clicked(move |_| f());
        let f = with(|app, at| ui::spawn(async move { app.keep_agent(&at).await }));
        p.keep.connect_clicked(move |_| f());
        let group = gio::SimpleActionGroup::new();
        let add = |name: &str, f: Box<dyn Fn()>| {
            let a = gio::SimpleAction::new(name, None);
            a.connect_activate(move |_, _| f());
            group.add_action(&a);
        };
        add(
            "open",
            Box::new(with(|app, at| {
                if let Some(w) = app.windows() {
                    w.open(at);
                }
            })),
        );
        add("terminal", Box::new(with(|app, at| app.start_agent(&at, None))));
        add("remove", Box::new(with(|app, at| ui::spawn(async move { app.remove_agents(vec![at]).await }))));
        let app = Rc::downgrade(self);
        add(
            "direct",
            Box::new(move || {
                let Some(app) = app.upgrade() else { return };
                let p = &app.agents.panels[i];
                p.direct.set(!p.direct.get());
                app.show_agents();
            }),
        );
        let show = gio::SimpleAction::new("show", Some(glib::VariantTy::STRING));
        let app = Rc::downgrade(self);
        show.connect_activate(move |_, v| {
            let (Some(app), Some(path)) = (app.upgrade(), v.and_then(|v| v.get::<String>())) else { return };
            let a = &app.agents;
            let found = a.seen.borrow().iter().map(|s| s.0.path.clone()).find(|p| p.to_string_lossy() == path);
            if let Some(path) = found {
                // The one that was here takes the place of the other.
                if a.panels[1 - i].at().as_ref() == Some(&path) {
                    a.panels[1 - i].path.replace(a.panels[i].at());
                }
                a.panels[i].path.replace(Some(path));
                app.show_agents();
            }
        });
        group.add_action(&show);
        p.root.insert_action_group("agent", Some(&group));
    }

    /// Keeps looking while the view is open, and counts now and then while
    /// there are copies, so that the foot of the window is right.
    pub fn watch_agents(self: &Rc<Self>) {
        if self.agents.running.replace(true) {
            return;
        }
        let weak = Rc::downgrade(self);
        ui::spawn(async move {
            for tick in 0u32.. {
                let Some(app) = weak.upgrade() else { return };
                let showing = app.is_showing("agents");
                if app.session().is_none() || (!showing && app.agents.ours.get() == 0 && tick > 0) {
                    app.agents.running.set(false);
                    return;
                }
                if !app.window.is_suspended() {
                    if showing {
                        app.look_at_agents().await;
                    } else if tick.is_multiple_of(SELDOM) {
                        app.count_agents().await;
                    }
                }
                drop(app);
                glib::timeout_future(PAUSE).await;
            }
        });
    }

    fn say_agents(&self, ours: usize, running: usize) {
        self.agents.ours.set(ours);
        let count = if ours == 0 { String::new() } else { ours.to_string() };
        let words = if ours == 0 { String::new() } else { ui::count(ours, "copy", "copies") };
        self.nav.set_count("agents", &count, &words);
        StatusBar::say(&self.stat.agents, (running > 0).then(|| ui::count(running, "agent running", "agents running")));
    }

    async fn count_agents(self: &Rc<Self>) {
        let Some(s) = self.session() else { return };
        let repo = s.repo.clone();
        let r = ui::blocking(move || {
            let ours: Vec<Workspace> = repo.workspaces()?.into_iter().filter(Workspace::is_ours).collect();
            let busy = ours.iter().filter(|w| running_in(&w.path).iter().any(|r| is_agent(r))).count();
            Ok((ours.len(), busy))
        })
        .await;
        if let Ok((ours, busy)) = r
            && self.is_current(&s)
        {
            self.say_agents(ours, busy);
        }
    }

    /// Reads all copies once and shows them.
    async fn look_at_agents(self: &Rc<Self>) {
        let Some(s) = self.session() else { return };
        let a = &self.agents;
        let me = a.turn.get().0 + 1;
        a.turn.set((me, a.turn.get().1));
        let known = a.memory.borrow().clone();
        let (repo, stop) = (s.repo.clone(), s.closed.clone());
        let r = ui::blocking(move || {
            let mut out: Vec<(Seen, Arc<Memory>)> = Vec::new();
            for w in repo.workspaces()? {
                let m = known.get(&w.path).cloned().unwrap_or_default();
                let g = match m.sums.lock() {
                    Ok(mut sums) => repo.look_at(&w, &m.ids, &mut sums, &stop),
                    Err(_) => Err(headrail_core::Error::cancelled()),
                };
                stop.check()?;
                out.push(((w, g), m));
            }
            Ok((out, repo.removed_workspaces()?.len()))
        })
        .await;
        if !self.is_current(&s) || a.turn.get().1 >= me {
            return;
        }
        a.turn.set((a.turn.get().0, me));
        match r {
            Ok((all, gone)) => {
                let (seen, memory): (Vec<Seen>, Vec<_>) = all.into_iter().unzip();
                a.memory.replace(seen.iter().map(|s| s.0.path.clone()).zip(memory).collect());
                a.seen.replace(seen);
                a.gone.set(gone);
                self.show_agents();
            }
            Err(e) if e.kind == Kind::Cancelled => {}
            Err(e) => {
                a.seen.borrow_mut().clear();
                a.empty_text.set_text(&e.message);
                a.root.set_visible_child_name("empty");
            }
        }
    }

    fn show_agents(self: &Rc<Self>) {
        let a = &self.agents;
        a.choose_panels();
        let ours: Vec<Workspace> = a.seen.borrow().iter().map(|s| s.0.clone()).filter(Workspace::is_ours).collect();
        let running = |g: &Result<Glance>| g.as_ref().is_ok_and(|g| g.running.iter().any(|r| is_agent(r)));
        let busy = a.seen.borrow().iter().filter(|(w, g)| w.is_ours() && running(g)).count();
        self.say_agents(ours.len(), busy);
        for b in [&a.bring_back, &a.empty_back] {
            b.set_visible(a.gone.get() > 0);
        }
        if a.seen.borrow().is_empty() {
            a.empty_text.set_text(
                "Run two agents on the same task, each in its own copy of this repo. Then keep the better result.",
            );
            a.root.set_visible_child_name("empty");
            return;
        }
        a.root.set_visible_child_name("board");
        let was_empty = a.store.n_items() == 0;

        let first = a.panels[0].at().and_then(|p| ours.iter().find(|w| w.path == p)).or(ours.first());
        let task = first.and_then(Workspace::task).map(str::to_owned);
        a.title.set_text(&task.unwrap_or_else(|| match ours.len() {
            0 => "Other worktrees of this repo".into(),
            n => ui::count(n, "agent", "agents"),
        }));
        a.title.set_tooltip_text(Some(&a.title.text()));
        let from = first.and_then(Workspace::from).map(|(b, c)| format!("{}@{}", b.unwrap_or("no branch"), &c[..7]));
        a.from.set_text(&from.unwrap_or_default());
        let age = first.and_then(Workspace::made).map(|t| ui::ago_short(t as i64)).unwrap_or_default();
        a.age.set_text(age.strip_suffix(" ago").unwrap_or(&age));
        a.show_from();
        a.remove_all.set_visible(!ours.is_empty());

        let mut names = [String::new(), String::new()];
        for (i, p) in a.panels.iter().enumerate() {
            let Some((w, g)) = p.at().and_then(|at| a.find(&at)) else { continue };
            names[i] = w.name();
            self.show_panel(i, &w, &g);
        }
        a.show_panels();
        self.show_agent_rows();

        // As wide as the names are, but never more than two short words.
        for i in 0..2 {
            a.names[i].set_text(&names[i]);
            a.names[i].set_tooltip_text(Some(&names[i]));
            let wide = if names[i].is_empty() { 0 } else { (names[i].chars().count() as i32 * 8).clamp(44, 84) };
            a.names[i].set_visible(wide > 0);
            a.names[i].set_size_request(wide, -1);
            if a.wide[i].replace(wide) != wide {
                // Rows ask for the width only when they are bound.
                a.store.remove_all();
            }
        }
        let (x, y) = (a.glance(a.panels[0].path.borrow().as_ref()), a.glance(a.panels[1].path.borrow().as_ref()));
        let two = x.is_some() && y.is_some();
        let one = x.or(y.clone()).unwrap_or_default();
        let rows = rows_of([&names[0], &names[1]], &one, y.as_ref().filter(|_| two));
        let all = ui::count(rows.len(), "file", "files");
        a.differ.set_text(&match rows.len() {
            0 => "No changes yet".into(),
            _ if !two => all,
            n => {
                let same = a.same_files();
                format!("{} of {all} differ", n - same).replace("1 files", "1 file")
            }
        });
        // Where they disagree is what matters most.
        let now = a.chosen.borrow().clone();
        let differs = |r: &&Row| r.note == "Different code";
        if !a.by_hand.get() && !rows.iter().filter(differs).any(|r| Some(&r.path) == now.as_ref()) {
            let best = rows.iter().find(differs).or(rows.first());
            a.chosen.replace(best.map(|r| r.path.clone()));
        }
        a.set_rows(&rows);
        if was_empty && a.store.n_items() > 0 {
            a.list.scroll_to(0, gtk::ListScrollFlags::NONE, None);
        }
        self.show_agent_diffs();
    }

    fn show_panel(self: &Rc<Self>, i: usize, w: &Workspace, g: &Result<Glance>) {
        let a = &self.agents;
        let p = &a.panels[i];
        let (name, title) = (w.name(), title_of(w));
        p.title.set_text(&title);
        p.title.set_tooltip_text(Some(&w.path.to_string_lossy()));
        a.tabs[i].set_label(&title);
        ui::name(&p.root, &title);
        ui::name(&p.keep, &format!("Keep: {name}"));
        ui::name(&p.terminal, &format!("Terminal: {name}"));
        p.more.set_tooltip_text(Some(&format!("More: {name}")));
        ui::name(&p.more, &format!("More: {name}"));
        let state = state_of(w, g);
        p.state.set_text(&state);
        let programs = g.as_ref().map(|g| g.running.join(", ")).unwrap_or_default();
        let tip = if programs.is_empty() { state } else { format!("{state}\nOpen in this folder: {programs}") };
        p.state.set_tooltip_text(Some(&tip));
        p.branch.set_text(w.branch.as_deref().unwrap_or("no branch"));
        p.branch.set_tooltip_text(w.branch.as_deref());
        p.keep.set_sensitive(g.as_ref().is_ok_and(|g| !g.files.is_empty()));
        let (mut files, mut commits, mut warn, mut why) = (String::new(), String::new(), String::new(), String::new());
        p.counts.set_visible(false);
        if let Ok(g) = g {
            files = ui::count(g.files.len(), "file", "files");
            if !g.files.is_empty() {
                p.counts.set_visible(true);
                show_counts(&p.counts, g.added(), g.deleted());
            }
            if g.commits > 0 {
                commits = ui::count(g.commits, "commit", "commits");
            }
            let mut all: Vec<_> = g.summaries.iter().flat_map(|s| &s.warnings).collect();
            all.sort_by_key(|w| w.rule);
            warn = match &all[..] {
                [] => String::new(),
                [one] => one.rule.title().to_owned(),
                more => ui::count(more.len(), "warning", "warnings"),
            };
            why = all.iter().map(|w| format!("{}: {}", w.rule.title(), w.what)).collect::<Vec<_>>().join("\n");
        }
        for (l, text) in [(&p.files, files), (&p.commits, commits), (&p.warn, warn)] {
            l.set_visible(!text.is_empty());
            l.set_text(&text);
        }
        p.warn.set_tooltip_text(Some(&why).filter(|w| !w.is_empty()).map(String::as_str));

        let other = a.panels[1 - i].at().and_then(|o| a.find(&o)).map(|o| o.0);
        let part = gio::Menu::new();
        part.append(Some("Open terminal"), Some("agent.terminal"));
        part.append(Some("Open in its own window"), Some("agent.open"));
        if let Some(o) = &other {
            let text =
                if p.direct.get() { "Compare with the start".to_owned() } else { format!("Compare with {}", o.name()) };
            part.append(Some(&text), Some("agent.direct"));
        }
        let menu = gio::Menu::new();
        menu.append_section(None, &part);
        if !w.is_main {
            let part = gio::Menu::new();
            part.append(Some("Remove\u{2026}"), Some("agent.remove"));
            menu.append_section(None, &part);
        }
        set_menu(&p.more, &menu);
        let all = a.seen.borrow();
        p.choose.set_visible(all.len() > 2);
        let menu = gio::Menu::new();
        for (w, _) in all.iter().filter(|s| s.0.path != w.path) {
            let item = gio::MenuItem::new(Some(&title_of(w)), None);
            item.set_action_and_target_value(Some("agent.show"), Some(&w.path.to_string_lossy().to_variant()));
            menu.append_item(&item);
        }
        set_menu(&p.choose, &menu);
    }

    /// The copies as rows of the list, for a window with room for one panel.
    fn show_agent_rows(self: &Rc<Self>) {
        let a = &self.agents;
        let mut row = a.rows.first_child();
        for (i, p) in a.panels.iter().enumerate() {
            let Some((w, g)) = p.at().and_then(|at| a.find(&at)) else { continue };
            let b = row.clone().and_downcast::<gtk::Button>().unwrap_or_else(|| {
                let words = ui::column(0);
                words.set_hexpand(true);
                words.set_valign(gtk::Align::Center);
                words.append(&ui::label("", &["b"]));
                words.append(&ui::label("", &["small", "faint"]));
                let line = ui::row(8);
                line.append(&words);
                let counts = ui::label("", &["m"]);
                counts.set_ellipsize(gtk::pango::EllipsizeMode::None);
                line.append(&counts);
                let b = gtk::Button::builder().child(&line).css_classes(["agent-row"]).build();
                b.connect_clicked(glib::clone!(
                    #[weak(rename_to = app)]
                    self,
                    move |_| {
                        app.agents.tabs[i].set_active(true);
                        app.agents.split.enter_if_narrow();
                    }
                ));
                a.rows.append(&b);
                b
            });
            row = b.next_sibling();
            let line = b.child();
            let words = line.as_ref().and_then(gtk::Widget::first_child);
            let label = |w: Option<gtk::Widget>| w.and_downcast::<gtk::Label>();
            let state = state_of(&w, &g);
            if let (Some(t), Some(s), Some(c)) = (
                label(words.as_ref().and_then(gtk::Widget::first_child)),
                label(words.as_ref().and_then(gtk::Widget::last_child)),
                label(line.and_then(|l| l.last_child())),
            ) {
                t.set_text(&title_of(&w));
                s.set_text(&state);
                match g.as_ref().ok().filter(|g| !g.files.is_empty()) {
                    Some(g) => show_counts(&c, g.added(), g.deleted()),
                    None => c.set_text(""),
                }
            }
            ui::name(&b, &format!("Open {}, {state}", title_of(&w)));
        }
        while let Some(r) = row {
            row = r.next_sibling();
            a.rows.remove(&r);
        }
    }

    /// The chosen file in both panels. Reads only what is not there yet.
    fn show_agent_diffs(self: &Rc<Self>) {
        let a = &self.agents;
        let Some(s) = self.session() else { return };
        let new = *a.opened.borrow() != *a.chosen.borrow();
        a.opened.replace(a.chosen.borrow().clone());
        for (i, p) in a.panels.iter().enumerate() {
            let Some((w, g)) = p.at().and_then(|at| a.find(&at)) else { continue };
            let g = match g {
                Ok(g) => g,
                Err(e) => {
                    p.showing.replace(None);
                    p.pane.say(if w.missing { "This folder is gone." } else { &e.message });
                    continue;
                }
            };
            let Some(path) = a.chosen.borrow().clone() else {
                p.showing.replace(None);
                p.pane.say("");
                continue;
            };
            let other = a.panels[1 - i].at().and_then(|o| a.find(&o)).and_then(|(w, g)| Some((w, g.ok()?)));
            let direct = other.filter(|_| p.direct.get()).and_then(|(o, og)| {
                let c = Repo::compare_workspaces(&og, &g).into_iter().find(|c| c.path == path)?;
                Some((o, c))
            });
            let own = g.files.iter().find(|f| f.path == path).cloned();
            let want = match (&direct, &own) {
                (Some((o, c)), _) => Showing::Direct(w.path.clone(), o.path.clone(), c.clone()),
                (None, Some(f)) => Showing::Own(w.path.clone(), f.clone()),
                (None, None) => Showing::Nothing(w.path.clone(), path.clone()),
            };
            if p.showing.borrow().as_ref() == Some(&want) {
                continue;
            }
            if new || !p.has_diff_of(&path) {
                p.fresh.set(true);
            }
            p.showing.replace(Some(want));
            let cancel = Cancel::new();
            p.working.replace(cancel.clone()).cancel();
            p.loading.set(direct.is_some() || own.is_some());
            let same = direct.as_ref().is_some_and(|d| d.1.sides == Sides::Same);
            let about = direct.as_ref().map(|(o, _)| format!("compared with {}", o.name())).unwrap_or_default();
            if direct.is_none() && own.is_none() {
                p.pane.show_text(&path, &format!("{} did not change this file.", w.name()));
                continue;
            }
            let (repo, stop, name) = (s.repo.clone(), cancel.clone(), path.clone());
            let app = Rc::downgrade(self);
            ui::spawn(async move {
                let r = ui::blocking(move || match (&direct, &own) {
                    (Some((o, c)), _) => repo.compare_file((o, &w), c, LARGE, &stop),
                    (None, Some(f)) => repo.workspace_diff(&w, f, LARGE, &stop),
                    (None, None) => Err(headrail_core::Error::cancelled()),
                })
                .await;
                let Some(app) = app.upgrade().filter(|_| !cancel.is_cancelled()) else { return };
                let p = &app.agents.panels[i];
                p.loading.set(false);
                let place = app.agents.panels[1 - i].pane.view.scroll().value();
                match r {
                    Ok(_) if same => p.pane.show_text(&name, "The same in both."),
                    Ok(d) => p.pane.show(&name, d),
                    Err(e) if e.kind == Kind::Cancelled => {}
                    Err(e) => {
                        // The agent may have written just now. The next look tries again.
                        p.showing.replace(None);
                        p.pane.show_error(&name, &e);
                    }
                }
                p.pane.about.set_text(&about);
                app.agents.give_place(i, place);
            });
        }
    }

    /// A terminal in the folder, with the agent in it if there is one.
    fn start_agent(&self, path: &Path, agent: Option<&Agent>) {
        if !self.terminal_at(path, agent) {
            self.toast("Headrail found no terminal that it knows. Choose one in the settings.");
        }
    }

    pub async fn add_agents(self: Rc<Self>) {
        let Some(s) = self.session() else { return };
        self.show_view("agents");
        let repo = s.repo.clone();
        let (ignored, there) = ui::blocking(move || {
            Ok((repo.ignored_files(&Cancel::new()).unwrap_or_default(), repo.workspaces().unwrap_or_default()))
        })
        .await
        .unwrap_or_default();
        if !self.is_current(&s) {
            return;
        }
        let taken: Vec<String> = there.iter().map(Workspace::name).collect();
        let task = there.iter().find(|w| w.is_ours()).and_then(Workspace::task).unwrap_or_default();
        let first = !there.iter().any(Workspace::is_ours);
        let f = Form::new(if first { "Add agents" } else { "Add agent" }, "Add");
        let changes = s.files().len();
        let mut text = String::from(
            "Each agent gets its own copy of this repo, on its own branch, and a terminal. Give all of them the same task, then keep the result you like best.",
        );
        if changes > 0 {
            let n = ui::count(changes, "uncommitted change stays", "uncommitted changes stay");
            text.push_str(&format!(" The copies start from your last commit. Your {n} here."));
        }
        f.body.append(&ui::text(&text, &["dim"]));
        let note = dialogs::entry("Task (a note for you, the agents do not get it)", task);
        let here = tools::agents();
        let mut names: Vec<&str> = here.iter().map(|a| a.name).collect();
        names.push("Only a terminal");
        let start = if first { 2.0 } else { 1.0 };
        let how_many = adw::SpinRow::with_range(1.0, 4.0, 1.0);
        how_many.set_title("How many");
        how_many.set_value(start);
        let who: Vec<adw::ComboRow> = (0..4)
            .map(|i| {
                let r = adw::ComboRow::builder()
                    .title(format!("Agent {}", i + 1))
                    .model(&gtk::StringList::new(&names))
                    .build();
                r.set_selected((i % here.len().max(1)) as u32);
                r
            })
            .collect();
        let g = adw::PreferencesGroup::new();
        g.add(&note);
        g.add(&how_many);
        who.iter().for_each(|r| g.add(r));
        f.body.append(&g);
        let rows: Vec<glib::WeakRef<adw::ComboRow>> = who.iter().map(ObjectExt::downgrade).collect();
        let update = move |s: &adw::SpinRow| {
            for (i, r) in rows.iter().enumerate() {
                if let Some(r) = r.upgrade() {
                    r.set_visible(i < s.value() as usize);
                }
            }
        };
        update(&how_many);
        how_many.connect_value_notify(update);
        let ticks = copy_rows(&f.body, &ignored);
        let words = note.clone();
        let app = Rc::downgrade(&self);
        let (problem, dialog) = (f.problem.clone(), f.dialog.downgrade());
        f.yes.connect_clicked(move |yes| {
            let Some(app) = app.upgrade() else { return };
            let n = how_many.value() as usize;
            let picked: Vec<Option<&'static Agent>> =
                who.iter().take(n).map(|r| here.get(r.selected() as usize).copied()).collect();
            let copy: Vec<RepoPath> =
                ignored.iter().zip(&ticks).filter(|(_, t)| t.is_active()).map(|(i, _)| i.path.clone()).collect();
            let (names, task) = (free_names(&picked, &taken), words.text().to_string());
            let (yes, problem, dialog) = (yes.clone(), problem.clone(), dialog.clone());
            yes.set_sensitive(false);
            ui::spawn(async move {
                let r = app
                    .act("Making the copies", move |r, _, cancel, on_line| {
                        r.make_workspaces(&folder_for(r, &data_dir()), &names, &task, &copy, cancel, on_line)
                    })
                    .await;
                yes.set_sensitive(true);
                match r {
                    Ok(made) => {
                        if let Some(d) = dialog.upgrade() {
                            d.force_close();
                        }
                        for (w, a) in made.iter().zip(picked) {
                            app.start_agent(&w.path, a);
                        }
                        app.look_at_agents().await;
                        app.watch_agents();
                    }
                    Err(e) => problem.error(&e),
                }
            });
        });
        f.dialog.present(Some(&self.window));
        note.grab_focus();
    }

    async fn keep_agent(self: &Rc<Self>, path: &Path) {
        let Some((w, g)) = self.agents.find(path) else { return };
        let title = title_of(&w);
        if g.is_ok_and(|g| g.running.iter().any(|r| is_agent(r))) {
            let body = "Its work may not be finished. You get the files as they are right now.";
            if !dialogs::confirm(self, &format!("{title} is running. Keep it already?"), body, "Keep", Tone::Normal)
                .await
            {
                return;
            }
        }
        match self.act("Bringing it over", move |r, cache, cancel, _| r.keep_workspace(&w, cache, cancel)).await {
            Ok(k) => {
                self.show_view("changes");
                let (a, n) = (Rc::downgrade(self), ui::count(k.files.len(), "file", "files"));
                let text = format!("{n} from {title}. Nothing is committed yet.");
                self.toast_action(&text, "Undo", move || {
                    let (Some(app), before, files) = (a.upgrade(), k.before.clone(), k.files.clone()) else { return };
                    ui::spawn(async move {
                        let r = app
                            .act("Undoing", move |r, cache, cancel, _| r.restore(&before, Some(&files), cache, cancel))
                            .await;
                        match r {
                            Ok(_) => app.toast("Everything is as it was before"),
                            Err(e) => dialogs::show_error(&app, &e).await,
                        }
                    });
                });
            }
            Err(e) => dialogs::show_error(self, &e).await,
        }
    }

    pub async fn remove_all_agents(self: Rc<Self>) {
        self.show_view("agents");
        self.look_at_agents().await;
        let ours: Vec<PathBuf> =
            self.agents.seen.borrow().iter().filter(|s| s.0.is_ours()).map(|s| s.0.path.clone()).collect();
        if ours.is_empty() {
            return self.toast("There are no agents to remove");
        }
        self.remove_agents(ours).await;
    }

    async fn remove_agents(self: &Rc<Self>, paths: Vec<PathBuf>) {
        let Some(s) = self.session() else { return };
        let list: Vec<(Workspace, Glance)> =
            paths.iter().filter_map(|p| self.agents.find(p)).map(|(w, g)| (w, g.unwrap_or_default())).collect();
        let (repo, ask) = (s.repo.clone(), list.clone());
        let open = ui::blocking(move || {
            ask.iter().map(|(w, g)| repo.unfinished(w, g, &Cancel::new())).collect::<Result<Vec<_>>>()
        })
        .await;
        let open = match open {
            Ok(o) => o,
            Err(e) => return dialogs::show_error(self, &e).await,
        };
        let mut body = String::new();
        if list.iter().any(|(w, _)| !w.is_ours()) {
            body.push_str("Another tool made this one, and may still need it.\n\n");
        }
        for ((w, _), o) in list.iter().zip(&open).filter(|(_, o)| !o.is_empty()) {
            if list.len() > 1 {
                body.push_str(&format!("{}: ", title_of(w)));
            }
            body.push_str(&format!("{}\n\n", o.join("\n")));
        }
        body.push_str("Headrail saves the files first, so you can bring them back. Commits stay on their branch.");
        let title = match &list[..] {
            [] => return,
            [(w, _)] => format!("Remove {}?", title_of(w)),
            [_, _] => "Remove both agents?".to_owned(),
            many => format!("Remove all {} agents?", many.len()),
        };
        if !dialogs::confirm(self, &title, &body, "Remove", Tone::Danger).await {
            return;
        }
        // A window without a folder would only show errors.
        for (w, _) in &list {
            if let Some(other) = self.windows().and_then(|all| all.with(&w.path)) {
                if Rc::ptr_eq(&other, self) || other.is_busy() {
                    return self.toast(&format!("{} is busy in another window", title_of(w)));
                }
                other.close_dialogs();
                other.window.close();
            }
        }
        let done: Arc<Mutex<Vec<Removed>>> = Arc::default();
        let n = list.len();
        let kept = done.clone();
        let r = self
            .act("Removing", move |r, _, cancel, _| {
                for (w, _) in list {
                    let gone = r.remove_workspace(&w, &IdCache::default(), cancel)?;
                    if let Ok(mut d) = kept.lock() {
                        d.push(gone);
                    }
                }
                Ok(())
            })
            .await;
        let done = done.lock().map(|d| d.clone()).unwrap_or_default();
        self.look_at_agents().await;
        if let Err(e) = r {
            return dialogs::show_error(self, &e).await;
        }
        let app = Rc::downgrade(self);
        self.toast_action(&format!("{} removed", ui::count(n, "agent", "agents")), "Undo", move || {
            let (Some(app), done) = (app.upgrade(), done.clone()) else { return };
            ui::spawn(async move { app.bring_back_agents(done).await });
        });
    }

    async fn bring_back_agents(self: &Rc<Self>, list: Vec<Removed>) {
        let r = self
            .act("Bringing it back", move |r, _, c, _| list.iter().try_for_each(|g| r.bring_back_workspace(g, c)))
            .await;
        self.look_at_agents().await;
        if let Err(e) = r {
            dialogs::show_error(self, &e).await;
        }
    }

    async fn bring_back_agent(self: Rc<Self>) {
        let Some(s) = self.session() else { return };
        let repo = s.repo.clone();
        let list = match ui::blocking(move || repo.removed_workspaces()).await {
            Ok(l) => l,
            Err(e) => return dialogs::show_error(&self, &e).await,
        };
        let names: Vec<(String, String)> = list
            .iter()
            .take(6)
            .enumerate()
            .map(|(i, r)| {
                let name = r.path.file_name().unwrap_or_default().to_string_lossy().into_owned();
                (i.to_string(), format!("{name}, removed {}", ui::ago((r.saved.meta.created / 1000) as i64)))
            })
            .collect();
        let ways: Vec<(&str, &str)> = names.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
        let body = "It comes back in the same place, with its files as they were.";
        if let Some(gone) =
            dialogs::choose(&self, "Bring back an agent", body, &ways).await.and_then(|i| list.into_iter().nth(i))
        {
            self.bring_back_agents(vec![gone]).await;
        }
    }
}

impl Agents {
    /// How many files are the same in both panels.
    fn same_files(&self) -> usize {
        let (a, b) = (self.glance(self.panels[0].at().as_ref()), self.glance(self.panels[1].at().as_ref()));
        match (a, b) {
            (Some(a), Some(b)) => Repo::compare_workspaces(&a, &b).iter().filter(|c| c.sides == Sides::Same).count(),
            _ => 0,
        }
    }
}

/// An open menu would close if it got a new content.
fn set_menu(b: &gtk::MenuButton, m: &gio::Menu) {
    let open = b.popover().is_some_and(|p| p.is_visible());
    if !open {
        b.set_menu_model(Some(m));
    }
}

/// Asks for each ignored file. Nothing is ticked, because `.env` files are
/// often secret.
fn copy_rows(body: &gtk::Box, ignored: &[Ignored]) -> Vec<gtk::CheckButton> {
    if ignored.is_empty() {
        return Vec::new();
    }
    let g = adw::PreferencesGroup::builder()
        .title("Copy these too?")
        .description("Git ignores them, so the copies start without them. An agent can read what you copy.")
        .build();
    let ticks = ignored
        .iter()
        .map(|i| {
            let c = gtk::CheckButton::builder().valign(gtk::Align::Center).build();
            let name = i.path.to_string();
            ui::name(&c, &name);
            let row = adw::ActionRow::builder().use_markup(false).title(&name).activatable_widget(&c).build();
            if i.secret {
                row.set_subtitle("May hold passwords or keys");
            }
            row.add_prefix(&c);
            g.add(&row);
            c
        })
        .collect();
    body.append(&g);
    ticks
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_free() {
        let claude = tools::AGENTS.iter().find(|a| a.program == "claude");
        assert_eq!(free_names(&[claude, claude, None], &["claude".into()]), ["claude-2", "claude-3", "terminal"]);
        assert_eq!(doing(&["claude".into(), "zsh".into()]), "running");
        assert_eq!(doing(&["zsh".into()]), "zsh is open");
        assert_eq!([Some((3, 1)), Some((0, 6)), Some((0, 0)), None].map(short_count), ["+3", "-6", "+0", ""]);
    }
}
