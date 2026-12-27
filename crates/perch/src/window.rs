//! The main window: which repo is open, what is running, and refreshing.

use crate::agents_view::Agents;
use crate::branches::BranchPicker;
use crate::changes::{self, Changes};
use crate::dialogs::{self, Tone, short};
use crate::history_view::History;
use crate::messages::{Messages, Then};
use crate::picker::{Item, Picker};
use crate::pulls_view::Pulls;
use crate::recover_view::{LastFix, Recover};
use crate::review_view::Review;
use crate::settings::{OpenWindow, Settings, Theme};
use crate::shell::{self, Nav, NavBranch, Room, Split, StatusBar, TopBar};
use crate::stashes::Stashes;
use crate::theme;
use crate::timing;
use crate::ui;
use crate::watcher::{Touched, Watcher};
use crate::windows::{self, Windows};
use adw::prelude::*;
use gtk::{gdk, gio, glib};
use perch_core::branch::Near;
use perch_core::conflict::Sides;
use perch_core::git::OnLine;
use perch_core::history::Commit;
use perch_core::repo::{Opened, TrustRequest};
use perch_core::snapshot::{IdCache, Point};
use perch_core::status::{FileChange, Status};
use perch_core::{Cancel, Error, Kind, Repo, RepoPath, Result, sync};
use std::cell::{Cell, Ref, RefCell};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

/// Cheap extra facts, read together with the status.
#[derive(Clone, Default)]
pub struct Facts {
    pub last: Option<Commit>,
    pub last_is_pushed: bool,
    pub can_undo: bool,
    pub no_identity: bool,
    pub remote: Option<String>,
    /// The page of this repo on the web.
    pub web: Option<String>,
    pub github: bool,
    pub last_fetch: Option<SystemTime>,
    /// Names for both sides, only while there are conflicts.
    pub sides: Option<Sides>,
}

/// One open repo. Closing it cancels its work.
pub struct Session {
    pub repo: Arc<Repo>,
    pub cache: Arc<IdCache>,
    pub status: RefCell<Status>,
    pub facts: RefCell<Facts>,
    pub closed: Cancel,
    watcher: Watcher,
    refreshing: Cell<bool>,
    again: Cell<bool>,
    folders_old: Cell<bool>,
    /// The server said no to the last push.
    pub push_refused: Cell<bool>,
}

impl Session {
    pub fn files(&self) -> Ref<'_, [FileChange]> {
        Ref::map(self.status.borrow(), |s| s.files.as_slice())
    }
}

struct Busy {
    bar: gtk::Revealer,
    label: gtk::Label,
    progress: gtk::ProgressBar,
    stop: gtk::Button,
}

pub struct App {
    pub window: adw::ApplicationWindow,
    /// One set for all windows.
    pub settings: Rc<RefCell<Settings>>,
    windows: Weak<Windows>,
    session: RefCell<Option<Rc<Session>>>,
    pub last_fix: RefCell<Option<LastFix>>,
    /// Around everything. Only for messages while no repo is open.
    messages: Rc<Messages>,
    /// Around the right side, so that messages never cover the commit button.
    repo_messages: Rc<Messages>,
    pages: gtk::Stack,
    problem: Problem,
    pub bar: TopBar,
    pub nav: Nav,
    pub stat: StatusBar,
    repo_picker: Picker,
    go_to: Picker,
    /// What the rows of "Go to anything" do.
    pub places: RefCell<Vec<crate::app_dialogs::Place>>,
    screens: gtk::Stack,
    splits: Vec<Rc<Split>>,
    room: Cell<Room>,
    /// The branches at the side.
    near: RefCell<Vec<Near>>,
    looking: RefCell<Cancel>,
    busy: Busy,
    working: RefCell<Option<Cancel>>,
    opening: RefCell<Cancel>,
    pub changes: Changes,
    pub branches: BranchPicker,
    pub review: Review,
    pub history: History,
    pub recover: Recover,
    pub pulls: Pulls,
    pub stashes: Stashes,
    pub agents: Agents,
}

/// Why a repo could not be opened, and what to do about it.
struct Problem {
    root: gtk::Box,
    title: gtk::Label,
    text: gtk::Label,
    buttons: gtk::Box,
}

impl Problem {
    fn new() -> Self {
        let title = ui::text("", &["b"]);
        let text = ui::text("", &["dim"]);
        text.set_selectable(true);
        let buttons = ui::row(6);
        buttons.set_margin_top(6);
        let root = ui::column(8);
        root.append(&title);
        root.append(&text);
        root.append(&buttons);
        Self { root: page(&root), title, text, buttons }
    }
}

/// A narrow column near the top, for the pages without a repo.
fn page(child: &impl IsA<gtk::Widget>) -> gtk::Box {
    let clamp = adw::Clamp::builder().maximum_size(520).child(child).build();
    clamp.set_margin_top(56);
    clamp.set_margin_bottom(24);
    clamp.set_margin_start(16);
    clamp.set_margin_end(16);
    let b = ui::column(0);
    b.append(&clamp);
    b
}

pub struct Command {
    pub name: &'static str,
    pub title: &'static str,
    pub keys: &'static [&'static str],
    /// Only makes sense with an open repo.
    pub repo: bool,
}

const fn cmd(name: &'static str, title: &'static str, keys: &'static [&'static str], repo: bool) -> Command {
    Command { name, title, keys, repo }
}

/// Everything the user can do. Feeds the shortcuts and the command palette.
/// Keys follow GitHub Desktop where they exist there.
pub static COMMANDS: &[Command] = &[
    cmd("add-repo", "Open a repo", &["<Ctrl>o"], false),
    cmd("clone-repo", "Clone a repo", &["<Ctrl><Shift>o"], false),
    cmd("new-repo", "Create a repo", &["<Ctrl>n"], false),
    cmd("switch-repo", "Switch repo", &["<Ctrl>t"], false),
    cmd("new-window", "Open a repo in a new window", &["<Ctrl><Alt>n"], false),
    cmd("forget-repo", "Remove this repo from the list", &["<Ctrl>BackSpace"], true),
    cmd("show-changes", "Changes", &["<Ctrl>1"], true),
    cmd("show-review", "Review", &["<Ctrl>2"], true),
    cmd("show-agents", "Agents", &["<Ctrl>3", "<Ctrl><Shift>e"], true),
    cmd("add-agent", "Add agent", &[], true),
    cmd("remove-agents", "Remove all agents", &[], true),
    cmd("show-history", "History", &["<Ctrl>4"], true),
    cmd("show-pulls", "Pull requests", &["<Ctrl>5"], true),
    cmd("show-stashes", "Stashes", &["<Ctrl>6", "<Ctrl>h"], true),
    cmd("show-recover", "Recover", &["<Ctrl>7", "<Ctrl><Shift>h"], true),
    cmd("palette", "Go to anything", &["<Ctrl>k"], false),
    cmd("fetch", "Fetch", &["<Ctrl><Shift>t"], true),
    cmd("pull", "Pull", &["<Ctrl><Shift>p"], true),
    cmd("push", "Push", &["<Ctrl>p"], true),
    cmd("force-push", "Force push", &[], true),
    cmd("sync", "Pull, push or publish, whatever is next", &[], true),
    cmd("commit-message", "Write a commit message", &["<Ctrl>g"], true),
    cmd("undo-commit", "Undo last commit", &[], true),
    cmd("stash", "Stash changes", &["<Ctrl><Shift>s"], true),
    cmd("stash-apply", "Apply stash", &[], true),
    cmd("stash-pop", "Pop stash", &[], true),
    cmd("stash-delete", "Delete stash", &[], true),
    cmd("discard-all", "Discard all changes", &["<Ctrl><Shift>BackSpace"], true),
    cmd("checkpoint", "Save checkpoint", &["<Ctrl><Shift>c"], true),
    cmd("saved-states", "Checkpoints and recovery points", &["<Ctrl><Shift>z"], true),
    cmd("agent-checkpoints", "Automatic checkpoints for agents", &[], true),
    cmd("restore-all", "Restore all files to the checkpoint", &[], true),
    cmd("mark-reviewed", "Mark file as reviewed", &["<Ctrl>m"], true),
    cmd("switch-branch", "Switch branch", &["<Ctrl>b"], true),
    cmd("new-branch", "New branch", &["<Ctrl><Shift>n"], true),
    cmd("rename-branch", "Rename this branch", &["<Ctrl><Shift>r"], true),
    cmd("delete-branch", "Delete a branch", &["<Ctrl><Shift>d"], true),
    cmd("deleted-branches", "Bring back a deleted branch", &[], true),
    cmd("merge", "Merge into this branch", &["<Ctrl><Shift>m"], true),
    cmd("continue", "Finish merge", &[], true),
    cmd("abort", "Abort merge", &[], true),
    cmd("new-pull-request", "Create a pull request", &["<Ctrl>r"], true),
    cmd("view-online", "Show this repo on the web", &["<Ctrl><Shift>g"], true),
    cmd("history-branch", "History of another branch", &[], true),
    cmd("all-branches", "History of all branches, or only this one", &["<Ctrl><Shift>l"], true),
    cmd("reword", "Reword commit", &["F2"], true),
    cmd("commit-newer", "Move commit up", &["<Alt>Up"], true),
    cmd("commit-older", "Move commit down", &["<Alt>Down"], true),
    cmd("combine", "Squash commit into the one below", &[], true),
    cmd("split", "Split commit", &[], true),
    cmd("move-to-branch", "Move commit and all newer ones to a branch", &[], true),
    cmd("revert", "Revert commit", &[], true),
    cmd("cherry-pick", "Cherry-pick commit", &[], true),
    cmd("branch-here", "New branch from commit", &[], true),
    cmd("tag", "Tag commit", &[], true),
    cmd("delete-tag", "Delete a tag of the commit", &[], true),
    cmd("copy-hash", "Copy commit hash", &[], true),
    cmd("filter", "Filter the list", &["<Ctrl>l", "<Ctrl>f"], true),
    cmd("refresh", "Refresh", &["F5"], true),
    cmd("side-by-side", "Unified or split diff", &[], true),
    cmd("open-editor", "Open in editor", &["<Ctrl><Shift>a"], true),
    cmd("open-terminal", "Open in terminal", &["<Ctrl>grave"], true),
    cmd("open-folder", "Show in file manager", &["<Ctrl><Shift>f"], true),
    cmd("settings", "Settings", &["<Ctrl>comma"], false),
    cmd("shortcuts", "Keyboard shortcuts", &["<Ctrl>question", "F1"], false),
    cmd("about", "About Perch", &[], false),
    cmd("close-window", "Close window", &["<Ctrl>w"], false),
    cmd("quit", "Quit", &["<Ctrl>q"], false),
];

/// Branches at the side. The others are one click away.
const MOST_BRANCHES: usize = 10;

/// Below this width the views at the side are icons only.
const MEDIUM: i32 = 1100;
/// Below this width there is one panel at a time.
const NARROW: i32 = 860;

impl App {
    pub fn new(all: &Rc<Windows>, gtk_app: &adw::Application, size: Option<&OpenWindow>, started: Instant) -> Rc<Self> {
        let settings = all.settings.clone();
        let settings = settings.borrow();
        let (width, height, maximized) = match size {
            Some(w) => (w.width, w.height, w.maximized),
            None => (settings.width, settings.height, settings.maximized),
        };
        let window = adw::ApplicationWindow::builder()
            .application(gtk_app)
            .title("Perch")
            .default_width(width)
            .default_height(height)
            .maximized(maximized)
            .width_request(480)
            .height_request(510)
            .build();

        let bar = TopBar::new();
        let repo_picker = Picker::new("Find a repo", "Repos");
        repo_picker.set_empty("No repo has this name.");
        repo_picker.set_actions(&[
            ("Open\u{2026}", "win.add-repo"),
            ("Clone\u{2026}", "win.clone-repo"),
            ("Create\u{2026}", "win.new-repo"),
            ("Open in a new window\u{2026}", "win.new-window"),
        ]);
        let pop = gtk::Popover::builder().child(&repo_picker.root).has_arrow(false).halign(gtk::Align::Start).build();
        bar.repo.button.set_popover(Some(&pop));
        let go_to = Picker::new("Branch, repo, file or action", "Go to anything");
        go_to.set_empty("Nothing found.");
        go_to.root.set_width_request(420);
        let go_pop = gtk::Popover::builder().child(&go_to.root).has_arrow(false).halign(gtk::Align::End).build();
        bar.go_to.set_popover(Some(&go_pop));

        let nav = Nav::new();
        let stat = StatusBar::new();
        let changes = Changes::new();
        let review = Review::new();
        let history = History::new();
        let recover = Recover::new();
        let (pulls, stashes) = (Pulls::new(), Stashes::new());
        let agents = Agents::new();
        // Only the page that shows says how high the window must be.
        let screens = gtk::Stack::builder().vhomogeneous(false).hhomogeneous(false).hexpand(true).vexpand(true).build();
        let splits = vec![
            changes.split.clone(),
            review.split.clone(),
            agents.split.clone(),
            recover.split.clone(),
            pulls.split.clone(),
            stashes.split.clone(),
            history.split.clone(),
        ];
        for (name, split) in
            ["changes", "review", "agents", "recover", "pulls", "stashes", "history"].iter().zip(&splits)
        {
            if *name == "history" {
                screens.add_named(&split.paned, Some(name));
                continue;
            }
            split.paned.set_position(settings.sidebar);
            // Agents has a line above both panels.
            if *name == "agents" {
                screens.add_named(&agents.root, Some(name));
            } else {
                screens.add_named(&split.paned, Some(name));
            }
            // The list is as wide in every view.
            if !std::ptr::eq(split, &splits[0]) {
                let both = splits[0].paned.bind_property("position", &split.paned, "position");
                both.bidirectional().build();
            }
        }
        let repo_messages = Messages::around(&screens);
        let line = ui::row(0);
        line.set_vexpand(true);
        line.append(&nav.root);
        line.append(&repo_messages.root);
        let repo = ui::column(0);
        repo.append(&line);
        repo.append(&stat.root);

        let busy = Busy {
            label: ui::label("", &[]),
            progress: gtk::ProgressBar::builder().valign(gtk::Align::Center).hexpand(true).build(),
            stop: gtk::Button::builder().label("Cancel").css_classes(["txt", "low"]).valign(gtk::Align::Center).build(),
            bar: gtk::Revealer::new(),
        };
        let line = ui::row(12);
        line.add_css_class("busy");
        line.append(&busy.label);
        line.append(&busy.progress);
        line.append(&busy.stop);
        busy.bar.set_child(Some(&line));

        let problem = Problem::new();
        let pages = gtk::Stack::builder().vhomogeneous(false).vexpand(true).build();
        pages.add_named(&welcome(), Some("welcome"));
        pages.add_named(&problem.root, Some("problem"));
        pages.add_named(&repo, Some("repo"));
        pages.add_named(&gtk::Box::new(gtk::Orientation::Vertical, 0), Some("opening"));

        let content = ui::column(0);
        content.append(&bar.root);
        content.append(&busy.bar);
        content.append(&pages);
        let messages = Messages::around(&content);
        window.set_content(Some(&messages.root));

        drop(settings);
        let app = Rc::new(Self {
            window,
            settings: all.settings.clone(),
            windows: Rc::downgrade(all),
            session: RefCell::new(None),
            last_fix: RefCell::default(),
            messages,
            repo_messages,
            pages,
            problem,
            bar,
            nav,
            stat,
            repo_picker,
            go_to,
            places: RefCell::default(),
            screens,
            splits,
            room: Cell::default(),
            near: RefCell::default(),
            looking: RefCell::default(),
            busy,
            working: RefCell::new(None),
            opening: RefCell::default(),
            changes,
            branches: BranchPicker::new(),
            review,
            history,
            recover,
            pulls,
            stashes,
            agents,
        });
        #[cfg(debug_assertions)]
        crate::testing::count(&app);
        app.fit_small_windows();
        app.connect(&pop, &go_pop);
        app.connect_changes();
        app.connect_branches();
        app.connect_review();
        app.history.show_all(all.settings.borrow().all_branches);
        app.connect_history();
        app.connect_recover();
        app.connect_pulls();
        app.connect_stashes();
        app.connect_agents();
        app.keep_times_fresh();
        app.apply_look();
        app.add_actions();
        app.show_view("changes");
        ui::keep_letters_whole(&app.window);
        timing::begin(started);
        timing::after_frame(&app.window, "first-frame", started);
        timing::watch_frames(&app);
        app
    }

    fn fit_small_windows(self: &Rc<Self>) {
        // Of two that fit, the one added last counts.
        for (below, room) in [(MEDIUM, Room::Medium), (NARROW, Room::Narrow)] {
            let b = adw::Breakpoint::new(adw::BreakpointCondition::new_length(
                adw::BreakpointConditionLengthType::MaxWidth,
                f64::from(below - 1),
                adw::LengthUnit::Px,
            ));
            b.connect_apply(glib::clone!(
                #[weak(rename_to = app)]
                self,
                move |_| app.fit(room)
            ));
            b.connect_unapply(glib::clone!(
                #[weak(rename_to = app)]
                self,
                move |_| app.fit(Room::Wide)
            ));
            self.window.add_breakpoint(b);
        }
        self.fit(Room::Wide);
    }

    fn fit(&self, room: Room) {
        self.room.set(room);
        let narrow = room == Room::Narrow;
        shell::fit(&self.bar, &self.nav, &self.stat, room);
        self.splits.iter().for_each(|s| s.set_narrow(narrow));
        for p in [&self.changes.pane, &self.review.pane, &self.history.pane] {
            p.set_narrow(narrow);
        }
        self.history.set_narrow(narrow);
        self.stashes.set_narrow(narrow);
        self.agents.fit(room);
        self.review.set_narrow(narrow);
        self.repo_messages.set_narrow(narrow);
        self.messages.set_narrow(narrow);
    }

    /// Keys go nowhere while the focus is on a page that does not show.
    fn show_page(&self, name: &str) {
        self.pages.set_visible_child_name(name);
        let focus = gtk::prelude::RootExt::focus(&self.window);
        if name == "repo" {
            if let Some(b) = self.nav.active().filter(|_| focus.is_none_or(|f| !f.is_mapped())) {
                b.grab_focus();
            }
        } else if let Some(page) = self.pages.child_by_name(name)
            && focus.is_some_and(|f| !f.is_ancestor(&page))
        {
            gtk::prelude::GtkWindowExt::set_focus(&self.window, None::<&gtk::Widget>);
        }
    }

    pub fn show_view(self: &Rc<Self>, name: &'static str) {
        self.screens.set_visible_child_name(name);
        if let Some(b) = self.nav.button(name) {
            b.set_active(true);
            // Otherwise GTK picks something in the new view, such as a commit's title, and selects its text.
            b.grab_focus();
        }
        self.refresh_review();
        self.refresh_history();
        self.refresh_recover();
        self.refresh_stashes();
        self.refresh_pulls();
        if name == "agents" {
            self.watch_agents();
        }
    }

    pub fn is_showing(&self, name: &str) -> bool {
        self.screens.visible_child_name().as_deref() == Some(name)
    }

    fn connect(self: &Rc<Self>, pop: &gtk::Popover, go: &gtk::Popover) {
        self.nav.connect_view(glib::clone!(
            #[weak(rename_to = app)]
            self,
            move |name| {
                if !app.is_showing(name) {
                    app.show_view(name);
                }
            }
        ));
        self.nav.connect_branch(glib::clone!(
            #[weak(rename_to = app)]
            self,
            move |name| {
                let Some(name) = name else { return app.run("switch-branch") };
                let b = app.near.borrow().iter().find(|n| n.branch.name == name).map(|n| n.branch.clone());
                if let Some(b) = b.filter(|b| !b.current) {
                    ui::spawn(app.switch_to(b));
                }
            }
        ));
        go.connect_show(glib::clone!(
            #[weak(rename_to = app)]
            self,
            move |_| app.fill_go_to(&app.go_to)
        ));
        self.go_to.connect_chosen(glib::clone!(
            #[weak(rename_to = app)]
            self,
            #[weak]
            go,
            move |i| {
                go.popdown();
                app.go_to_place(i);
            }
        ));
        self.window.connect_close_request(glib::clone!(
            #[weak(rename_to = app)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |w| {
                if app.is_busy() {
                    app.toast("Wait until this is done, or cancel it first");
                    return glib::Propagation::Stop;
                }
                {
                    let mut s = app.settings.borrow_mut();
                    s.maximized = w.is_maximized();
                    (s.width, s.height) = w.default_size();
                    s.sidebar = app.changes.split.paned.position();
                }
                if let Some(all) = app.windows() {
                    all.closing(&app);
                }
                if let Err(e) = app.settings.borrow().save(&Settings::file()) {
                    eprintln!("perch: the settings could not be saved: {e}");
                }
                if let Some(s) = app.session.take() {
                    s.closed.cancel();
                }
                glib::Propagation::Proceed
            }
        ));
        self.window.connect_is_active_notify(glib::clone!(
            #[weak(rename_to = app)]
            self,
            move |w| {
                if w.is_active() {
                    app.refresh();
                }
            }
        ));
        pop.connect_show(glib::clone!(
            #[weak(rename_to = app)]
            self,
            move |_| {
                app.fill_repo_picker();
                app.repo_picker.reset();
            }
        ));
        self.repo_picker.connect_chosen(glib::clone!(
            #[weak(rename_to = app)]
            self,
            #[weak]
            pop,
            move |i| {
                pop.popdown();
                let p = app.settings.borrow().repos.get(i).cloned();
                if let Some(p) = p {
                    app.open(p);
                }
            }
        ));
        self.busy.stop.connect_clicked(glib::clone!(
            #[weak(rename_to = app)]
            self,
            move |b| {
                if let Some(c) = app.working.borrow().as_ref() {
                    c.cancel();
                    b.set_sensitive(false);
                    app.busy.label.set_text("Stopping\u{2026}");
                }
            }
        ));
        let drop = gtk::DropTarget::new(gdk::FileList::static_type(), gdk::DragAction::COPY);
        drop.connect_drop(glib::clone!(
            #[weak(rename_to = app)]
            self,
            #[upgrade_or]
            false,
            move |_, v, _, _| {
                let Some(p) =
                    v.get::<gdk::FileList>().ok().and_then(|l| l.files().first().and_then(gio::prelude::FileExt::path))
                else {
                    return false;
                };
                // Dropping any file of a repo opens that repo.
                app.open(if p.is_dir() { p } else { p.parent().map_or(p.clone(), Path::to_owned) });
                true
            }
        ));
        let w = self.messages.root.clone();
        drop.connect_enter(move |_, _, _| {
            w.add_css_class("drop-here");
            gdk::DragAction::COPY
        });
        let w = self.messages.root.clone();
        drop.connect_leave(move |_| w.remove_css_class("drop-here"));
        self.window.add_controller(drop);
    }

    pub fn save_settings(&self) {
        if let Err(e) = self.settings.borrow().save(&Settings::file()) {
            self.toast(&format!("The settings could not be saved: {e}"));
        }
    }

    pub fn windows(&self) -> Option<Rc<Windows>> {
        self.windows.upgrade()
    }

    /// After a change in the settings, which are the same for all windows.
    pub fn apply_look_everywhere(&self) {
        windows::each(&self.windows, |a| a.apply_look());
    }

    /// What to remember about this window.
    pub fn as_open(&self) -> Option<OpenWindow> {
        let repo = self.session()?.repo.root().to_owned();
        // GTK keeps this up to date. The drawn size would leave out the border.
        let (width, height) = self.window.default_size();
        Some(OpenWindow { repo, width, height, maximized: self.window.is_maximized() })
    }

    /// Shows no repo and is not about to.
    pub fn is_empty(&self) -> bool {
        self.session().is_none() && self.pages.visible_child_name().as_deref() != Some("opening") && !self.is_busy()
    }

    fn apply_look(&self) {
        let s = self.settings.borrow().clone();
        adw::StyleManager::default().set_color_scheme(match s.theme {
            Theme::System => adw::ColorScheme::Default,
            Theme::Light => adw::ColorScheme::ForceLight,
            Theme::Dark => adw::ColorScheme::ForceDark,
        });
        theme::set_other(s.other_colors);
        for p in [&self.changes.pane, &self.review.pane, &self.history.pane] {
            p.view.set_other_colors(s.other_colors);
            p.set_split(s.side_by_side);
        }
        for p in self.agents.panes() {
            p.view.set_other_colors(s.other_colors);
        }
    }

    fn add_actions(self: &Rc<Self>) {
        let gtk_app = self.window.application();
        for c in COMMANDS {
            if let Some(a) = &gtk_app {
                a.set_accels_for_action(&format!("win.{}", c.name), c.keys);
            }
            self.action(c.name);
        }
        for name in ["restore-file", "file-discard", "file-aside", "file-edit", "file-folder", "file-copy-path"] {
            self.action(name);
        }
        #[cfg(debug_assertions)]
        self.action("test-places");
        self.update_actions();
    }

    fn action(self: &Rc<Self>, name: &'static str) {
        let a = gio::SimpleAction::new(name, None);
        a.connect_activate(glib::clone!(
            #[weak(rename_to = app)]
            self,
            move |_, _| app.run(name)
        ));
        self.window.add_action(&a);
    }

    fn update_actions(&self) {
        let open = self.session.borrow().is_some();
        for c in COMMANDS.iter().filter(|c| c.repo) {
            if let Some(a) = self.window.lookup_action(c.name).and_downcast::<gio::SimpleAction>() {
                a.set_enabled(open);
            }
        }
        self.bar.set_open(open);
    }

    pub fn run(self: &Rc<Self>, name: &str) {
        let app = self.clone();
        match name {
            "add-repo" => ui::spawn(async move {
                if let Some(p) = dialogs::pick_folder(&app, "Open a repo folder", None).await {
                    app.open(p);
                }
            }),
            "clone-repo" => crate::add_repo::clone_dialog(self, ""),
            "new-repo" => crate::add_repo::create_dialog(self, None),
            "switch-repo" => self.bar.repo.button.popup(),
            "forget-repo" => ui::spawn(async move { app.forget_repo().await }),
            "show-changes" => self.show_view("changes"),
            "show-history" => self.show_view("history"),
            "history-branch" => {
                self.show_view("history");
                ui::spawn(app.history_branch());
            }
            "revert" => ui::spawn(app.revert()),
            "cherry-pick" => ui::spawn(app.cherry_pick()),
            "branch-here" => ui::spawn(app.branch_here()),
            "tag" => ui::spawn(app.tag_commit()),
            "delete-tag" => ui::spawn(app.delete_tag()),
            "all-branches" => {
                self.show_view("history");
                self.history.toggle_all();
            }
            "reword" => ui::spawn(app.reword()),
            "commit-newer" => ui::spawn(app.step_commit(true)),
            "commit-older" => ui::spawn(app.step_commit(false)),
            "combine" => ui::spawn(app.combine_with_older()),
            "split" => ui::spawn(app.split()),
            "move-to-branch" => ui::spawn(app.move_to_branch()),
            "copy-hash" => self.copy_hash(),
            "show-review" => self.show_view("review"),
            "checkpoint" => ui::spawn(app.checkpoint()),
            "agent-checkpoints" => ui::spawn(app.agent_checkpoints()),
            "restore-all" => ui::spawn(app.restore_all()),
            "restore-file" => ui::spawn(app.restore_file()),
            "mark-reviewed" => self.toggle_mark(),
            "saved-states" => ui::spawn(app.saved_states()),
            "commit-message" => {
                self.show_view("changes");
                self.changes.summary.grab_focus();
            }
            "undo-commit" => ui::spawn(app.undo_commit()),
            "sync" => ui::spawn(app.sync_next()),
            "fetch" => ui::spawn(app.fetch()),
            "pull" => ui::spawn(app.pull()),
            "push" => ui::spawn(app.push()),
            "force-push" => ui::spawn(app.force_push()),
            "switch-branch" => self.bar.branch.button.popup(),
            "new-branch" => ui::spawn(app.new_branch(None)),
            "rename-branch" => ui::spawn(app.rename_branch()),
            "delete-branch" => ui::spawn(app.delete_branch()),
            "show-recover" => self.open_recover(None),
            "show-agents" => self.show_view("agents"),
            "add-agent" => ui::spawn(app.add_agents()),
            "remove-agents" => ui::spawn(app.remove_all_agents()),
            "deleted-branches" => ui::spawn(app.deleted_branches()),
            "merge" => ui::spawn(app.merge_branch()),
            "show-pulls" => self.show_view("pulls"),
            "new-pull-request" => ui::spawn(app.new_pull_request()),
            "view-online" => self.view_online(),
            "continue" => ui::spawn(app.continue_merge()),
            "abort" => ui::spawn(app.abort_merge()),
            "stash" => ui::spawn(app.put_aside()),
            "file-aside" => ui::spawn(app.put_file_aside()),
            "show-stashes" => self.show_view("stashes"),
            "stash-apply" => ui::spawn(app.stash_action("stash-apply")),
            "stash-pop" => ui::spawn(app.stash_action("stash-pop")),
            "stash-delete" => ui::spawn(app.stash_action("stash-delete")),
            "discard-all" => ui::spawn(app.discard(None)),
            "filter" => {
                let s = if self.is_showing("history") { &self.history.search } else { &self.changes.search };
                s.grab_focus();
            }
            "refresh" => {
                if let Some(s) = self.session() {
                    s.folders_old.set(true);
                }
                self.refresh();
            }
            "side-by-side" => self.toggle_split(),
            "open-editor" => self.open_editor(),
            "open-terminal" => self.open_terminal(),
            "open-folder" => self.open_folder(),
            "palette" => self.bar.go_to.popup(),
            "settings" => self.settings_dialog(),
            "shortcuts" => self.shortcuts_dialog(),
            "about" => self.about(),
            "file-discard" => ui::spawn(app.discard_file()),
            "file-edit" | "file-folder" | "file-copy-path" => {
                let file = if self.is_showing("review") { self.review.pane.shown() } else { self.changes.target() };
                if let (Some(p), Some(s)) = (file, self.session()) {
                    self.file_action(name, &p, &s);
                }
            }
            #[cfg(debug_assertions)]
            "test-places" => crate::testing::write_places(&self.window),
            "new-window" => ui::spawn(app.new_window()),
            "close-window" => self.window.close(),
            "quit" => {
                if let Some(w) = self.windows() {
                    w.quit();
                }
            }
            _ => debug_assert!(false, "nothing handles {name}"),
        }
    }

    fn file_action(self: &Rc<Self>, name: &str, p: &RepoPath, s: &Session) {
        match name {
            "file-copy-path" => {
                self.window.clipboard().set_text(&p.to_string());
                self.toast("Path copied");
            }
            "file-folder" => self.launch(&p.on_disk(s.repo.root()), true),
            _ => self.edit_file(p, s.repo.root()),
        }
    }

    pub fn file_menu(self: &Rc<Self>, at: &gtk::Widget, place: gdk::Rectangle) {
        let m =
            changes::file_menu(&[("Stash file", "win.file-aside"), ("Discard changes\u{2026}", "win.file-discard")]);
        self.pop_menu(&m, at, place);
    }

    pub fn review_menu(self: &Rc<Self>, at: &gtk::Widget, place: gdk::Rectangle) {
        self.pop_menu(&changes::file_menu(&[("Restore file", "win.restore-file")]), at, place);
    }

    pub fn pop_menu(&self, m: &gio::Menu, at: &gtk::Widget, place: gdk::Rectangle) {
        let p = gtk::PopoverMenu::from_model(Some(m));
        p.set_parent(at);
        p.set_pointing_to(Some(&place));
        p.set_has_arrow(false);
        p.set_halign(gtk::Align::Start);
        p.connect_closed(|p| {
            let p = p.clone();
            // After the click on an item was handled.
            glib::idle_add_local_once(move || p.unparent());
        });
        p.popup();
    }

    // ------------------------------------------------------------- messages

    pub fn toast(&self, text: &str) {
        self.show_message(text, None);
    }

    /// A new message replaces the old one. If they queued up, an "Undo" could
    /// belong to something older than what the user just did.
    fn show_message(&self, text: &str, button: Option<(&str, Then)>) {
        self.hide_message();
        let repo = self.pages.visible_child_name().as_deref() == Some("repo");
        if repo { &self.repo_messages } else { &self.messages }.show(text, button);
    }

    /// Removes the last message, because its "Undo" is about an earlier step.
    fn hide_message(&self) {
        self.messages.hide();
        self.repo_messages.hide();
    }

    /// A message with a button that brings everything back.
    pub fn toast_undo(self: &Rc<Self>, text: &str, point: Point) {
        let undo = glib::clone!(
            #[weak(rename_to = app)]
            self,
            move || {
                let point = point.clone();
                ui::spawn(async move { app.restore(point, None).await });
            }
        );
        self.toast_action(text, "Undo", undo);
    }

    pub fn toast_action(self: &Rc<Self>, text: &str, button: &str, then: impl Fn() + 'static) {
        let (app, made_in) = (Rc::downgrade(self), self.session().map(|s| Rc::downgrade(&s)));
        let same = move || {
            let now = app.upgrade().and_then(|a| a.session());
            match (now, made_in.as_ref().and_then(Weak::upgrade)) {
                (Some(a), Some(b)) => Rc::ptr_eq(&a, &b),
                _ => false,
            }
        };
        self.show_message(
            text,
            Some((
                button,
                Box::new(move || {
                    if same() {
                        then();
                    }
                }),
            )),
        );
    }

    /// Puts files back to how they were at a checkpoint or recovery point.
    pub async fn restore(self: Rc<Self>, point: Point, paths: Option<Vec<RepoPath>>) {
        let r = self
            .act("Restoring files", move |r, cache, cancel, _| r.restore(&point, paths.as_deref(), cache, cancel))
            .await;
        match r {
            Ok(r) if r.skipped.is_empty() => {
                let n = r.written + r.deleted;
                if n == 0 {
                    self.toast("Nothing had to be changed");
                } else {
                    self.toast_undo(&format!("Restored {}", ui::count(n, "file", "files")), r.recovery);
                }
            }
            Ok(r) => {
                let list: Vec<String> = r.skipped.iter().map(|(p, why)| format!("{p}: {why}")).collect();
                let e = Error::new(
                    Kind::Io,
                    format!("{} could not be restored. Everything else was.", ui::count(list.len(), "file", "files")),
                )
                .with_details(list.join("\n"));
                dialogs::show_error(&self, &e).await;
            }
            Err(e) => dialogs::show_error(&self, &e).await,
        }
    }

    // ----------------------------------------------------------------- repos

    pub fn session(&self) -> Option<Rc<Session>> {
        self.session.borrow().clone()
    }

    pub fn is_current(&self, s: &Rc<Session>) -> bool {
        self.session.borrow().as_ref().is_some_and(|c| Rc::ptr_eq(c, s))
    }

    fn fill_repo_picker(&self) {
        let s = self.settings.borrow();
        let now = self.session().map(|s| s.repo.root().to_owned());
        self.repo_picker.set_items(
            s.repos
                .iter()
                .map(|p| Item {
                    title: p.file_name().map_or_else(|| p.display().to_string(), |n| n.to_string_lossy().into_owned()),
                    detail: p.parent().map(short).unwrap_or_default(),
                    current: Some(p) == now.as_ref(),
                    note: String::new(),
                    ..Default::default()
                })
                .collect(),
        );
    }

    /// Opens a folder in this fresh window, or the welcome page.
    pub fn start(self: &Rc<Self>, given: Option<PathBuf>) {
        match given {
            Some(p) => self.open(p),
            None => self.show_page("welcome"),
        }
    }

    pub fn open(self: &Rc<Self>, path: PathBuf) {
        if self.is_busy() {
            self.toast("Wait until this is done, or cancel it first");
            return;
        }
        let path = path.canonicalize().unwrap_or(path);
        if self.session().is_some_and(|s| s.repo.root() == path) {
            self.refresh();
            return;
        }
        if self.show_other(&path) {
            return;
        }
        let clicked = Instant::now();
        let cancel = Cancel::new();
        self.opening.replace(cancel.clone()).cancel();
        let agreed = self.settings.borrow().trusted.get(&path).cloned();
        if self.session().is_none() {
            self.show_page("opening");
        }
        ui::spawn(glib::clone!(
            #[weak(rename_to = app)]
            self,
            async move {
                let (p, a, stop) = (path.clone(), agreed.clone(), cancel.clone());
                let r = ui::blocking(move || match Repo::open(&p, a.as_deref())? {
                    Opened::NeedsTrust(t) => Ok(Err(t)),
                    Opened::Ready(r) => {
                        let st = r.status(&stop)?;
                        let facts = changes::facts(&r, &st, &stop)?;
                        Ok(Ok((r, st, facts)))
                    }
                })
                .await;
                if cancel.is_cancelled() {
                    return;
                }
                match r {
                    // The folder was inside a repo that another window has.
                    Ok(Ok((repo, ..))) if app.show_other(repo.root()) => {}
                    Ok(Ok((repo, st, facts))) => {
                        if repo.root() != path {
                            app.toast(&format!("Opened {}, the repo that contains this folder", repo.name()));
                        }
                        app.install(repo, st, facts, agreed);
                        timing::after_frame(&app.window, "repo-shown", clicked);
                        timing::usable(&app.window);
                    }
                    Ok(Err(t)) => app.ask_trust(path, t),
                    Err(e) => app.open_failed(path, e),
                }
            }
        ));
    }

    /// If another window has this repo, that window comes to the front.
    fn show_other(self: &Rc<Self>, root: &Path) -> bool {
        let Some(other) = self.windows().and_then(|w| w.with(root)).filter(|a| !Rc::ptr_eq(a, self)) else {
            return false;
        };
        other.window.present();
        if self.session().is_none() {
            // This window was only made for it.
            self.window.close();
        }
        true
    }

    /// A window with an open dialog does not close: only its dialog would.
    pub fn close_dialogs(&self) {
        let mut last = None;
        while let Some(d) = self.window.visible_dialog().filter(|d| last.as_ref() != Some(d)) {
            d.force_close();
            last = Some(d);
        }
    }

    fn close_session(&self) {
        if let Some(old) = self.session.take() {
            old.closed.cancel();
        }
        // Questions and Undo buttons belong to the repo that was open.
        self.hide_message();
        self.close_dialogs();
        self.changes.reset();
        self.review.reset();
        self.history.reset();
        self.recover.reset();
        self.pulls.reset();
        self.stashes.reset();
        self.nav.set_count("pulls", "", "");
        self.agents.reset();
    }

    pub fn install(self: &Rc<Self>, repo: Repo, st: Status, facts: Facts, agreed: Option<String>) {
        self.close_session();
        let root = repo.root().to_owned();
        {
            let mut s = self.settings.borrow_mut();
            s.remember(&root);
            if let Some(a) = agreed {
                s.trusted.insert(root.clone(), a);
            }
        }
        let (tx, rx) = async_channel::bounded(1);
        let s = Rc::new(Session {
            repo: Arc::new(repo),
            cache: Arc::default(),
            status: RefCell::new(st),
            facts: RefCell::new(facts),
            closed: Cancel::new(),
            watcher: Watcher::new(tx),
            refreshing: Cell::new(false),
            again: Cell::new(false),
            folders_old: Cell::new(true),
            push_refused: Cell::new(false),
        });
        self.session.replace(Some(s.clone()));
        if let Some(w) = self.windows() {
            w.remember();
        }
        self.save_settings();
        self.bar.repo.set(&s.repo.name());
        self.bar.repo.button.set_tooltip_text(Some(&short(&root)));
        self.stat.path.set_text(&short(&root));
        self.window.set_title(Some(&format!("{} \u{2013} Perch", s.repo.name())));
        self.update_actions();
        self.show_page("repo");
        self.show_facts(&s);
        self.load_review(&s);
        self.watch(&s, rx);
        // Starts watching, and catches anything that changed since.
        self.refresh();
    }

    fn ask_trust(self: &Rc<Self>, path: PathBuf, t: TrustRequest) {
        self.close_session();
        self.window.set_title(Some("Perch"));
        self.bar.repo.set("No repo open");
        self.update_actions();
        let list: Vec<String> = t.settings.iter().map(|s| format!("{} = {}", s.key, s.value)).collect();
        self.show_problem("This repo wants to run its own programs", &format!("Its settings can start programs on your computer:\n\n{}\n\nOpen it only if you know where it comes from. Nothing has run yet.", list.join("\n")), &[("Do not open", "suggested-action"), ("Open it anyway", "")], move |app, i| {
            if i == 1 {
                app.settings.borrow_mut().trusted.insert(path.clone(), t.fingerprint());
                app.open(path.clone());
            } else {
                app.show_page("welcome");
            }
        });
    }

    fn open_failed(self: &Rc<Self>, path: PathBuf, e: Error) {
        if e.kind == Kind::Cancelled {
            return;
        }
        // Keep the repo that is open, if there is one.
        if self.session().is_some() {
            ui::spawn(glib::clone!(
                #[weak(rename_to = app)]
                self,
                async move {
                    if e.kind == Kind::NotARepo && path.is_dir() {
                        if dialogs::confirm(&app, "This folder is not a repo yet", &format!("Git does not track anything in {}. You can start a repo there. Your files stay as they are.", short(&path)), "Create a repo here\u{2026}", Tone::Normal).await {
                        crate::add_repo::create_dialog(&app, Some(path));
                    }
                    } else {
                        dialogs::show_error(&app, &e).await;
                    }
                }
            ));
            return;
        }
        let known = self.settings.borrow().repos.contains(&path);
        let here = e.kind == Kind::NotARepo && path.is_dir();
        let title = match e.kind {
            Kind::GitMissing => "Git is not installed",
            Kind::NotARepo if here => "This folder is not a repo yet",
            Kind::NotARepo => "This folder is gone",
            _ => "This repo could not be opened",
        };
        let text = if here {
            format!("Git does not track anything in {}.", short(&path))
        } else {
            format!("{}\n{}", short(&path), e.message)
        };
        let mut buttons = vec![];
        if here {
            buttons.push(("Create a repo here\u{2026}", "suggested-action"));
        } else {
            buttons.push(("Try again", ""));
        }
        if known {
            buttons.push(("Remove from the list", ""));
        }
        buttons.push(("Open another folder\u{2026}", ""));
        let names: Vec<&str> = buttons.iter().map(|b| b.0).collect();
        let names: Vec<String> = names.into_iter().map(str::to_owned).collect();
        self.show_problem(title, &text, &buttons, move |app, i| match names[i].as_str() {
            "Try again" => app.open(path.clone()),
            "Remove from the list" => {
                app.settings.borrow_mut().forget(&path);
                app.save_settings();
                app.update_actions();
                app.show_page("welcome");
            }
            n if n.starts_with("Create") => crate::add_repo::create_dialog(app, Some(path.clone())),
            _ => app.run("add-repo"),
        });
    }

    fn show_problem(
        self: &Rc<Self>,
        title: &str,
        text: &str,
        buttons: &[(&str, &str)],
        then: impl Fn(&Rc<Self>, usize) + 'static,
    ) {
        self.problem.title.set_text(title);
        self.problem.text.set_text(text);
        while let Some(c) = self.problem.buttons.first_child() {
            self.problem.buttons.remove(&c);
        }
        let then = Rc::new(then);
        for (i, (label, class)) in buttons.iter().enumerate() {
            let b = gtk::Button::builder().label(*label).build();
            if !class.is_empty() {
                b.add_css_class(class);
            }
            let then = then.clone();
            b.connect_clicked(glib::clone!(
                #[weak(rename_to = app)]
                self,
                move |_| then(&app, i)
            ));
            self.problem.buttons.append(&b);
        }
        self.show_page("problem");
    }

    async fn forget_repo(self: Rc<Self>) {
        let Some(s) = self.session() else { return };
        if self.is_busy()
            || !dialogs::confirm(
                &self,
                &format!("Remove \u{201c}{}\u{201d} from the list?", s.repo.name()),
                "Only the entry in Perch goes away. The folder and all its files stay where they are.",
                "Remove",
                Tone::Normal,
            )
            .await
        {
            return;
        }
        self.settings.borrow_mut().forget(s.repo.root());
        self.close_session();
        self.window.set_title(Some("Perch"));
        self.bar.repo.set("No repo open");
        let next = self.settings.borrow().repos.first().cloned();
        self.save_settings();
        self.update_actions();
        match next {
            Some(p) => self.open(p),
            None => self.show_page("welcome"),
        }
    }

    // -------------------------------------------------------------- refreshing

    fn watch(self: &Rc<Self>, s: &Rc<Session>, rx: async_channel::Receiver<Touched>) {
        let weak = Rc::downgrade(s);
        ui::spawn(glib::clone!(
            #[weak(rename_to = app)]
            self,
            async move {
                while let Ok(t) = rx.recv().await {
                    let Some(s) = weak.upgrade() else { return };
                    if !app.is_current(&s) {
                        return;
                    }
                    if t == Touched::Folders {
                        s.folders_old.set(true);
                    }
                    let start = Instant::now();
                    app.refresh();
                    drop(s);
                    // Collect what comes in quick succession. A busy repo gets
                    // refreshed a few times per second at most.
                    glib::timeout_future(Duration::from_millis(150)).await;
                    while weak.upgrade().is_some_and(|s| s.refreshing.get())
                        && start.elapsed() < Duration::from_secs(20)
                    {
                        glib::timeout_future(Duration::from_millis(50)).await;
                    }
                    glib::timeout_future(start.elapsed().min(Duration::from_secs(2))).await;
                }
            }
        ));
        let weak = Rc::downgrade(s);
        glib::timeout_add_seconds_local(
            5,
            glib::clone!(
                #[weak(rename_to = app)]
                self,
                #[upgrade_or]
                glib::ControlFlow::Break,
                move || {
                    let Some(s) = weak.upgrade().filter(|s| app.is_current(s)) else {
                        return glib::ControlFlow::Break;
                    };
                    if s.watcher.is_partial() && app.window.is_active() {
                        app.refresh();
                    }
                    glib::ControlFlow::Continue
                }
            ),
        );
    }

    /// Reads the state of the repo again. Many calls in a row become one.
    pub fn refresh(self: &Rc<Self>) {
        let Some(s) = self.session() else { return };
        if s.refreshing.get() || self.is_busy() {
            s.again.set(true);
            return;
        }
        s.refreshing.set(true);
        let start = Instant::now();
        s.again.set(false);
        let folders = s.folders_old.replace(false);
        ui::spawn(glib::clone!(
            #[weak(rename_to = app)]
            self,
            async move {
                let (repo, stop, watcher) = (s.repo.clone(), s.closed.clone(), s.watcher.clone());
                let r = ui::blocking(move || {
                    // Watch first and look second, so nothing falls in between.
                    let more = folders && watcher.set(repo.watch_folders(&stop)?);
                    let st = repo.status(&stop)?;
                    let facts = changes::facts(&repo, &st, &stop)?;
                    Ok((st, facts, more))
                })
                .await;
                s.refreshing.set(false);
                if !app.is_current(&s) {
                    return;
                }
                match r {
                    Ok((st, facts, _)) if !app.is_busy() => {
                        s.status.replace(st);
                        s.facts.replace(facts);
                        app.show_facts(&s);
                        timing::note("refreshed", start);
                    }
                    Ok(_) => s.again.set(true),
                    Err(e) if e.kind == Kind::Cancelled => {}
                    Err(_) if !s.repo.root().is_dir() => {
                        let p = s.repo.root().to_owned();
                        app.close_session();
                        app.update_actions();
                        app.open_failed(p, Error::new(Kind::NotARepo, "It was moved or deleted."));
                    }
                    Err(e) => app.toast(&e.message),
                }
                if s.again.get() && !app.is_busy() {
                    app.refresh();
                }
            }
        ));
    }

    fn show_facts(self: &Rc<Self>, s: &Rc<Session>) {
        let name = {
            let st = s.status.borrow();
            st.branch()
                .map_or_else(|| format!("No branch ({})", st.commit.as_deref().map_or("", |c| &c[..7])), str::to_owned)
        };
        self.bar.branch.set(&name);
        self.stat.branch.set_text(&name);
        let some = |n: usize| if n == 0 { String::new() } else { n.to_string() };
        let words = |n: usize, one, many| if n == 0 { String::new() } else { ui::count(n, one, many) };
        let n = s.files().len();
        self.nav.set_count("changes", &some(n), &words(n, "file", "files"));
        let n = s.status.borrow().stashes as usize;
        self.nav.set_count("stashes", &some(n), &words(n, "stash", "stashes"));
        self.show_sync();
        for (name, on) in
            [("new-pull-request", s.facts.borrow().github), ("view-online", s.facts.borrow().web.is_some())]
        {
            if let Some(a) = self.window.lookup_action(name).and_downcast::<gio::SimpleAction>() {
                a.set_enabled(on);
            }
        }
        self.refresh_changes(s);
        self.refresh_review();
        self.refresh_history();
        self.refresh_recover();
        self.refresh_stashes();
        self.check_pulls();
        self.look_around(s);
        self.watch_agents();
    }

    /// What the side and the foot show besides the open view. It comes later,
    /// so that nothing waits for it.
    fn look_around(self: &Rc<Self>, s: &Rc<Session>) {
        let cancel = Cancel::new();
        self.looking.replace(cancel.clone()).cancel();
        let (repo, s) = (s.repo.clone(), s.clone());
        ui::spawn(glib::clone!(
            #[weak(rename_to = app)]
            self,
            async move {
                let r = ui::blocking(move || repo.recent_branches(2 * MOST_BRANCHES)).await;
                if cancel.is_cancelled() || !app.is_current(&s) {
                    return;
                }
                if let Ok(near) = r {
                    app.show_near(near);
                }
            }
        ));
    }

    pub fn near_branches(&self) -> Vec<perch_core::branch::Branch> {
        self.near.borrow().iter().map(|n| n.branch.clone()).collect()
    }

    fn show_near(&self, mut near: Vec<Near>) {
        // Those of the agents are in their own view, and cannot be opened here.
        near.retain(|n| !n.branch.elsewhere);
        let more = near.len() > MOST_BRANCHES;
        near.truncate(MOST_BRANCHES);
        // The current one first, and the others where one expects them.
        near.sort_by(|a, b| (!a.branch.current, &a.branch.name).cmp(&(!b.branch.current, &b.branch.name)));
        let list = near.iter().map(|n| NavBranch {
            name: n.branch.name.clone(),
            current: n.branch.current,
            ahead: n.ahead,
            behind: n.behind,
        });
        self.nav.set_branches(list.collect(), more);
        self.near.replace(near);
    }

    // ----------------------------------------------------------------- actions

    pub fn is_busy(&self) -> bool {
        self.working.borrow().is_some()
    }

    /// Runs one action that may change the repo. Only one runs at a time, and
    /// the view is refreshed afterwards.
    pub async fn act<T: Send + 'static>(
        self: &Rc<Self>,
        title: &str,
        job: impl FnOnce(&Repo, &IdCache, &Cancel, OnLine<'_>) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let Some(s) = self.session() else {
            return Err(Error::cancelled());
        };
        if self.is_busy() {
            self.toast("Wait until this is done, or cancel it first");
            return Err(Error::cancelled());
        }
        let cancel = Cancel::new();
        self.start_work(title, &cancel);
        let (tx, rx) = async_channel::unbounded::<String>();
        self.follow(title, rx);
        let (repo, cache) = (s.repo.clone(), s.cache.clone());
        let r = ui::blocking(move || job(&repo, &cache, &cancel, &mut |line| drop(tx.try_send(line.to_owned())))).await;
        self.end_work();
        self.refresh();
        r
    }

    pub fn start_work(self: &Rc<Self>, title: &str, cancel: &Cancel) {
        self.hide_message();
        self.working.replace(Some(cancel.clone()));
        self.busy.label.set_text(&format!("{title}\u{2026}"));
        self.busy.progress.set_fraction(0.0);
        self.busy.stop.set_sensitive(true);
        self.update_commit_button();
        self.show_sync();
        let c = cancel.clone();
        // Quick actions finish before this shows up.
        glib::timeout_add_local_once(
            Duration::from_millis(300),
            glib::clone!(
                #[weak(rename_to = app)]
                self,
                move || {
                    let same = app.working.borrow().as_ref().is_some_and(|w| w.is_same(&c));
                    app.busy.bar.set_reveal_child(same);
                }
            ),
        );
    }

    pub fn end_work(self: &Rc<Self>) {
        self.working.replace(None);
        self.busy.bar.set_reveal_child(false);
        self.update_commit_button();
        self.show_sync();
    }

    /// Shows progress lines from git until the action ends.
    fn follow(self: &Rc<Self>, title: &str, rx: async_channel::Receiver<String>) {
        let title = title.to_owned();
        ui::spawn(glib::clone!(
            #[weak(rename_to = app)]
            self,
            async move {
                while let Ok(mut line) = rx.recv().await {
                    while let Ok(newer) = rx.try_recv() {
                        line = newer;
                    }
                    if let Some((what, part)) = sync::progress(&line) {
                        app.busy.label.set_text(&format!("{title}: {what}"));
                        app.busy.progress.set_fraction(part);
                    }
                }
            }
        ));
    }
}

/// Before a repo is open.
fn welcome() -> gtk::Box {
    let list = ui::column(0);
    for (title, text, action) in [
        ("Open\u{2026}", "A folder on this computer", "win.add-repo"),
        ("Clone\u{2026}", "A link from GitHub or another server", "win.clone-repo"),
        ("Create\u{2026}", "A new repo", "win.new-repo"),
    ] {
        let line = ui::row(10);
        line.append(&ui::label(title, &[]));
        line.append(&ui::label(text, &["faint"]));
        list.append(&gtk::Button::builder().child(&line).action_name(action).css_classes(["txt"]).build());
    }
    page(&list)
}
