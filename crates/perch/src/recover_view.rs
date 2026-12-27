//! Recover: the screen that helps when something went wrong. It looks at the
//! repo first and puts what fits at the top. Each fix shows the commits now
//! and after it, and the git commands that do the same.

use crate::dialogs::{self, Problem};
use crate::glyph;
use crate::shell::Split;
use crate::ui;
use crate::window::{App, Session};
use adw::prelude::*;
use gtk::glib;
use perch_core::branch::{Branch, tidy_branch_name};
use perch_core::commit::Pick;
use perch_core::fix::{Fixed, Target, Undo};
use perch_core::git::OnLine;
use perch_core::history::Commit;
use perch_core::plan::{Line, Mark, Plan};
use perch_core::repo::Operation;
use perch_core::snapshot::{IdCache, Point};
use perch_core::trouble::{Finding, Fit, Look, Trouble};
use perch_core::{Cancel, Error, Kind, Repo, RepoPath, Result};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};

type Job = Box<dyn FnOnce(&Repo, &IdCache, &Cancel, OnLine<'_>) -> Result<Fixed> + Send>;

enum Action {
    Fix(Job),
    /// All files, by the same way as in Review.
    Restore(Box<Point>),
}

/// What the page would do with what is filled in now.
#[derive(Default)]
struct Offer {
    /// `None` while something is missing.
    action: Option<Action>,
    button: String,
    plan: Plan,
    /// If the answers change what the page is about.
    title: Option<&'static str>,
}

impl Offer {
    fn new(button: impl Into<String>, plan: Plan, job: Option<Job>) -> Self {
        Self { action: job.map(Action::Fix), button: button.into(), plan, title: None }
    }
}

type Maker = Rc<dyn Fn() -> Offer>;
/// Reads which rows are ticked.
type Ticked = Rc<dyn Fn() -> Vec<usize>>;

/// The newest fix, so that it can be undone after its message is gone.
pub struct LastFix {
    session: Weak<Session>,
    done: String,
    /// Put into the commit box by the fix.
    message: String,
    undo: Undo,
}

/// The files of one saved state, by its name, and which of them are ticked.
type SavedFiles = (String, Vec<RepoPath>, Ticked);

/// More would not help anybody to choose.
const FEW: usize = 12;

/// Everything that was read for the screen.
struct Found {
    look: Rc<Look>,
    /// Those of this computer.
    branches: Vec<Branch>,
    points: Vec<Point>,
}

pub struct Recover {
    pub split: Rc<Split>,
    list: gtk::ListBox,
    /// What each row of the list stands for.
    rows: RefCell<Vec<Option<Trouble>>>,
    title: gtk::Label,
    note: gtk::Label,
    scroll: gtk::ScrolledWindow,
    found: RefCell<Option<Rc<Found>>>,
    /// To notice whether anything changed.
    made_from: RefCell<String>,
    chosen: Cell<Option<Trouble>>,
    page: RefCell<Option<Rc<Page>>>,
    /// What the user filled in, so that it survives a second look at the repo.
    kept: Rc<RefCell<HashMap<String, String>>>,
    /// The list is being filled, so a selection is not a choice.
    quiet: Cell<bool>,
    /// Why the fix did not work. Stays when the page is made again.
    failed: Rc<RefCell<Option<Error>>>,
    wants_focus: Cell<bool>,
    /// The page and not the list is what the user came for.
    to_field: Cell<bool>,
    working: RefCell<Cancel>,
    /// There is no room for two columns.
    narrow: Cell<bool>,
}

/// The page of one problem.
struct Page {
    body: gtk::Box,
    /// Questions, above what will happen.
    top: gtk::Box,
    picture: gtk::Box,
    sides: [gtk::Box; 2],
    git: gtk::Box,
    dollars: gtk::Label,
    commands: gtk::Label,
    problem: Problem,
    foot: gtk::Box,
    yes: gtk::Button,
    make: RefCell<Option<Maker>>,
    plan: RefCell<Plan>,
    /// The field to begin with.
    first: RefCell<Option<gtk::Widget>>,
    /// Things next to each other that go below each other in a narrow window.
    pairs: RefCell<Vec<gtk::Box>>,
    kept: Rc<RefCell<HashMap<String, String>>>,
    failed: Rc<RefCell<Option<Error>>>,
    title: gtk::Label,
    choices: RefCell<Vec<gtk::CheckButton>>,
    /// Perch goes to another choice, and not the user.
    by_itself: Cell<bool>,
}

fn titled(title: &str, inside: &impl IsA<gtk::Widget>) -> gtk::Box {
    let b = ui::column(5);
    b.append(&ui::label(title, &["dim"]));
    b.append(inside);
    b
}

fn row_of(l: &Line) -> gtk::Box {
    let row = ui::row(10);
    row.add_css_class("plan-line");
    let touched = l.mark == Mark::Touched;
    if l.mark != Mark::File {
        let star = ui::label(if l.aside { "  *" } else { "*" }, &["m", if touched { "warn" } else { "acc" }]);
        star.set_size_request(34, -1);
        star.set_ellipsize(gtk::pango::EllipsizeMode::None);
        row.append(&star);
    }
    let id = if l.id.is_empty() && l.mark != Mark::File { "new" } else { &l.id };
    if !id.is_empty() {
        let id = ui::label(
            id,
            &[
                "m",
                if l.mark == Mark::File {
                    "warn"
                } else if touched {
                    "ink"
                } else {
                    "faint"
                },
            ],
        );
        id.set_ellipsize(gtk::pango::EllipsizeMode::None);
        id.set_width_chars(7);
        row.append(&id);
    }
    let text = ui::label(&l.text, &[if touched || l.mark == Mark::File { "ink" } else { "dim" }]);
    if l.mark == Mark::File {
        text.add_css_class("m");
        text.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
    }
    row.append(&text);
    // The current branch says most. The others are one number with a tooltip.
    let first = l.names.iter().find(|n| n.1).or(l.names.first());
    if let Some((name, current)) = first {
        let r = ui::label(name, if *current { &["ref", "me"] } else { &["ref"] });
        r.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        r.set_width_chars(name.chars().count().min(12) as i32);
        r.set_max_width_chars(22);
        r.set_valign(gtk::Align::Center);
        r.set_tooltip_text(Some(name));
        row.append(&r);
    }
    if l.names.len() > 1 {
        let all: Vec<&str> = l.names.iter().map(|n| n.0.as_str()).collect();
        let r = ui::label(&format!("+{}", all.len() - 1), &["dim", "small"]);
        r.set_ellipsize(gtk::pango::EllipsizeMode::None);
        r.set_tooltip_text(Some(&all.join(", ")));
        row.append(&r);
    }
    row
}

impl Page {
    fn new(r: &Recover) -> Rc<Self> {
        let body = ui::column(20);
        body.add_css_class("recover");
        let top = ui::column(16);
        let picture = ui::row(0);
        picture.set_homogeneous(true);
        picture.add_css_class("plan");
        let sides = ["Now", "After"].map(|t| {
            let all = ui::column(6);
            all.add_css_class("plan-side");
            all.append(&ui::label(t, &["dim"]));
            let lines = ui::column(0);
            all.append(&lines);
            picture.append(&all);
            lines
        });
        let dollars = ui::label("", &["m", "faint"]);
        let commands = ui::text("", &["m"]);
        commands.set_selectable(true);
        commands.set_hexpand(true);
        ui::name(&commands, "Git commands");
        let code = ui::row(8);
        code.add_css_class("commands");
        code.append(&dollars);
        code.append(&commands);
        let git = titled("Git commands", &code);
        let problem = Problem::new();
        problem.root().set_margin_start(0);
        problem.root().set_margin_end(0);
        let yes = gtk::Button::builder().css_classes(["suggested-action", "tall"]).valign(gtk::Align::Center).build();
        let foot = ui::row(12);
        foot.append(&yes);
        for w in [&top, &picture, &git, problem.root(), &foot] {
            body.append(w);
        }
        [&picture, &git, &foot].into_iter().for_each(|w| w.set_visible(false));
        Rc::new(Self {
            body,
            top,
            picture: picture.clone(),
            sides,
            git,
            dollars,
            commands,
            problem,
            foot,
            yes,
            make: RefCell::default(),
            plan: RefCell::default(),
            first: RefCell::default(),
            pairs: RefCell::new(vec![picture]),
            kept: r.kept.clone(),
            failed: r.failed.clone(),
            title: r.title.clone(),
            choices: RefCell::default(),
            by_itself: Cell::new(false),
        })
    }

    fn text(&self, text: &str) {
        self.top.append(&ui::text(text, &[]));
    }

    fn set_narrow(&self, narrow: bool) {
        let o = if narrow { gtk::Orientation::Vertical } else { gtk::Orientation::Horizontal };
        for p in self.pairs.borrow().iter() {
            p.set_orientation(o);
            if narrow { p.add_css_class("narrow") } else { p.remove_css_class("narrow") }
        }
    }

    /// Next to each other, or below each other where there is no room.
    fn pair(&self, one: &impl IsA<gtk::Widget>, two: &impl IsA<gtk::Widget>) {
        let b = ui::row(16);
        b.set_homogeneous(true);
        b.append(one);
        b.append(two);
        self.top.append(&b);
        self.pairs.borrow_mut().push(b);
    }

    /// What the fix leaves alone, and how to do it.
    fn offer(&self, safe: &str, make: impl Fn() -> Offer + 'static) {
        let l = ui::text(safe, &["dim"]);
        l.set_hexpand(true);
        self.foot.append(&l);
        self.foot.set_visible(true);
        self.make.replace(Some(Rc::new(make)));
        self.update();
    }

    fn update(&self) {
        let make = self.make.borrow().clone();
        let Some(o) = make.map(|m| m()) else { return };
        self.yes.set_sensitive(o.action.is_some());
        self.yes.set_label(&o.button);
        if let Some(t) = o.title {
            self.title.set_text(t);
        }
        if *self.plan.borrow() == o.plan {
            return;
        }
        self.picture.set_visible(!o.plan.now.is_empty());
        for (side, lines) in self.sides.iter().zip([&o.plan.now, &o.plan.after]) {
            while let Some(c) = side.first_child() {
                side.remove(&c);
            }
            lines.iter().for_each(|l| side.append(&row_of(l)));
        }
        self.git.set_visible(!o.plan.commands.is_empty());
        self.commands.set_text(&o.plan.commands.join("\n"));
        // One sign for each command, also if a message has several lines.
        let signs: Vec<String> =
            o.plan.commands.iter().map(|c| format!("${}", "\n".repeat(c.matches('\n').count()))).collect();
        self.dollars.set_text(&signs.join("\n"));
        self.plan.replace(o.plan);
    }

    /// Calls `update` whenever this changes. Holds on to nothing, because the
    /// page holds `w`.
    fn follow(self: &Rc<Self>, w: &impl IsA<glib::Object>, property: &str) {
        let me = Rc::downgrade(self);
        w.connect_notify_local(Some(property), move |_, _| {
            if let Some(me) = me.upgrade() {
                me.quiet();
                me.update();
            }
        });
    }

    fn quiet(&self) {
        self.failed.replace(None);
        self.problem.say("");
    }

    fn keep(&self, key: &str, value: String) {
        self.kept.borrow_mut().insert(key.to_owned(), value);
    }

    fn kept(&self, key: &str) -> Option<String> {
        self.kept.borrow().get(key).cloned()
    }

    /// A field for one line of text.
    fn field(self: &Rc<Self>, key: &'static str, title: &str, text: &str, hint: &str, code: bool) -> gtk::Entry {
        let e = gtk::Entry::builder().placeholder_text(hint).text(self.kept(key).as_deref().unwrap_or(text)).build();
        e.add_css_class("tall");
        if code {
            e.add_css_class("m");
        }
        e.set_widget_name(key);
        ui::name(&e, title);
        let me = Rc::downgrade(self);
        e.connect_changed(move |e| {
            if let Some(me) = me.upgrade() {
                me.keep(key, e.text().into());
            }
        });
        let yes = self.yes.downgrade();
        e.connect_activate(move |_| {
            if let Some(b) = yes.upgrade().filter(WidgetExt::is_sensitive) {
                b.emit_clicked();
            }
        });
        self.follow(&e, "text");
        e
    }

    /// "How many commits".
    fn how_many(self: &Rc<Self>, own: &[Commit], start: usize) -> gtk::SpinButton {
        let s = gtk::SpinButton::with_range(1.0, own.len().max(1) as f64, 1.0);
        s.set_value(self.kept("count").and_then(|n| n.parse().ok()).unwrap_or(start as f64));
        s.set_numeric(true);
        s.add_css_class("m");
        s.add_css_class("tall");
        s.set_widget_name("count");
        let me = Rc::downgrade(self);
        s.connect_value_changed(move |s| {
            if let Some(me) = me.upgrade() {
                me.keep("count", s.value().to_string());
            }
        });
        self.follow(&s, "value");
        s
    }

    /// Rows of which one is chosen: what tells it apart, name, detail. Returns
    /// how to read which.
    fn choices(self: &Rc<Self>, title: &str, rows: &[(String, String, String)]) -> Rc<dyn Fn() -> usize> {
        let b = ui::column(0);
        b.add_css_class("picks");
        let mut all: Vec<gtk::CheckButton> = Vec::new();
        // Without a group a single one would look like a tick.
        let group = gtk::CheckButton::new();
        for (_, title, detail) in rows {
            let c = gtk::CheckButton::new();
            c.set_group(Some(&group));
            c.set_child(Some(&pick_row(title, detail, false)));
            ui::name(&c, &format!("{title}, {detail}"));
            b.append(&c);
            all.push(c);
        }
        let at = self.kept("choice").and_then(|t| rows.iter().position(|r| r.0 == t)).unwrap_or(0);
        if let Some(c) = all.get(at) {
            c.set_active(true);
        }
        // Only from here on it is a choice of the user, which is kept.
        for (c, (key, ..)) in all.iter().zip(rows) {
            let (me, key) = (Rc::downgrade(self), key.clone());
            c.connect_toggled(move |c| {
                if let (true, Some(me)) = (c.is_active(), me.upgrade())
                    && !me.by_itself.get()
                {
                    me.keep("choice", key.clone());
                }
            });
            self.follow(c, "active");
        }
        self.top.append(&titled(title, &b));
        self.choices.replace(all.clone());
        Rc::new(move || all.iter().position(|c| c.is_active()).unwrap_or(0))
    }

    /// Rows with a tick each: name, detail, ticked. Returns which are ticked.
    /// `of` is what they belong to.
    fn ticks(self: &Rc<Self>, of: &str, rows: &[(String, String, bool)]) -> (gtk::Box, Ticked) {
        let b = ui::column(0);
        b.add_css_class("picks");
        let all: Vec<gtk::CheckButton> = rows
            .iter()
            .map(|(title, detail, on)| {
                let key = format!("tick {of} {title}");
                let on = self.kept(&key).map_or(*on, |v| v == "on");
                let c = gtk::CheckButton::builder().active(on).child(&pick_row(title, detail, true)).build();
                ui::name(&c, &if detail.is_empty() { title.clone() } else { format!("{title}, {detail}") });
                let me = Rc::downgrade(self);
                c.connect_toggled(move |c| {
                    if let Some(me) = me.upgrade() {
                        me.keep(&key, if c.is_active() { "on" } else { "off" }.into());
                    }
                });
                self.follow(&c, "active");
                b.append(&c);
                c
            })
            .collect();
        let read = move || all.iter().enumerate().filter(|(_, c)| c.is_active()).map(|(i, _)| i).collect();
        (b, Rc::new(read))
    }

    /// A commit message in two fields, and how to read it.
    fn message(self: &Rc<Self>, old: &str) -> Rc<dyn Fn() -> String> {
        let (one, more) = old.split_once('\n').unwrap_or((old, ""));
        let summary = self.field("summary", "Message", one.trim(), "Summary", false);
        let text = gtk::TextView::builder()
            .wrap_mode(gtk::WrapMode::WordChar)
            .accepts_tab(false)
            .css_classes(["message"])
            .build();
        text.buffer().set_text(self.kept("description").as_deref().unwrap_or(more.trim()));
        ui::name(&text, "Description, optional");
        text.set_widget_name("description");
        let scroll = gtk::ScrolledWindow::builder()
            .child(&text)
            .min_content_height(66)
            .max_content_height(160)
            .propagate_natural_height(true)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .css_classes(["field", "area"])
            .build();
        let me = Rc::downgrade(self);
        let read_all = |b: &gtk::TextBuffer| b.text(&b.start_iter(), &b.end_iter(), false).to_string();
        text.buffer().connect_changed(move |b| {
            if let Some(me) = me.upgrade() {
                me.keep("description", read_all(b));
                me.quiet();
                me.update();
            }
        });
        let b = ui::column(8);
        b.append(&summary);
        b.append(&scroll);
        self.top.append(&titled("Message", &b));
        self.first.replace(Some(summary.clone().upcast()));
        Rc::new(move || {
            let more = read_all(&text.buffer());
            let more = more.trim();
            if more.is_empty() {
                summary.text().trim().to_owned()
            } else {
                format!("{}\n\n{more}", summary.text().trim())
            }
        })
    }
}

fn pick_row(title: &str, detail: &str, code: bool) -> gtk::Box {
    let b = ui::row(12);
    let t = ui::label(title, if code { &["m"] } else { &[] });
    t.set_ellipsize(if code { gtk::pango::EllipsizeMode::Middle } else { gtk::pango::EllipsizeMode::End });
    b.append(&t);
    if !detail.is_empty() {
        b.append(&ui::label(detail, &["dim", "small"]));
    }
    b
}

/// A new branch with a name, or one that exists.
#[derive(Clone)]
struct Where {
    name: gtk::Entry,
    pick: gtk::DropDown,
    /// The field for the name shows, and not the list.
    is_new: Rc<Cell<bool>>,
    list: Rc<Vec<Branch>>,
    root: gtk::Box,
}

#[derive(Clone)]
enum Chosen {
    New(String),
    Existing(Branch),
}

impl Chosen {
    fn target(&self) -> Target<'_> {
        match self {
            Self::New(n) => Target::New(n),
            Self::Existing(b) => Target::Existing(b),
        }
    }
    fn name(&self) -> &str {
        match self {
            Self::New(n) => n,
            Self::Existing(b) => &b.name,
        }
    }
    fn branch(&self) -> Option<&Branch> {
        match self {
            Self::New(_) => None,
            Self::Existing(b) => Some(b),
        }
    }
}

/// Stands for the name while none is typed.
const NAMELESS: &str = "new-branch";

impl Where {
    fn new(p: &Rc<Page>, list: Vec<Branch>, can_be_new: bool, prefer: Option<&str>) -> Self {
        let name = p.field("branch", "New branch", "", NAMELESS, true);
        let names: Vec<&str> = list.iter().map(|b| b.name.as_str()).collect();
        let pick = gtk::DropDown::from_strings(&names);
        pick.add_css_class("tall");
        ui::name(&pick, "Branch");
        let kept = p.kept("to");
        if let Some(at) = kept.as_deref().or(prefer).and_then(|n| names.iter().position(|x| *x == n)) {
            pick.set_selected(at as u32);
        }
        let is_new = Rc::new(Cell::new(can_be_new && p.kept("kind").as_deref() != Some("existing")));
        let title = ui::label("", &["dim"]);
        title.set_hexpand(true);
        let other = gtk::Button::builder().css_classes(["txt", "tight"]).build();
        other.set_visible(can_be_new && !list.is_empty());
        let line = ui::row(8);
        line.append(&title);
        line.append(&other);
        let root = ui::column(5);
        for w in [line.upcast_ref::<gtk::Widget>(), name.upcast_ref(), pick.upcast_ref()] {
            root.append(w);
        }
        let show = {
            let (name, pick, is_new) = (name.downgrade(), pick.downgrade(), is_new.clone());
            move |other: &gtk::Button| {
                let new = is_new.get();
                title.set_text(if new { "New branch" } else { "Branch" });
                other.set_label(if new { "Choose an existing one" } else { "Make a new one" });
                if let (Some(n), Some(p)) = (name.upgrade(), pick.upgrade()) {
                    n.set_visible(new);
                    p.set_visible(!new);
                }
            }
        };
        show(&other);
        let (me, new) = (Rc::downgrade(p), is_new.clone());
        other.connect_clicked(move |b| {
            new.set(!new.get());
            show(b);
            if let Some(p) = me.upgrade() {
                p.keep("kind", if new.get() { "new" } else { "existing" }.into());
                p.quiet();
                p.update();
            }
        });
        let (me, list) = (Rc::downgrade(p), Rc::new(list));
        let l = list.clone();
        pick.connect_selected_notify(move |d| {
            if let (Some(p), Some(b)) = (me.upgrade(), l.get(d.selected() as usize)) {
                p.keep("to", b.name.clone());
            }
        });
        p.follow(&pick, "selected");
        if can_be_new {
            p.first.replace(Some(name.clone().upcast()));
        }
        Self { name, pick, is_new, list, root }
    }

    fn get(&self) -> Option<Chosen> {
        if self.is_new.get() {
            let name = tidy_branch_name(&self.name.text());
            return (!name.is_empty()).then_some(Chosen::New(name));
        }
        self.list.get(self.pick.selected() as usize).cloned().map(Chosen::Existing)
    }

    /// For the picture, also while there is no name yet.
    fn or_nameless(&self) -> Chosen {
        self.get().unwrap_or_else(|| Chosen::New(NAMELESS.into()))
    }
}

fn when(p: &Point) -> String {
    ui::ago_short((p.meta.created / 1000) as i64)
}

fn commits(n: usize) -> String {
    ui::count(n, "commit", "commits")
}

fn operation(l: &Look) -> &'static str {
    match l.status.operation {
        Some(Operation::Rebase) => "rebase",
        Some(Operation::CherryPick) => "cherry-pick",
        Some(Operation::Revert) => "revert",
        _ => "merge",
    }
}

/// What the fix does, as the title of its page.
fn heading(t: Trouble, l: &Look) -> String {
    match t {
        Trouble::Stuck => return format!("Stop the {}", operation(l)),
        Trouble::Detached if l.loose > 0 => "Give your commits a branch",
        Trouble::Detached => "Go back to a branch",
        Trouble::PushRejected => "Combine with the server",
        Trouble::NotForGit => "Take files out of your commits",
        Trouble::SentSecret => "Stop tracking a file",
        Trouble::WrongBranch => "Move commits to another branch",
        Trouble::ForgotFile => "Add files to the last commit",
        Trouble::WrongMessage => "Reword the last commit",
        Trouble::BackToChanges => "Take commits back as changes",
        Trouble::LostWork => "Bring back lost changes",
        Trouble::DeletedBranch => "Bring back a branch",
        Trouble::SentMistake => "Revert a pushed commit",
        Trouble::EarlierState => "Restore an earlier state",
    }
    .into()
}

impl Recover {
    pub fn new() -> Self {
        let list = gtk::ListBox::builder().css_classes(["plain", "problems"]).build();
        ui::name(&list, "What went wrong");
        let scroll =
            gtk::ScrolledWindow::builder().child(&list).vexpand(true).hscrollbar_policy(gtk::PolicyType::Never).build();
        let head = ui::row(8);
        head.add_css_class("head");
        head.append(&ui::label("Recover", &["b"]));
        let side = ui::column(0);
        side.append(&head);
        side.append(&scroll);

        let back = glyph::button("back", "Back to the list (Esc)");
        back.add_css_class("back");
        back.set_valign(gtk::Align::Center);
        let title = ui::label("", &["b"]);
        title.set_hexpand(true);
        let note = ui::label("", &["dim"]);
        note.set_ellipsize(gtk::pango::EllipsizeMode::None);
        let head = ui::row(8);
        head.add_css_class("head");
        head.append(&back);
        head.append(&title);
        head.append(&note);
        let scroll = gtk::ScrolledWindow::builder().vexpand(true).hscrollbar_policy(gtk::PolicyType::Never).build();
        let main = ui::column(0);
        main.append(&head);
        main.append(&scroll);
        main.set_size_request(300, -1);
        Self {
            split: Split::new(&side, &main, &back),
            list,
            rows: RefCell::default(),
            title,
            note,
            scroll,
            found: RefCell::default(),
            made_from: RefCell::default(),
            chosen: Cell::new(None),
            page: RefCell::default(),
            kept: Rc::default(),
            quiet: Cell::new(false),
            failed: Rc::default(),
            wants_focus: Cell::new(false),
            to_field: Cell::new(false),
            working: RefCell::default(),
            narrow: Cell::new(false),
        }
    }

    pub fn reset(&self) {
        self.working.replace(Cancel::new()).cancel();
        self.found.replace(None);
        self.made_from.replace(String::new());
        self.failed.replace(None);
        self.chosen.set(None);
        self.kept.borrow_mut().clear();
        self.page.replace(None);
        self.scroll.set_child(gtk::Widget::NONE);
        self.title.set_text("");
        self.note.set_text("");
        self.quiet.set(true);
        self.list.remove_all();
        self.quiet.set(false);
        self.rows.borrow_mut().clear();
        self.split.leave();
    }

    fn select(&self, t: Trouble) {
        let at = self.rows.borrow().iter().position(|r| *r == Some(t));
        if let Some(row) = at.and_then(|i| self.list.row_at_index(i as i32)) {
            self.list.select_row(Some(&row));
        }
    }
}

impl App {
    pub fn connect_recover(self: &Rc<Self>) {
        let r = &self.recover;
        r.list.connect_row_selected(glib::clone!(
            #[weak(rename_to = app)]
            self,
            move |_, row| {
                let r = &app.recover;
                let t = row.and_then(|w| r.rows.borrow().get(w.index() as usize).copied().flatten());
                if r.quiet.get() || t.is_none() || r.chosen.get() == t {
                    return;
                }
                r.chosen.set(t);
                // What was filled in belongs to the other problem.
                r.kept.borrow_mut().clear();
                r.failed.replace(None);
                app.show_trouble();
            }
        ));
        r.list.connect_row_activated(glib::clone!(
            #[weak(rename_to = app)]
            self,
            move |_, _| {
                let r = &app.recover;
                r.split.enter_if_narrow();
                let page = r.page.borrow().clone();
                if let Some(w) = page.and_then(|p| p.first.borrow().clone()) {
                    w.grab_focus();
                }
            }
        ));
    }

    /// Shows the screen with one problem chosen, or what fits best.
    pub fn open_recover(self: &Rc<Self>, want: Option<(Trouble, usize)>) {
        let r = &self.recover;
        r.wants_focus.set(true);
        r.failed.replace(None);
        r.to_field.set(want.is_some());
        if let Some((t, n)) = want {
            r.kept.borrow_mut().clear();
            r.kept.borrow_mut().insert("count".into(), n.to_string());
            r.chosen.set(Some(t));
            // The page is made again with that number.
            r.made_from.replace(String::new());
        }
        self.show_view("recover");
        if want.is_some() {
            r.split.enter_if_narrow();
        }
    }

    /// Looks at the repo again. Only while the screen shows, as it reads a lot.
    pub fn refresh_recover(self: &Rc<Self>) {
        let r = &self.recover;
        let Some(s) = self.session() else { return };
        if !self.is_showing("recover") {
            return;
        }
        if r.found.borrow().is_none() && r.list.first_child().is_none() {
            r.list.append(&note_row("Looking at your repo\u{2026}"));
            r.rows.replace(vec![None]);
        }
        let cancel = Cancel::new();
        r.working.replace(cancel.clone()).cancel();
        let (repo, stop, rejected) = (s.repo.clone(), cancel.clone(), s.push_refused.get());
        ui::spawn(glib::clone!(
            #[weak(rename_to = app)]
            self,
            async move {
                let got = ui::blocking(move || {
                    let look = repo.look_for_trouble(rejected, &stop)?;
                    Ok((look, repo.branches()?, repo.points()?))
                })
                .await;
                if cancel.is_cancelled() || !app.is_current(&s) {
                    return;
                }
                let r = &app.recover;
                let (look, branches, points) = match got {
                    Ok(x) => x,
                    Err(e) => {
                        r.reset();
                        r.list.append(&note_row(&e.message));
                        return r.rows.replace(vec![None]).clear();
                    }
                };
                let branches: Vec<Branch> = branches.into_iter().filter(|b| b.remote.is_none()).collect();
                let ids: Vec<&str> = look.recent.iter().chain(&look.lost).map(|c| c.id.as_str()).collect();
                let refs: Vec<&str> = points.iter().map(|p| p.reference.as_str()).collect();
                let key = format!("{:?}{:?}{branches:?}{ids:?}{refs:?}{:?}", look.findings, look.status, look.gone);
                if r.made_from.replace(key.clone()) == key {
                    return app.focus_problems();
                }
                let head = |f: &Rc<Found>| f.look.last.as_ref().map(|c| c.id.clone());
                let new = Rc::new(Found { look: Rc::new(look), branches, points });
                let old = r.found.replace(Some(new.clone()));
                // A message or a number for another commit helps nobody.
                if old.is_some_and(|o| head(&o) != head(&new)) {
                    r.kept.borrow_mut().clear();
                }
                app.list_problems();
                app.show_trouble();
                app.focus_problems();
            }
        ));
    }

    fn focus_problems(&self) {
        let r = &self.recover;
        if !r.wants_focus.replace(false) {
            return;
        }
        // With one panel at a time the list may not be there.
        let first = r.page.borrow().as_ref().and_then(|p| p.first.borrow().clone());
        match r.list.selected_row().filter(|w| w.is_mapped() && !r.to_field.get()) {
            Some(row) => drop(row.grab_focus()),
            None => drop(first.map(|w| w.grab_focus())),
        }
    }

    fn list_problems(self: &Rc<Self>) {
        let r = &self.recover;
        let Some(found) = r.found.borrow().clone() else { return };
        let had_focus = r.list.focus_child().is_some();
        r.quiet.set(true);
        r.list.remove_all();
        let mut rows: Vec<Option<Trouble>> = Vec::new();
        let mut add = |w: &gtk::ListBoxRow, t: Option<Trouble>| {
            r.list.append(w);
            rows.push(t);
        };
        if let Some(row) = self.last_fix_row() {
            add(&title_row("Last fix"), None);
            add(&row, None);
        }
        let (likely, rest): (Vec<_>, Vec<_>) = found.look.findings.iter().partition(|f| f.fit == Fit::Likely);
        add(&title_row("Found in this repo"), None);
        if likely.is_empty() {
            add(&note_row("Nothing"), None);
        }
        for f in &likely {
            add(&problem_row(f), Some(f.trouble));
        }
        add(&title_row("Everything else"), None);
        for f in rest {
            add(&problem_row(f), Some(f.trouble));
        }
        r.rows.replace(rows);
        if r.chosen.get().is_none() {
            r.chosen.set(likely.first().map(|f| f.trouble));
        }
        if let Some(t) = r.chosen.get() {
            r.select(t);
        }
        r.quiet.set(false);
        if had_focus && let Some(row) = r.list.selected_row() {
            row.grab_focus();
        }
    }

    /// The message with "Undo" is gone after a while. This stays longer.
    fn last_fix_row(self: &Rc<Self>) -> Option<gtk::ListBoxRow> {
        let s = self.session()?;
        let last = self.last_fix.borrow();
        let l = last.as_ref().filter(|l| l.session.upgrade().is_some_and(|x| Rc::ptr_eq(&x, &s)))?;
        let b = gtk::Button::builder().label("Undo").valign(gtk::Align::Center).css_classes(["low"]).build();
        ui::name(&b, "Undo the last fix");
        b.connect_clicked(glib::clone!(
            #[weak(rename_to = app)]
            self,
            move |_| ui::spawn(app.undo_last_fix())
        ));
        let line = ui::row(8);
        let text = ui::text(&l.done, &["dim"]);
        text.set_hexpand(true);
        line.append(&text);
        line.append(&b);
        line.add_css_class("last-fix");
        Some(gtk::ListBoxRow::builder().child(&line).selectable(false).activatable(false).build())
    }

    pub async fn undo_last_fix(self: Rc<Self>) {
        let undo = match (&*self.last_fix.borrow(), self.session()) {
            (Some(l), Some(s)) if l.session.upgrade().is_some_and(|x| Rc::ptr_eq(&x, &s)) => l.undo.clone(),
            _ => return,
        };
        match self.act("Undoing the fix", move |r, cache, cancel, _| r.undo_fix(&undo, cache, cancel)).await {
            Ok(()) => {
                if let Some(l) = self.last_fix.take() {
                    self.changes.take_message_back(&l.message);
                }
                self.list_problems();
                self.toast("Everything is as it was before the fix");
            }
            Err(e) => dialogs::show_error(&self, &e).await,
        }
    }

    /// Makes the page of the chosen problem.
    fn show_trouble(self: &Rc<Self>) {
        let r = &self.recover;
        let focus = gtk::prelude::RootExt::focus(&self.window)
            .filter(|w| w.is_ancestor(&r.scroll))
            .map(|w| w.ancestor(gtk::Entry::static_type()).unwrap_or(w).widget_name());
        let (found, t) = (r.found.borrow().clone(), r.chosen.get());
        let finding = found.as_ref().and_then(|f| f.look.findings.iter().find(|x| Some(x.trouble) == t).cloned());
        let (Some(found), Some(f)) = (found, finding) else {
            r.page.replace(None);
            r.title.set_text("");
            r.note.set_text("");
            r.scroll
                .set_child(Some(&ui::text("Choose what happened. Nothing changes before you confirm it.", &["empty"])));
            return;
        };
        let p = Page::new(r);
        let able = f.fit != Fit::No;
        r.title.set_text(&if able { heading(f.trouble, &found.look) } else { f.trouble.title().to_owned() });
        r.note.set_text(match f.trouble {
            _ if !able => "",
            Trouble::Stuck if !found.look.stop_can_be_undone => "Cannot be undone",
            _ => "Can be undone",
        });
        if able {
            self.fill(&p, &found, &f);
        } else {
            p.text(&f.what);
        }
        p.yes.connect_clicked(glib::clone!(
            #[weak(rename_to = app)]
            self,
            #[weak]
            p,
            move |_| {
                let make = p.make.borrow().clone();
                let Some(action) = make.and_then(|m| m().action) else { return };
                ui::spawn(app.clone().fix(p.clone(), f.trouble, action));
            }
        ));
        if let Some(e) = &*r.failed.borrow() {
            p.problem.error(e);
        }
        p.set_narrow(r.narrow.get());
        let told = glib::clone!(
            #[weak(rename_to = app)]
            self,
            #[weak]
            p,
            move |tight| {
                app.recover.narrow.set(tight);
                p.set_narrow(tight);
            }
        );
        r.scroll.set_child(Some(&ui::at_left(&p.body, 900, r.narrow.get(), told)));
        if let Some(name) = focus
            && let Some(w) = named(p.body.upcast_ref(), &name)
        {
            w.grab_focus();
            if let Some(e) = w.downcast_ref::<gtk::Entry>() {
                e.set_position(-1);
            }
        }
        r.page.replace(Some(p));
    }

    async fn fix(self: Rc<Self>, p: Rc<Page>, trouble: Trouble, action: Action) {
        let Some(found) = self.recover.found.borrow().clone() else { return };
        p.quiet();
        let job = match action {
            Action::Restore(point) => return self.restore(*point, None).await,
            Action::Fix(job) => job,
        };
        p.yes.set_sensitive(false);
        // The page shows what it will do. If somebody commits or switches in
        // the meantime, that would no longer be true.
        let seen = (found.look.status.commit.clone(), found.look.status.head.clone());
        let r = self
            .act("Working on it", move |r, cache, cancel, on_line| {
                let now = r.status(cancel)?;
                if (now.commit, now.head) != seen {
                    return Err(Error::new(
                        Kind::ChangedMeanwhile,
                        "The repo changed in the meantime, so nothing was done. Look at the page again.",
                    ));
                }
                job(r, cache, cancel, on_line)
            })
            .await;
        let mut f = match r {
            Ok(f) => f,
            Err(mut e) => {
                p.update();
                if e.kind == Kind::IdentityMissing {
                    dialogs::identity(&self).await;
                } else if e.kind != Kind::Cancelled {
                    // Git checks this before it touches anything.
                    if e.kind == Kind::WouldOverwrite {
                        e.message.push_str(" Nothing was changed.");
                    }
                    // The page may be made again, or have been by now.
                    self.recover.failed.replace(Some(e.clone()));
                    if let Some(p) = &*self.recover.page.borrow() {
                        p.problem.error(&e);
                    }
                }
                return;
            }
        };
        self.recover.kept.borrow_mut().clear();
        self.recover.chosen.set(None);
        self.recover.split.leave();
        if let (Trouble::PushRejected, false, Some(s)) = (trouble, f.conflicts, self.session()) {
            s.push_refused.set(false);
        }
        let mut message = String::new();
        if trouble == Trouble::BackToChanges {
            f.messages.reverse();
            message = f.messages.join("\n\n");
            self.changes.offer_message(&message);
            self.show_view("changes");
        }
        if f.conflicts {
            self.show_view("changes");
            return self.toast(&f.done);
        }
        let Some(undo) = f.undo else { return self.toast(&f.done) };
        if let Some(s) = self.session() {
            self.last_fix.replace(Some(LastFix { session: Rc::downgrade(&s), done: f.done.clone(), message, undo }));
        }
        self.list_problems();
        self.show_trouble();
        let app = Rc::downgrade(&self);
        self.toast_action(&f.done, "Undo", move || {
            if let Some(app) = app.upgrade() {
                ui::spawn(app.undo_last_fix());
            }
        });
    }

    /// The questions and the promise of one fix.
    fn fill(self: &Rc<Self>, p: &Rc<Page>, found: &Rc<Found>, f: &Finding) {
        const COUNT: &str = "from the newest";
        let look = &found.look;
        let l = look.clone();
        match f.trouble {
            Trouble::WrongBranch => {
                // Without a server Perch cannot know which ones are new.
                let row = p.how_many(&look.own, if look.sent.is_empty() { 1 } else { look.own.len() });
                let count = format!("Commits to move, {COUNT}");
                ui::name(&row, &count);
                let free = found.branches.iter().filter(|b| !b.current && !b.elsewhere && !b.name.starts_with('-'));
                let to = Where::new(p, free.cloned().collect(), true, None);
                p.pair(&titled(&count, &row), &to.root);
                p.offer("Your files and the server stay as they are.", move || {
                    let (n, chosen, show) = (row.value() as usize, to.get(), to.or_nameless());
                    let plan = l.plan_move(n, show.name(), show.branch());
                    let job = chosen.map(|to| -> Job {
                        Box::new(move |r, cache, cancel, _| r.move_commits(n, &to.target(), cache, cancel))
                    });
                    let title = if show.branch().is_some() {
                        "Move commits to another branch"
                    } else {
                        "Move commits to a new branch"
                    };
                    Offer { title: Some(title), ..Offer::new(format!("Move {}", commits(n)), plan, job) }
                });
            }
            Trouble::ForgotFile => {
                let files: Vec<_> = look.can_add().cloned().collect();
                let rows: Vec<_> = files.iter().take(FEW).map(|f| (f.path.to_string(), String::new(), false)).collect();
                let (list, picked) = p.ticks("", &rows);
                p.top.append(&titled("Files to add", &list));
                if files.len() > FEW {
                    p.text("These are only the first ones. For others, or for single lines, use \u{201c}Amend\u{201d} below the commit message in Changes.");
                }
                let message = look.last.as_ref().map_or_else(String::new, Commit::message);
                p.offer("All other files stay as they are.", move || {
                    let some: Vec<_> = picked().into_iter().map(|i| files[i].clone()).collect();
                    let paths: Vec<&RepoPath> = some.iter().map(|f| &f.path).collect();
                    let plan = if some.is_empty() { Plan::default() } else { l.plan_amend(&paths, &message) };
                    let button = match some.len() {
                        0 => "Add files".into(),
                        n => format!("Add {}", ui::count(n, "file", "files")),
                    };
                    let text = message.clone();
                    let job = (!some.is_empty()).then(|| -> Job {
                        Box::new(move |r, cache, cancel, on_line| {
                            let picks: Vec<Pick<'_>> = some.iter().map(|file| Pick { file, lines: None }).collect();
                            r.change_last(&picks, &text, cache, cancel, on_line)
                        })
                    });
                    Offer::new(button, plan, job)
                });
            }
            Trouble::WrongMessage => {
                let old = look.last.as_ref().map_or_else(String::new, Commit::message);
                let read = p.message(&old);
                p.offer("No file changes. The commit is not pushed, so nobody else notices.", move || {
                    let text = read();
                    let same = text.trim() == old.trim();
                    let empty = text.lines().next().is_none_or(|l| l.trim().is_empty());
                    let plan = if same || empty { Plan::default() } else { l.plan_amend(&[], &text) };
                    let job = (!same && !empty).then(|| -> Job {
                        Box::new(move |r, cache, cancel, on_line| r.change_last(&[], &text, cache, cancel, on_line))
                    });
                    Offer::new("Reword", plan, job)
                });
            }
            Trouble::BackToChanges => {
                let row = p.how_many(&look.own, 1);
                let count = format!("Commits to take back, {COUNT}");
                ui::name(&row, &count);
                p.pair(&titled(&count, &row), &ui::row(0));
                p.offer("No file changes. What the commits did shows up in Changes again.", move || {
                    let n = row.value() as usize;
                    let job: Job = Box::new(move |r, cache, cancel, _| r.take_back(n, cache, cancel));
                    Offer::new(format!("Take back {}", commits(n)), l.plan_take_back(n), Some(job))
                });
            }
            Trouble::LostWork => self.fill_lost_work(p, look),
            Trouble::DeletedBranch => {
                let rows: Vec<_> = look
                    .gone
                    .iter()
                    .take(FEW)
                    .map(|g| {
                        let how = if g.kept.is_some() { "deleted" } else { "deleted outside of Perch, last used" };
                        (
                            format!("{} {}", g.name, g.commit),
                            g.name.clone(),
                            format!("{how} {}, newest commit: {}", ui::ago_short(g.when), g.subject),
                        )
                    })
                    .collect();
                let which = p.choices("Branch", &rows);
                let safe = look.status.branch().map_or_else(String::new, |b| format!("You stay on {b}."));
                p.offer(&format!("{safe} Nothing else changes."), move || {
                    let Some(g) = l.gone.get(which()).cloned() else { return Offer::default() };
                    let plan = l.plan_gone(&g);
                    Offer::new("Bring it back", plan, Some(Box::new(move |r, _, _, _| r.bring_back_gone(&g))))
                });
            }
            Trouble::PushRejected => {
                p.text(&f.what);
                p.offer(
                    "Nothing is sent yet. If both sides changed the same lines, you choose what to keep.",
                    move || {
                        let job: Job =
                            Box::new(|r, cache, cancel, on_line| r.combine_with_server(cache, cancel, on_line));
                        Offer::new("Fetch and combine", l.plan_combine(), Some(job))
                    },
                );
            }
            Trouble::Stuck => {
                let name = operation(look);
                p.text(&f.what);
                let undo = if look.stop_can_be_undone {
                    ""
                } else {
                    " It has several steps, so it cannot be started again with Undo."
                };
                p.offer(
                    &format!("All commits stay. What you have settled so far is saved as a recovery point.{undo}"),
                    move || {
                        let job: Job = Box::new(|r, cache, cancel, _| r.get_unstuck(cache, cancel));
                        Offer::new(format!("Stop the {name}"), l.plan_stuck(), Some(job))
                    },
                );
            }
            Trouble::Detached => {
                p.text(&f.what);
                let new = look.loose > 0;
                let list = found.branches.iter().filter(|b| !new && !b.elsewhere).cloned().collect();
                let to = Where::new(p, list, new, look.came_from.as_deref());
                p.pair(&to.root, &ui::row(0));
                p.offer("Your files stay as they are.", move || {
                    let (chosen, show) = (to.get(), to.or_nameless());
                    let plan = l.plan_attach(show.name(), show.branch());
                    let job = chosen.map(|to| -> Job {
                        Box::new(move |r, cache, cancel, on_line| {
                            r.leave_detached(&to.target(), cache, cancel, on_line)
                        })
                    });
                    Offer::new(if new { "Create branch" } else { "Switch" }, plan, job)
                });
            }
            Trouble::NotForGit => {
                let list = &look.unsent_unwanted;
                p.text("Your commits are made again without these files, as if they had never been in there.");
                let rows: Vec<_> = list.iter().map(|u| (u.path.to_string(), u.why.clone(), true)).collect();
                let (picks, picked) = p.ticks("", &rows);
                p.top.append(&titled("Files to take out", &picks));
                let ignore = gtk::CheckButton::builder()
                    .label("Add new files among them to .gitignore")
                    .active(list.iter().all(|u| u.whole))
                    .build();
                p.top.append(&ignore);
                let mut safe = "The files stay in your folder. The old commits stay on this computer as a recovery point and are never sent.".to_owned();
                if list.iter().any(|u| !u.whole) {
                    safe.push_str(" Remove the password from the file before you commit it again.");
                }
                p.offer(&safe, move || {
                    let paths: Vec<RepoPath> =
                        picked().into_iter().map(|i| l.unsent_unwanted[i].path.clone()).collect();
                    let ignore = ignore.is_active();
                    let job = (!paths.is_empty()).then(|| -> Job {
                        Box::new(move |r, cache, cancel, _| r.take_out(&paths, ignore, cache, cancel))
                    });
                    Offer::new("Take them out", Plan::default(), job)
                });
            }
            Trouble::SentSecret => {
                p.text(&f.what);
                p.text("1. Make a new password or key where you got it, and switch the old one off there. Deleting it from git is not enough. Others may have copied it already, and it stays in the old commits.");
                let paths: Vec<RepoPath> =
                    look.sent_unwanted.iter().filter(|u| u.whole && u.still_there).map(|u| u.path.clone()).collect();
                if paths.is_empty() {
                    return p.text("2. Take the old one out of the file and make a normal commit. Keep the new one in a file that git ignores. Perch does not change commits that are on the server.");
                }
                let names: Vec<String> = paths.iter().map(ToString::to_string).collect();
                p.text(&format!(
                    "2. Perch makes a commit that takes {} out of git and adds it to .gitignore, so that the new one does not get in.",
                    names.join(", ")
                ));
                p.offer(
                    "The file stays in your folder. If others work on this repo, it goes away in their folders when they pull.",
                    move || {
                        let paths = paths.clone();
                        let job: Job = Box::new(move |r, cache, cancel, on_line| {
                            r.stop_tracking(&paths, cache, cancel, on_line)
                        });
                        Offer::new("I changed it, stop tracking", Plan::default(), Some(job))
                    },
                );
            }
            Trouble::SentMistake => {
                let rows: Vec<_> = look
                    .sent
                    .iter()
                    .take(FEW)
                    .map(|c| (c.id.clone(), c.subject.clone(), format!("{}, {}", c.author, ui::ago_short(c.when))))
                    .collect();
                let which = p.choices("Commit", &rows);
                p.offer(
                    "The old commit stays in the history, so nobody gets into trouble when they pull.",
                    move || {
                        let Some(c) = l.sent.get(which()).cloned() else { return Offer::default() };
                        let plan = l.plan_revert(&c);
                        let job: Job =
                            Box::new(move |r, cache, cancel, on_line| r.revert_sent(&c, cache, cancel, on_line));
                        Offer::new("Revert", plan, Some(job))
                    },
                );
            }
            Trouble::EarlierState => {
                let points: Vec<Point> = found.points.iter().take(FEW).cloned().collect();
                let rows: Vec<_> =
                    points.iter().map(|x| (x.reference.clone(), crate::review_view::title(x), when(x))).collect();
                let which = p.choices("Saved states", &rows);
                if found.points.len() > FEW {
                    let all =
                        gtk::Button::builder().label("All saved states\u{2026}").halign(gtk::Align::Start).build();
                    all.set_action_name(Some("win.saved-states"));
                    p.top.append(&all);
                }
                let list = ui::label("", &["dim"]);
                list.set_wrap(true);
                p.top.append(&list);
                let show = self.count_of_changes(p, &points, &list);
                p.offer("Commits and branches stay as they are. Perch saves the current state first.", move || {
                    let at = which();
                    show(at);
                    let action = points.get(at).map(|x| Action::Restore(Box::new(x.clone())));
                    Offer { action, button: "Restore all files".into(), plan: Plan::default(), title: None }
                });
            }
        }
    }

    /// Says how many files a saved state would change.
    fn count_of_changes(self: &Rc<Self>, p: &Rc<Page>, points: &[Point], text: &gtk::Label) -> impl Fn(usize) + use<> {
        let (session, p, text, points) =
            (self.session().map(|s| Rc::downgrade(&s)), Rc::downgrade(p), text.downgrade(), points.to_vec());
        let shown = Rc::new(Cell::new(usize::MAX));
        move |at| {
            if shown.replace(at) == at {
                return;
            }
            let Some(s) = session.as_ref().and_then(Weak::upgrade) else { return };
            let Some(point) = points.get(at).cloned() else { return };
            let (repo, cache, p, text, shown) =
                (s.repo.clone(), s.cache.clone(), p.clone(), text.clone(), shown.clone());
            ui::spawn(async move {
                let r = ui::blocking(move || repo.changed_since(&point, &cache, &Cancel::new())).await;
                let (Some(text), true) = (text.upgrade(), shown.get() == at && p.strong_count() > 0) else { return };
                text.set_text(&match r {
                    Err(e) => e.message,
                    Ok(list) if list.is_empty() => "Your files are the same as then.".into(),
                    Ok(list) => {
                        let names: Vec<String> = list.iter().take(6).map(|f| f.path.to_string()).collect();
                        let more = if list.len() > 6 { format!(" and {} more", list.len() - 6) } else { String::new() };
                        format!("Changes {}: {}{more}", ui::count(list.len(), "file", "files"), names.join(", "))
                    }
                });
            });
        }
    }

    fn fill_lost_work(self: &Rc<Self>, p: &Rc<Page>, look: &Rc<Look>) {
        enum Source {
            Missing,
            Point(Box<Point>),
            Commit(Commit),
        }
        let mut sources = Vec::new();
        let mut rows = Vec::new();
        if !look.deleted.is_empty() {
            let names: Vec<String> = look.deleted.iter().take(3).map(|f| f.path.to_string()).collect();
            let more = if look.deleted.len() > 3 { " and others" } else { "" };
            rows.push((
                String::new(),
                "Files that are missing in the folder".to_owned(),
                format!("{}{more}", names.join(", ")),
            ));
            sources.push(Source::Missing);
        }
        for c in look.lost.iter().take(4) {
            rows.push((
                c.id.clone(),
                format!("Commit \u{201c}{}\u{201d}", c.subject),
                format!("on no branch, {}", ui::ago_short(c.when)),
            ));
            sources.push(Source::Commit(c.clone()));
        }
        for x in look.points.iter().take(FEW) {
            rows.push((x.reference.clone(), x.title.clone(), format!("saved by Perch {}", when(x))));
            sources.push(Source::Point(Box::new(x.clone())));
        }
        // What fits best comes first and is chosen.
        let fresh = look.points.first().map_or(0, |p| (p.meta.created / 1000) as i64);
        if look.deleted.is_empty() && look.lost.first().is_some_and(|c| c.when < fresh) {
            let n = look.lost.len().min(4);
            rows.rotate_left(n);
            sources.rotate_left(n);
        }
        let which = p.choices("What to bring back", &rows);
        let hold = ui::column(0);
        p.top.append(&hold);
        let name = p.field("found", "New branch for the commit", "found-again", NAMELESS, true);
        let name_box = titled("New branch for the commit", &name);
        name_box.set_visible(false);
        p.top.append(&name_box);
        let files: Rc<RefCell<Option<SavedFiles>>> = Rc::default();
        let sources = Rc::new(sources);
        let fill = {
            let (s, p, hold, files) =
                (self.session().map(|s| Rc::downgrade(&s)), Rc::downgrade(p), hold.clone(), files.clone());
            let (sources, which) = (sources.clone(), which.clone());
            let shown = Cell::new(usize::MAX);
            move || {
                let at = which();
                if shown.replace(at) == at {
                    return;
                }
                while let Some(c) = hold.first_child() {
                    hold.remove(&c);
                }
                files.replace(None);
                name_box.set_visible(matches!(sources[at], Source::Commit(_)));
                let Source::Point(point) = &sources[at] else { return };
                let Some(s) = s.as_ref().and_then(Weak::upgrade) else { return };
                let (repo, cache, point) = (s.repo.clone(), s.cache.clone(), point.clone());
                let (p, hold, files) = (p.clone(), hold.clone(), files.clone());
                // Weak, as the page holds what this is called from.
                let (sources, which) = (sources.clone(), Rc::downgrade(&which));
                ui::spawn(async move {
                    let pt = point.clone();
                    let r = ui::blocking(move || repo.differs_from(&pt, &cache, &Cancel::new())).await;
                    let (Some(p), Some(which)) = (p.upgrade(), which.upgrade()) else { return };
                    if !matches!(&sources[which()], Source::Point(x) if x.reference == point.reference) {
                        return;
                    }
                    let list = match r {
                        Ok(l) => l,
                        Err(e) => return p.problem.error(&e),
                    };
                    if list.is_empty() {
                        // The first choice should be one that helps.
                        let next = p.choices.borrow().get(at + 1).cloned();
                        if let (Some(c), None, Some(Source::Point(_))) = (next, p.kept("choice"), sources.get(at + 1)) {
                            p.by_itself.set(true);
                            c.set_active(true);
                            return p.by_itself.set(false);
                        }
                        return hold
                            .append(&ui::text("Your files are the same as then. Nothing is missing.", &["dim"]));
                    }
                    // All of them are listed, so that nothing comes back unseen.
                    let rows: Vec<_> = list
                        .iter()
                        .take(200)
                        .map(|(path, newer)| {
                            let note = if *newer { "has newer changes, which this would replace" } else { "" };
                            (path.to_string(), note.to_owned(), !newer)
                        })
                        .collect();
                    let (box_, ticked) = p.ticks(&point.reference, &rows);
                    hold.append(&titled("Files", &box_));
                    let paths = list.into_iter().take(200).map(|(p, _)| p).collect();
                    files.replace(Some((point.reference, paths, ticked)));
                    p.update();
                });
            }
        };
        let look = look.clone();
        p.offer("Other files and your branch stay as they are.", move || {
            fill();
            match sources.get(which()) {
                None => Offer::default(),
                Some(Source::Missing) => {
                    let list = look.deleted.clone();
                    let button = format!("Bring back {}", ui::count(list.len(), "file", "files"));
                    let job: Job = Box::new(move |r, cache, cancel, _| r.bring_back_files(&list, cache, cancel));
                    Offer::new(button, look.plan_files(), Some(job))
                }
                Some(Source::Commit(c)) => {
                    let (id, name) = (c.id.clone(), tidy_branch_name(&name.text()));
                    let plan = look.plan_branch(c, if name.is_empty() { NAMELESS } else { &name });
                    let job = (!name.is_empty())
                        .then(|| -> Job { Box::new(move |r, _, _, _| r.bring_back_commit(&id, &name)) });
                    Offer::new("Bring it back", plan, job)
                }
                Some(Source::Point(point)) => {
                    let files = files.borrow();
                    let some: Vec<RepoPath> = match &*files {
                        Some((from, paths, ticked)) if *from == point.reference => {
                            ticked().into_iter().map(|i| paths[i].clone()).collect()
                        }
                        _ => Vec::new(),
                    };
                    let button = match some.len() {
                        0 => "Bring back files".into(),
                        n => format!("Bring back {}", ui::count(n, "file", "files")),
                    };
                    let point = point.clone();
                    let job = (!some.is_empty()).then(|| -> Job {
                        Box::new(move |r, cache, cancel, _| r.bring_back_saved(&point, &some, cache, cancel))
                    });
                    Offer::new(button, Plan::default(), job)
                }
            }
        });
    }
}

/// Finds a field by its name.
fn named(w: &gtk::Widget, name: &str) -> Option<gtk::Widget> {
    if w.widget_name() == name {
        return Some(w.clone());
    }
    let mut c = w.first_child();
    while let Some(x) = c {
        if let Some(found) = named(&x, name) {
            return Some(found);
        }
        c = x.next_sibling();
    }
    None
}

fn title_row(text: &str) -> gtk::ListBoxRow {
    let l = ui::label(text, &["lab"]);
    gtk::ListBoxRow::builder().child(&l).selectable(false).activatable(false).focusable(false).build()
}

fn note_row(text: &str) -> gtk::ListBoxRow {
    let l = ui::text(text, &["dim", "problem"]);
    gtk::ListBoxRow::builder().child(&l).selectable(false).activatable(false).focusable(false).build()
}

fn problem_row(f: &Finding) -> gtk::ListBoxRow {
    let b = ui::column(0);
    b.add_css_class("problem");
    let title = ui::label(f.trouble.title(), &[]);
    title.set_vexpand(true);
    title.set_valign(if f.short.is_empty() { gtk::Align::Center } else { gtk::Align::End });
    b.append(&title);
    if !f.short.is_empty() {
        b.add_css_class("two");
        let short = ui::label(&f.short, &["dim", "small"]);
        short.set_vexpand(true);
        short.set_valign(gtk::Align::Start);
        b.append(&short);
    }
    let row = gtk::ListBoxRow::builder().child(&b).build();
    ui::name(
        &row,
        &if f.short.is_empty() { f.trouble.title().into() } else { format!("{}, {}", f.trouble.title(), f.short) },
    );
    row
}
