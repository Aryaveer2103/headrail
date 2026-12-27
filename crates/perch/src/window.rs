//! The main window: which repo is open, what is running, and refreshing.

use crate::branches::BranchPicker;
use crate::changes::{self, Changes};
use crate::dialogs::{self, Tone, short};
use crate::history_view::History;
use crate::messages::{Messages, Then};
use crate::ohno_view::LastFix;
use crate::picker::{Item, Picker};
use crate::review_view::Review;
use crate::settings::{OpenWindow, Settings, Theme};
use crate::sync_view::SyncButton;
use crate::timing;
use crate::ui;
use crate::watcher::{Touched, Watcher};
use crate::windows::{self, Windows};
use adw::prelude::*;
use gtk::{gdk, gio, glib};
use perch_core::conflict::Sides;
use perch_core::git::OnLine;
use perch_core::history::Commit;
use perch_core::repo::{Opened, TrustRequest};
use perch_core::snapshot::{IdCache, Point};
use perch_core::status::{FileChange, Status};
use perch_core::{Cancel, Error, Kind, Repo, RepoPath, Result, sync};
use std::cell::{Cell, OnceCell, Ref, RefCell};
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

/// A button in the top bar with a small title above a name.
pub struct TopButton {
    pub button: gtk::MenuButton,
    title: gtk::Label,
    name: gtk::Label,
    icon: gtk::Image,
}

impl TopButton {
    fn new(title: &str, icon: &str) -> Self {
        let (title, name) = (ui::label(title, &["caption"]), ui::label("", &["heading"]));
        let texts = ui::column(0);
        texts.set_valign(gtk::Align::Center);
        texts.set_hexpand(true);
        texts.append(&title);
        texts.append(&name);
        let line = ui::row(10);
        let icon = gtk::Image::from_icon_name(icon);
        line.append(&icon);
        line.append(&texts);
        line.append(&gtk::Image::from_icon_name("pan-down-symbolic"));
        let button = gtk::MenuButton::builder().child(&line).css_classes(["flat", "segment"]).hexpand(true).build();
        Self { button, title, name, icon }
    }

    fn set(&self, name: &str) {
        self.name.set_text(name);
        self.button.set_tooltip_text(Some(name));
        self.button.update_property(&[gtk::accessible::Property::Label(&format!("{}: {name}", self.title.text()))]);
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
    problem: adw::StatusPage,
    problem_buttons: gtk::Box,
    repo_button: TopButton,
    pub branch_button: TopButton,
    repo_picker: Picker,
    top: gtk::Box,
    views: gtk::Stack,
    sides: gtk::Stack,
    tabs: OnceCell<Vec<(&'static str, gtk::ToggleButton)>>,
    busy: Busy,
    working: RefCell<Option<Cancel>>,
    opening: RefCell<Cancel>,
    pub changes: Changes,
    pub branches: BranchPicker,
    pub sync: SyncButton,
    pub review: Review,
    pub history: History,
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
    cmd("add-repo", "Open a repo folder", &["<Ctrl>o"], false),
    cmd("clone-repo", "Clone a repo from a link", &["<Ctrl><Shift>o"], false),
    cmd("new-repo", "Create a new repo", &["<Ctrl>n"], false),
    cmd("switch-repo", "Switch to another repo", &["<Ctrl>t"], false),
    cmd("new-window", "Open a repo in a new window", &["<Ctrl><Alt>n"], false),
    cmd("forget-repo", "Remove this repo from the list", &["<Ctrl>BackSpace"], true),
    cmd("show-changes", "Show changes", &["<Ctrl>1"], true),
    cmd("show-review", "Review what changed since a checkpoint", &["<Ctrl>3"], true),
    cmd("checkpoint", "Save a checkpoint", &["<Ctrl><Shift>c"], true),
    cmd("agent-checkpoints", "Save a checkpoint whenever my agent starts", &[], true),
    cmd("restore-all", "Restore all files to the checkpoint", &[], true),
    cmd("mark-reviewed", "Mark this file as reviewed and go to the next", &["<Ctrl>m"], true),
    cmd("oh-no", "Something went wrong (oh no!)", &["<Ctrl><Shift>h"], true),
    cmd("parallel", "Try it in parallel: several agents side by side", &["<Ctrl><Shift>e"], true),
    cmd("saved-states", "Checkpoints and recovery", &["<Ctrl><Shift>z"], true),
    cmd("show-history", "Show history", &["<Ctrl>2"], true),
    cmd("history-branch", "Show the history of another branch", &[], true),
    cmd("revert", "Undo what the chosen commit did (revert)", &[], true),
    cmd("cherry-pick", "Copy the chosen commit to the current branch (cherry-pick)", &[], true),
    cmd("branch-here", "New branch from the chosen commit", &[], true),
    cmd("tag", "Give the chosen commit a tag", &[], true),
    cmd("delete-tag", "Delete a tag of the chosen commit", &[], true),
    cmd("all-branches", "Show all branches as a graph, or only this one", &["<Ctrl><Shift>l"], true),
    cmd("reword", "Change the message of the chosen commit", &["F2"], true),
    cmd("commit-newer", "Move the chosen commit up (newer)", &["<Alt>Up"], true),
    cmd("commit-older", "Move the chosen commit down (older)", &["<Alt>Down"], true),
    cmd("combine", "Combine the chosen commit with the older one below it", &[], true),
    cmd("split", "Split the chosen commit into two", &[], true),
    cmd("copy-hash", "Copy the number of the chosen commit", &[], true),
    cmd("commit-message", "Write a commit message", &["<Ctrl>g"], true),
    cmd("undo-commit", "Undo the last commit", &[], true),
    cmd("sync", "Send or get commits, whatever is next", &[], true),
    cmd("fetch", "Check for news (fetch)", &["<Ctrl><Shift>t"], true),
    cmd("pull", "Get commits (pull)", &["<Ctrl><Shift>p"], true),
    cmd("push", "Send commits (push)", &["<Ctrl>p"], true),
    cmd("force-push", "Replace the server's version (force push)", &[], true),
    cmd("switch-branch", "Switch to another branch", &["<Ctrl>b"], true),
    cmd("new-branch", "New branch", &["<Ctrl><Shift>n"], true),
    cmd("rename-branch", "Rename this branch", &["<Ctrl><Shift>r"], true),
    cmd("delete-branch", "Delete a branch", &["<Ctrl><Shift>d"], true),
    cmd("deleted-branches", "Bring back a deleted branch", &[], true),
    cmd("merge", "Merge a branch into this one", &["<Ctrl><Shift>m"], true),
    cmd("pull-requests", "Pull requests on GitHub", &[], true),
    cmd("new-pull-request", "Open a pull request on GitHub", &["<Ctrl>r"], true),
    cmd("view-online", "Show this repo in the browser", &["<Ctrl><Shift>g"], true),
    cmd("continue", "Finish the merge", &[], true),
    cmd("abort", "Stop the merge", &[], true),
    cmd("stash", "Put changes aside (stash)", &["<Ctrl><Shift>s"], true),
    cmd("stashes", "Bring back changes that were put aside", &["<Ctrl>h"], true),
    cmd("discard-all", "Discard all changes", &["<Ctrl><Shift>BackSpace"], true),
    cmd("filter", "Filter the list", &["<Ctrl>l", "<Ctrl>f"], true),
    cmd("refresh", "Look for changes again", &["F5"], true),
    cmd("side-by-side", "Show old and new side by side, or in one column", &[], true),
    cmd("open-editor", "Open this repo in your editor", &["<Ctrl><Shift>a"], true),
    cmd("open-terminal", "Open this repo in a terminal", &["<Ctrl>grave"], true),
    cmd("open-folder", "Show this repo in the file manager", &["<Ctrl><Shift>f"], true),
    cmd("palette", "Find any action", &["<Ctrl>k"], false),
    cmd("settings", "Settings", &["<Ctrl>comma"], false),
    cmd("shortcuts", "Keyboard shortcuts", &["<Ctrl>question", "F1"], false),
    cmd("about", "About Perch", &[], false),
    cmd("close-window", "Close this window", &["<Ctrl>w"], false),
    cmd("quit", "Quit and close all windows", &["<Ctrl>q"], false),
];

/// Windows up to this width get the narrow layout.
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

        let repo_button = TopButton::new("Current repo", "folder-symbolic");
        let branch_button = TopButton::new("Current branch", "branch-symbolic");
        repo_button.set("No repo open");
        let repo_picker = Picker::new("Find a repo", "Repos");
        repo_picker.set_empty("No repos here", "Open a folder or clone a link below.");
        let pop = gtk::Popover::builder().child(&repo_picker.root).has_arrow(false).halign(gtk::Align::Start).build();
        for (label, action) in [
            ("Open a folder\u{2026}", "win.add-repo"),
            ("Clone from a link\u{2026}", "win.clone-repo"),
            ("Create a new repo\u{2026}", "win.new-repo"),
            ("Open in a new window\u{2026}", "win.new-window"),
        ] {
            repo_picker.footer.append(&menu_button(label, action, &pop));
        }
        repo_button.button.set_popover(Some(&pop));

        let top = ui::row(0);
        top.set_hexpand(true);
        top.append(&repo_button.button);
        top.append(&gtk::Separator::new(gtk::Orientation::Vertical));
        top.append(&branch_button.button);
        top.append(&gtk::Separator::new(gtk::Orientation::Vertical));
        let sync = SyncButton::new();
        top.append(&sync.root);
        top.set_homogeneous(false);
        // Like a header bar, but the buttons may use all the space.
        let bar = ui::row(0);
        bar.add_css_class("perch-top");
        bar.append(&gtk::WindowControls::new(gtk::PackType::Start));
        bar.append(&top);
        let menu = gio::Menu::new();
        for part in [
            &[("Find any action\u{2026}", "win.palette")][..],
            &[
                ("Open in your editor", "win.open-editor"),
                ("Open in a terminal", "win.open-terminal"),
                ("Show in the file manager", "win.open-folder"),
                ("Show in the browser", "win.view-online"),
            ],
            &[
                ("Try it in parallel\u{2026}", "win.parallel"),
                ("Oh no! Something went wrong\u{2026}", "win.oh-no"),
                ("Checkpoints and recovery\u{2026}", "win.saved-states"),
                ("Put changes aside (stash)\u{2026}", "win.stash"),
                ("Discard all changes\u{2026}", "win.discard-all"),
                ("Remove this repo from the list\u{2026}", "win.forget-repo"),
            ],
            &[("Settings", "win.settings"), ("Keyboard shortcuts", "win.shortcuts"), ("About Perch", "win.about")],
        ] {
            let s = gio::Menu::new();
            part.iter().for_each(|(label, action)| s.append(Some(label), Some(action)));
            menu.append_section(None, &s);
        }
        let menu_button = gtk::MenuButton::builder()
            .icon_name("open-menu-symbolic")
            .menu_model(&menu)
            .tooltip_text("Menu")
            .valign(gtk::Align::Center)
            .css_classes(["flat"])
            .build();
        let rest = ui::row(4);
        rest.set_halign(gtk::Align::End);
        rest.set_margin_start(6);
        rest.set_margin_end(6);
        let help = ui::icon_button("lifebuoy-symbolic", "Oh no! Something went wrong");
        help.set_action_name(Some("win.oh-no"));
        top.bind_property("visible", &help, "visible").sync_create().build();
        rest.append(&help);
        rest.append(&menu_button);
        rest.append(&gtk::WindowControls::new(gtk::PackType::End));
        bar.append(&rest);
        // Keeps the menu at the end when the buttons are hidden.
        top.bind_property("visible", &rest, "hexpand").invert_boolean().sync_create().build();

        let handle = gtk::WindowHandle::builder().child(&bar).build();

        let changes = Changes::new();
        // Only the page that shows says how high the window must be.
        let sides = gtk::Stack::builder().vhomogeneous(false).build();
        let views = gtk::Stack::builder().vhomogeneous(false).build();
        sides.add_named(&changes.side, Some("changes"));
        views.add_named(&changes.pane.root, Some("changes"));
        let review = Review::new();
        sides.add_named(&review.side, Some("review"));
        views.add_named(&review.pane.root, Some("review"));
        let history = History::new();
        sides.add_named(&history.side, Some("history"));
        views.add_named(&history.main, Some("history"));
        let tabs_box = ui::row(2);

        tabs_box.add_css_class("side-tabs");
        let side = ui::column(0);
        side.add_css_class("side");
        side.append(&tabs_box);
        side.append(&sides);
        sides.set_vexpand(true);
        side.set_width_request(245);
        views.add_css_class("main");
        views.set_width_request(215);
        let repo_messages = Messages::around(&views);
        let paned = gtk::Paned::builder()
            .start_child(&side)
            .end_child(&repo_messages.root)
            .position(settings.sidebar)
            .resize_start_child(false)
            .shrink_start_child(false)
            .shrink_end_child(false)
            .build();

        let busy = Busy {
            label: ui::label("", &[]),
            progress: gtk::ProgressBar::builder().valign(gtk::Align::Center).hexpand(true).build(),
            stop: gtk::Button::builder().label("Cancel").css_classes(["flat"]).build(),
            bar: gtk::Revealer::new(),
        };
        let line = ui::row(12);
        line.add_css_class("busy");
        line.append(&busy.label);
        line.append(&busy.progress);
        line.append(&busy.stop);
        busy.bar.set_child(Some(&line));

        let problem = adw::StatusPage::new();
        let problem_buttons = ui::row(12);
        problem_buttons.set_halign(gtk::Align::Center);
        problem.set_child(Some(&problem_buttons));
        let pages = gtk::Stack::builder().vhomogeneous(false).build();
        pages.add_named(&welcome(), Some("welcome"));
        pages.add_named(&problem, Some("problem"));
        pages.add_named(&paned, Some("repo"));
        pages.add_named(&gtk::Box::new(gtk::Orientation::Vertical, 0), Some("opening"));

        let content = adw::ToolbarView::new();
        content.add_top_bar(&handle);
        content.add_top_bar(&busy.bar);
        content.set_content(Some(&pages));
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
            problem_buttons,
            repo_button,
            branch_button,
            repo_picker,
            top,
            views,
            sides,
            tabs: OnceCell::new(),
            busy,
            working: RefCell::new(None),
            opening: RefCell::default(),
            changes,
            branches: BranchPicker::new(),
            sync,
            review,
            history,
        });
        #[cfg(debug_assertions)]
        crate::testing::count(&app);
        app.add_tabs(&tabs_box, &[("changes", "Changes"), ("review", "Review"), ("history", "History")]);
        app.fit_narrow_windows(&paned);
        app.connect(&paned, &pop);
        app.connect_changes();
        app.connect_branches();
        app.connect_review();
        app.connect_history();
        app.keep_times_fresh();
        let style = adw::StyleManager::default();
        let w = app.window.downgrade();
        let dark = move |s: &adw::StyleManager| {
            let Some(w) = w.upgrade() else { return };
            if s.is_dark() {
                w.add_css_class("dark");
            } else {
                w.remove_css_class("dark");
            }
        };
        dark(&style);
        style.connect_dark_notify(dark);
        app.apply_look();
        app.add_actions();
        app.show_view("changes");
        ui::keep_letters_whole(&app.window);
        timing::begin(started);
        timing::after_frame(&app.window, "first-frame", started);
        timing::watch_frames(&app);
        app
    }

    /// Half of a small screen: give the diff all the room there is.
    fn fit_narrow_windows(self: &Rc<Self>, paned: &gtk::Paned) {
        let at = adw::BreakpointCondition::new_length(
            adw::BreakpointConditionLengthType::MaxWidth,
            f64::from(NARROW),
            adw::LengthUnit::Px,
        );
        let b = adw::Breakpoint::new(at);
        for p in [&self.changes.pane, &self.review.pane, &self.history.pane] {
            p.make_narrow(&b);
        }
        for icon in [&self.repo_button.icon, &self.branch_button.icon] {
            b.add_setter(icon, "visible", Some(&false.to_value()));
        }
        self.history.make_narrow(&b);
        self.review.make_narrow(&b);
        self.repo_messages.make_narrow(&b);
        b.connect_apply(glib::clone!(
            #[weak]
            paned,
            #[weak(rename_to = app)]
            self,
            move |_| {
                paned.set_position(paned.position().min(260));
                app.review.set_narrow(true);
            }
        ));
        b.connect_unapply(glib::clone!(
            #[weak]
            paned,
            #[weak(rename_to = app)]
            self,
            move |_| {
                paned.set_position(app.settings.borrow().sidebar);
                app.review.set_narrow(false);
            }
        ));
        self.window.add_breakpoint(b);
    }

    fn add_tabs(self: &Rc<Self>, to: &gtk::Box, names: &[(&'static str, &str)]) {
        let mut all: Vec<(&'static str, gtk::ToggleButton)> = Vec::new();
        for (name, title) in names {
            let b =
                gtk::ToggleButton::builder().label(*title).can_shrink(true).css_classes(["flat"]).hexpand(true).build();
            if let Some((_, first)) = all.first() {
                b.set_group(Some(first));
            }
            let name = *name;
            b.connect_toggled(glib::clone!(
                #[weak(rename_to = app)]
                self,
                move |b| {
                    if b.is_active() {
                        app.show_view(name);
                    }
                }
            ));
            to.append(&b);
            all.push((name, b));
        }
        to.set_visible(all.len() > 1);
        let _ = self.tabs.set(all);
    }

    /// Keys go nowhere while the focus is on a page that does not show.
    fn show_page(&self, name: &str) {
        self.pages.set_visible_child_name(name);
        let focus = gtk::prelude::RootExt::focus(&self.window);
        if name == "repo" {
            let tab = self.tabs.get().and_then(|t| t.iter().find(|t| t.1.is_active()));
            if let Some((_, b)) = tab.filter(|_| focus.is_none_or(|f| !f.is_mapped())) {
                b.grab_focus();
            }
        } else if let Some(page) = self.pages.child_by_name(name)
            && focus.is_some_and(|f| !f.is_ancestor(&page))
        {
            gtk::prelude::GtkWindowExt::set_focus(&self.window, None::<&gtk::Widget>);
        }
    }

    pub fn show_view(self: &Rc<Self>, name: &'static str) {
        self.sides.set_visible_child_name(name);
        self.views.set_visible_child_name(name);
        if let Some((_, b)) = self.tabs.get().and_then(|t| t.iter().find(|t| t.0 == name)) {
            b.set_active(true);
            // Otherwise GTK picks something in the new view, such as a commit's title, and selects its text.
            b.grab_focus();
        }
        self.refresh_review();
        self.refresh_history();
    }

    pub fn is_showing(&self, name: &str) -> bool {
        self.sides.visible_child_name().as_deref() == Some(name)
    }

    pub fn set_tab(&self, name: &str, text: String) {
        if let Some((_, b)) = self.tabs.get().and_then(|t| t.iter().find(|t| t.0 == name)) {
            b.set_label(&text);
        }
    }

    fn connect(self: &Rc<Self>, paned: &gtk::Paned, pop: &gtk::Popover) {
        let p = paned.clone();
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
                    // In a narrow window the sidebar is smaller than the user chose.
                    if w.width() > NARROW {
                        s.sidebar = p.position();
                    }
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
        let s = self.settings.borrow();
        adw::StyleManager::default().set_color_scheme(match s.theme {
            Theme::System => adw::ColorScheme::Default,
            Theme::Light => adw::ColorScheme::ForceLight,
            Theme::Dark => adw::ColorScheme::ForceDark,
        });
        self.changes.pane.view.set_other_colors(s.other_colors);
        self.changes.pane.view.set_split(s.side_by_side);
        self.review.pane.view.set_other_colors(s.other_colors);
        self.review.pane.view.set_split(s.side_by_side);
        self.history.pane.view.set_other_colors(s.other_colors);
        self.history.pane.view.set_split(s.side_by_side);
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
        let mut next = self.repo_button.button.next_sibling();
        while let Some(w) = next {
            w.set_visible(open);
            next = w.next_sibling();
        }
        self.top.set_visible(open || !self.settings.borrow().repos.is_empty());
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
            "switch-repo" => self.repo_button.button.popup(),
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
            "switch-branch" => self.branch_button.button.popup(),
            "new-branch" => ui::spawn(app.new_branch(None)),
            "rename-branch" => ui::spawn(app.rename_branch()),
            "delete-branch" => ui::spawn(app.delete_branch()),
            "oh-no" => ui::spawn(app.oh_no()),
            "parallel" => ui::spawn(app.parallel()),
            "deleted-branches" => ui::spawn(app.deleted_branches()),
            "merge" => ui::spawn(app.merge_branch()),
            "pull-requests" => ui::spawn(app.pull_requests()),
            "new-pull-request" => ui::spawn(app.new_pull_request()),
            "view-online" => self.view_online(),
            "continue" => ui::spawn(app.continue_merge()),
            "abort" => ui::spawn(app.abort_merge()),
            "stash" => ui::spawn(app.put_aside()),
            "file-aside" => ui::spawn(app.put_file_aside()),
            "stashes" => ui::spawn(app.show_stashes()),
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
            "palette" => ui::spawn(app.palette()),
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
        self.menu_with(
            &[("Put this file aside", "win.file-aside"), ("Discard changes\u{2026}", "win.file-discard")],
            at,
            place,
        );
    }

    pub fn review_menu(self: &Rc<Self>, at: &gtk::Widget, place: gdk::Rectangle) {
        self.menu_with(&[("Put this file back", "win.restore-file")], at, place);
    }

    fn menu_with(self: &Rc<Self>, last: &[(&str, &str)], at: &gtk::Widget, place: gdk::Rectangle) {
        let m = gio::Menu::new();
        m.append(Some("Open in your editor"), Some("win.file-edit"));
        m.append(Some("Show in the file manager"), Some("win.file-folder"));
        m.append(Some("Copy the path"), Some("win.file-copy-path"));
        let danger = gio::Menu::new();
        for (text, action) in last {
            danger.append(Some(text), Some(action));
        }
        m.append_section(None, &danger);
        self.pop_menu(&m, at, place);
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
                    icon: "folder-symbolic",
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
        self.repo_button.set(&s.repo.name());
        self.repo_button.button.set_tooltip_text(Some(&short(&root)));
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
        self.repo_button.set("No repo open");
        self.update_actions();
        let list: Vec<String> = t.settings.iter().map(|s| format!("{} = {}", s.key, s.value)).collect();
        self.show_problem("dialog-warning-symbolic", "This repo wants to run its own programs", &format!("Its settings can start programs on your computer:\n\n{}\n\nOpen it only if you know where it comes from. Nothing has run yet.", list.join("\n")), &[("Do not open", "suggested-action"), ("Open it anyway", "")], move |app, i| {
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
        self.show_problem("dialog-information-symbolic", title, &text, &buttons, move |app, i| {
            match names[i].as_str() {
                "Try again" => app.open(path.clone()),
                "Remove from the list" => {
                    app.settings.borrow_mut().forget(&path);
                    app.save_settings();
                    app.update_actions();
                    app.show_page("welcome");
                }
                n if n.starts_with("Create") => crate::add_repo::create_dialog(app, Some(path.clone())),
                _ => app.run("add-repo"),
            }
        });
    }

    fn show_problem(
        self: &Rc<Self>,
        icon: &str,
        title: &str,
        text: &str,
        buttons: &[(&str, &str)],
        then: impl Fn(&Rc<Self>, usize) + 'static,
    ) {
        self.problem.set_icon_name(Some(icon));
        self.problem.set_title(&glib::markup_escape_text(title));
        self.problem.set_description(Some(&glib::markup_escape_text(text)));
        while let Some(c) = self.problem_buttons.first_child() {
            self.problem_buttons.remove(&c);
        }
        let then = Rc::new(then);
        for (i, (label, class)) in buttons.iter().enumerate() {
            let b = gtk::Button::builder()
                .label(*label)
                .css_classes(if class.is_empty() { vec!["pill"] } else { vec!["pill", class] })
                .build();
            let then = then.clone();
            b.connect_clicked(glib::clone!(
                #[weak(rename_to = app)]
                self,
                move |_| then(&app, i)
            ));
            self.problem_buttons.append(&b);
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
        self.repo_button.set("No repo open");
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
        self.branch_button.set(&name);
        let n = s.files().len();
        self.set_tab("changes", if n == 0 { "Changes".to_owned() } else { format!("Changes ({n})") });
        self.show_sync();
        for (name, on) in [
            ("pull-requests", s.facts.borrow().github),
            ("new-pull-request", s.facts.borrow().github),
            ("view-online", s.facts.borrow().web.is_some()),
        ] {
            if let Some(a) = self.window.lookup_action(name).and_downcast::<gio::SimpleAction>() {
                a.set_enabled(on);
            }
        }
        self.refresh_changes(s);
        self.refresh_review();
        self.refresh_history();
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

/// A full-width button at the foot of a popover.
pub fn menu_button(label: &str, action: &str, pop: &gtk::Popover) -> gtk::Button {
    let b = gtk::Button::builder().label(label).action_name(action).css_classes(["flat"]).build();
    if let Some(l) = b.child().and_downcast::<gtk::Label>() {
        l.set_xalign(0.0);
        l.remove_css_class("text-button");
    }
    b.connect_clicked(glib::clone!(
        #[weak]
        pop,
        move |_| pop.popdown()
    ));
    b
}

fn welcome() -> adw::StatusPage {
    let list = gtk::ListBox::builder().css_classes(["boxed-list"]).selection_mode(gtk::SelectionMode::None).build();
    for (icon, title, text, action) in [
        ("folder-open-symbolic", "Open a folder", "You already have a project on this computer", "win.add-repo"),
        (
            "folder-download-symbolic",
            "Clone from a link",
            "Get a project from GitHub or another server",
            "win.clone-repo",
        ),
        ("list-add-symbolic", "Create a new repo", "Start fresh, or begin tracking a folder", "win.new-repo"),
    ] {
        let r = adw::ActionRow::builder().title(title).subtitle(text).activatable(true).action_name(action).build();
        r.add_prefix(&gtk::Image::from_icon_name(icon));
        r.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
        list.append(&r);
    }
    let clamp = adw::Clamp::builder().maximum_size(440).child(&list).build();
    adw::StatusPage::builder()
        .icon_name("perch")
        .title("See every change before you commit it")
        .description("Pick a project to start. You can also drop its folder here.")
        .child(&clamp)
        .build()
}
