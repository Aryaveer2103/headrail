//! The pull requests of the repo on GitHub: a list, and one with its
//! description, checks and files. It asks GitHub only when it is opened.

use crate::dialogs;
use crate::file_list::{show_counts, show_path};
use crate::github_view::with;
use crate::glyph;
use crate::shell::Split;
use crate::ui;
use crate::window::App;
use adw::prelude::*;
use gtk::glib;
use headrail_core::github::{Check, CheckState, PrFile, PullRequest, is_web};
use headrail_core::{Cancel, Error, Kind};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

/// Coming back sooner does not ask again. The button always does.
const FRESH: Duration = Duration::from_secs(60);
/// More rows would only be slow. All of them are on GitHub.
const MOST: usize = 100;

pub struct Pulls {
    pub split: Rc<Split>,
    list: gtk::ListBox,
    again: gtk::Button,
    /// Below the list, if GitHub did not answer.
    trouble: gtk::Box,
    all: RefCell<Vec<PullRequest>>,
    files: RefCell<HashMap<u64, Vec<PrFile>>>,
    asked: Cell<Option<Instant>>,
    chosen: Cell<Option<u64>>,
    title: gtk::Label,
    tools: gtk::Box,
    scroll: gtk::ScrolledWindow,
    working: RefCell<Cancel>,
    /// For the files of the one that shows.
    reading: RefCell<Cancel>,
    quiet: Cell<bool>,
    /// What the list was made for.
    on_github: Cell<bool>,
}

fn word(s: CheckState) -> &'static str {
    match s {
        CheckState::Failed => "Failed",
        CheckState::Running => "Running",
        CheckState::Passed => "Passed",
        CheckState::Skipped => "Skipped",
    }
}

/// How the checks went, in a few words.
fn summary(p: &PullRequest) -> String {
    match p.state() {
        Some(CheckState::Failed) => format!("{} failed", ui::count(p.count(CheckState::Failed), "check", "checks")),
        Some(CheckState::Running) => "Checks running".into(),
        Some(CheckState::Passed) => "Checks passed".into(),
        _ => String::new(),
    }
}

fn updated(p: &PullRequest) -> String {
    glib::DateTime::from_iso8601(&p.updated, None).map_or_else(|_| String::new(), |d| ui::ago_short(d.to_unix()))
}

/// Only a branch in someone's fork needs its owner.
fn branch(p: &PullRequest) -> String {
    match p.from.as_ref().filter(|(o, n)| !p.url.contains(&format!("/{o}/{n}/"))) {
        Some((owner, _)) => format!("{owner}:{}", p.branch),
        None => p.branch.clone(),
    }
}

impl Pulls {
    pub fn new() -> Self {
        let list = gtk::ListBox::builder().css_classes(["plain", "problems"]).build();
        ui::name(&list, "Pull requests");
        let head = ui::row(8);
        head.add_css_class("head");
        let name = ui::label("Pull requests", &["b"]);
        name.set_hexpand(true);
        head.append(&name);
        let again = gtk::Button::builder().label("Refresh").css_classes(["txt"]).valign(gtk::Align::Center).build();
        let new = gtk::Button::builder()
            .label("New")
            .tooltip_text("New pull request")
            .action_name("win.new-pull-request")
            .valign(gtk::Align::Center)
            .build();
        ui::name(&new, "New pull request");
        head.append(&again);
        head.append(&new);
        let trouble = ui::column(10);
        trouble.add_css_class("trouble");
        trouble.set_visible(false);
        let inside = ui::column(0);
        inside.append(&list);
        inside.append(&trouble);
        let side = ui::column(0);
        side.append(&head);
        side.append(&ui::scroll(&inside));

        let back = glyph::button("back", "Back to the list (Esc)");
        back.add_css_class("back");
        back.set_valign(gtk::Align::Center);
        let title = ui::label("", &["b"]);
        title.set_hexpand(true);
        let tools = ui::row(8);
        let head = ui::row(8);
        head.add_css_class("head");
        for w in [back.upcast_ref::<gtk::Widget>(), title.upcast_ref(), tools.upcast_ref()] {
            head.append(w);
        }
        let scroll = gtk::ScrolledWindow::builder().vexpand(true).hscrollbar_policy(gtk::PolicyType::Never).build();
        let main = ui::column(0);
        main.append(&head);
        main.append(&scroll);
        main.set_size_request(300, -1);
        Self {
            split: Split::new(&side, &main, &back),
            list,
            again,
            trouble,
            all: RefCell::default(),
            files: RefCell::default(),
            asked: Cell::new(None),
            chosen: Cell::new(None),
            title,
            tools,
            scroll,
            working: RefCell::default(),
            reading: RefCell::default(),
            quiet: Cell::new(false),
            on_github: Cell::new(true),
        }
    }

    pub fn reset(&self) {
        self.working.replace(Cancel::new()).cancel();
        self.reading.replace(Cancel::new()).cancel();
        self.asked.set(None);
        self.chosen.set(None);
        self.all.borrow_mut().clear();
        self.files.borrow_mut().clear();
        self.fill(Vec::new());
        self.show_nothing();
        self.split.leave();
    }

    /// The next look asks GitHub again.
    pub fn forget(&self) {
        self.asked.set(None);
    }

    fn show_nothing(&self) {
        self.title.set_text("");
        self.scroll.set_child(gtk::Widget::NONE);
        ui::clear(&self.tools);
    }

    fn fill(&self, rows: Vec<gtk::ListBoxRow>) {
        self.quiet.set(true);
        self.list.remove_all();
        rows.iter().for_each(|r| self.list.append(r));
        self.quiet.set(false);
        self.trouble.set_visible(false);
        ui::clear(&self.trouble);
    }
}

fn row(p: &PullRequest) -> gtk::ListBoxRow {
    let title = ui::row(8);
    let n = ui::label(&format!("#{}", p.number), &["m", "dim"]);
    n.set_ellipsize(gtk::pango::EllipsizeMode::None);
    title.append(&n);
    title.append(&ui::label(&p.title, &[]));
    let more = ui::row(8);
    let from = ui::label(&branch(p), &["m", "dim", "small"]);
    from.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
    from.set_hexpand(true);
    more.append(&from);
    let state = if p.draft { "Draft".to_owned() } else { summary(p) };
    let failed = !p.draft && p.state() == Some(CheckState::Failed);
    let s = ui::label(&state, &["small", if failed { "warn" } else { "dim" }]);
    s.set_ellipsize(gtk::pango::EllipsizeMode::None);
    more.append(&s);
    let r = gtk::ListBoxRow::builder().child(&ui::two_lines(&title, &more)).tooltip_text(&p.title).build();
    let end = if state.is_empty() { String::new() } else { format!(", {state}") };
    ui::name(&r, &format!("#{} {}, {}{end}", p.number, p.title, branch(p)));
    r
}

impl App {
    pub fn connect_pulls(self: &Rc<Self>) {
        let v = &self.pulls;
        v.again.connect_clicked(glib::clone!(
            #[weak(rename_to = app)]
            self,
            move |_| {
                app.pulls.forget();
                app.refresh_pulls();
            }
        ));
        v.list.connect_row_selected(glib::clone!(
            #[weak(rename_to = app)]
            self,
            move |_, row| {
                let v = &app.pulls;
                let Some(at) = row.map(|r| r.index() as usize).filter(|_| !v.quiet.get()) else { return };
                let n = v.all.borrow().get(at).map(|p| p.number);
                if n.is_some() && v.chosen.get() != n {
                    v.chosen.set(n);
                    app.show_pull();
                }
            }
        ));
        v.list.connect_row_activated(glib::clone!(
            #[weak(rename_to = app)]
            self,
            move |_, _| app.pulls.split.enter_if_narrow()
        ));
    }

    /// After every look at the repo. That must not ask GitHub, or saving a file would.
    pub fn check_pulls(self: &Rc<Self>) {
        if self.session().is_some_and(|s| s.facts.borrow().github != self.pulls.on_github.get()) {
            self.refresh_pulls();
        }
    }

    /// Asks GitHub, if this was not done a moment ago.
    pub fn refresh_pulls(self: &Rc<Self>) {
        let v = &self.pulls;
        let Some(s) = self.session() else { return };
        if !self.is_showing("pulls") {
            return;
        }
        let github = s.facts.borrow().github;
        v.again.set_visible(github);
        v.on_github.set(github);
        if !github {
            v.working.replace(Cancel::new()).cancel();
            v.asked.set(None);
            v.all.borrow_mut().clear();
            v.chosen.set(None);
            self.nav.set_count("pulls", "", "");
            v.fill(vec![ui::note_row("This repo is not on GitHub")]);
            return v.show_nothing();
        }
        if v.asked.get().is_some_and(|t| t.elapsed() < FRESH) {
            return;
        }
        v.asked.set(Some(Instant::now()));
        if v.all.borrow().is_empty() {
            v.fill(vec![ui::note_row("Asking GitHub\u{2026}")]);
        }
        v.again.set_sensitive(false);
        let cancel = Cancel::new();
        v.working.replace(cancel.clone()).cancel();
        ui::spawn(glib::clone!(
            #[weak(rename_to = app)]
            self,
            async move {
                let (repo, stop) = (s.repo.clone(), cancel.clone());
                let r = ui::blocking(move || with(&repo, |g| g.pull_requests(&stop))).await;
                let v = &app.pulls;
                if cancel.is_cancelled() || !app.is_current(&s) {
                    return;
                }
                v.again.set_sensitive(true);
                match r {
                    Ok(l) => app.list_pulls(l),
                    Err(e) => app.pulls_failed(&e),
                }
            }
        ));
    }

    fn list_pulls(self: &Rc<Self>, list: Vec<PullRequest>) {
        let v = &self.pulls;
        let n = list.len();
        let words = if n == 0 { String::new() } else { format!("{n} open") };
        self.nav.set_count("pulls", &if n == 0 { String::new() } else { n.to_string() }, &words);
        let had_focus = v.list.focus_child().is_some();
        v.fill(if n == 0 { vec![ui::note_row("No open pull requests")] } else { list.iter().map(row).collect() });
        v.files.borrow_mut().clear();
        let at = v.chosen.get().and_then(|c| list.iter().position(|p| p.number == c));
        let at = at.or((n > 0).then_some(0));
        v.chosen.set(at.map(|i| list[i].number));
        v.all.replace(list);
        v.quiet.set(true);
        let row = at.and_then(|i| v.list.row_at_index(i as i32));
        v.list.select_row(row.as_ref());
        v.quiet.set(false);
        if had_focus && let Some(r) = row {
            r.grab_focus();
        }
        self.show_pull();
    }

    fn pulls_failed(self: &Rc<Self>, e: &Error) {
        let v = &self.pulls;
        // What was read before may be old, but the next look asks again.
        v.asked.set(None);
        v.all.borrow_mut().clear();
        v.chosen.set(None);
        v.fill(Vec::new());
        v.show_nothing();
        v.split.leave();
        self.nav.set_count("pulls", "", "");
        let auth = e.kind == Kind::Auth;
        v.trouble.append(&ui::text(if auth { "Log in to GitHub first" } else { "No answer from GitHub" }, &["b"]));
        v.trouble.append(&ui::text(&e.message, &["dim"]));
        if auth {
            let b = gtk::Button::builder()
                .label("Copy \u{201c}gh auth login\u{201d}")
                .halign(gtk::Align::Start)
                .css_classes(["low"])
                .build();
            b.connect_clicked(glib::clone!(
                #[weak(rename_to = app)]
                self,
                move |_| {
                    app.window.clipboard().set_text("gh auth login");
                    app.toast("Copied");
                }
            ));
            v.trouble.append(&b);
        } else if !e.details.is_empty() {
            let x = gtk::Expander::builder().label("The exact message").child(&dialogs::git_output(&e.details)).build();
            v.trouble.append(&x);
        }
        v.trouble.set_visible(true);
    }

    fn show_pull(self: &Rc<Self>) {
        let v = &self.pulls;
        v.reading.replace(Cancel::new()).cancel();
        let p = v.chosen.get().and_then(|n| v.all.borrow().iter().find(|p| p.number == n).cloned());
        v.show_nothing();
        let Some(p) = p else { return };
        v.title.set_text(&format!("#{} {}", p.number, p.title));
        v.title.set_tooltip_text(Some(&p.title));
        let web = gtk::Button::builder().label("Open on GitHub").css_classes(["txt"]).build();
        let go = gtk::Button::builder()
            .label("Switch")
            .tooltip_text("Gets the commits and switches to the branch")
            .css_classes(["suggested-action"])
            .build();
        for b in [&web, &go] {
            b.set_valign(gtk::Align::Center);
            v.tools.append(b);
        }
        let url = p.url.clone();
        web.connect_clicked(glib::clone!(
            #[weak(rename_to = app)]
            self,
            move |_| app.open_web(&url)
        ));
        go.connect_clicked(glib::clone!(
            #[weak(rename_to = app)]
            self,
            #[strong]
            p,
            move |_| ui::spawn(app.switch_to_pull_request(p.clone()))
        ));

        let body = ui::column(20);
        body.add_css_class("recover");
        let draft = if p.draft { ", draft" } else { "" };
        let about = ui::column(4);
        about.append(&ui::text(&format!("{} into {}", branch(&p), p.base), &["m"]));
        about.append(&ui::text(&format!("by {}, {}{draft}", p.author, updated(&p)), &["dim"]));
        body.append(&about);
        if !p.body.trim().is_empty() {
            body.append(&ui::titled("Description", &self.markdown(&p.body)));
        }
        if !p.checks.is_empty() {
            body.append(&ui::titled("Checks", &self.checks(&p.checks)));
        }
        let files = ui::column(0);
        files.add_css_class("picks");
        body.append(&ui::titled("Files", &files));
        v.scroll.set_child(Some(&ui::at_left(&body, 900, false, |_| {})));

        if let Some(l) = v.files.borrow().get(&p.number) {
            return show_files(&files, l);
        }
        files.append(&line("Asking GitHub\u{2026}"));
        let Some(s) = self.session() else { return };
        let cancel = Cancel::new();
        v.reading.replace(cancel.clone());
        ui::spawn(glib::clone!(
            #[weak(rename_to = app)]
            self,
            #[weak]
            files,
            async move {
                let (repo, stop, n) = (s.repo.clone(), cancel.clone(), p.number);
                let r = ui::blocking(move || with(&repo, |g| g.files(n, &stop))).await;
                if cancel.is_cancelled() {
                    return;
                }
                ui::clear(&files);
                match r {
                    Ok(l) => {
                        show_files(&files, &l);
                        app.pulls.files.borrow_mut().insert(n, l);
                    }
                    Err(e) => files.append(&line(&e.message)),
                }
            }
        ));
    }

    fn checks(self: &Rc<Self>, all: &[Check]) -> gtk::Box {
        let b = ui::column(0);
        b.add_css_class("picks");
        let mut all: Vec<&Check> = all.iter().collect();
        all.sort_by_key(|c| match c.state {
            CheckState::Failed => 0,
            CheckState::Running => 1,
            CheckState::Passed => 2,
            CheckState::Skipped => 3,
        });
        let more = all.len().saturating_sub(MOST);
        for c in all.into_iter().take(MOST) {
            let r = ui::row(12);
            let name = ui::label(&c.name, &["m"]);
            name.set_hexpand(true);
            let state = ui::label(word(c.state), &[if c.state == CheckState::Failed { "warn" } else { "dim" }]);
            state.set_ellipsize(gtk::pango::EllipsizeMode::None);
            r.append(&name);
            r.append(&state);
            if !is_web(&c.url) {
                r.add_css_class("line");
                b.append(&r);
                continue;
            }
            let go = gtk::Button::builder().child(&r).css_classes(["line"]).tooltip_text("Open in the browser").build();
            ui::name(&go, &format!("{}, {}", c.name, word(c.state)));
            let url = c.url.clone();
            go.connect_clicked(glib::clone!(
                #[weak(rename_to = app)]
                self,
                move |_| app.open_web(&url)
            ));
            b.append(&go);
        }
        if more > 0 {
            b.append(&line(&format!("{more} more on GitHub")));
        }
        b
    }
}

fn line(text: &str) -> gtk::Box {
    let r = ui::row(0);
    r.add_css_class("line");
    r.append(&ui::text(text, &["dim"]));
    r
}

fn show_files(b: &gtk::Box, list: &[PrFile]) {
    for f in list.iter().take(MOST) {
        let r = ui::row(12);
        r.add_css_class("line");
        let path = ui::label("", &["m"]);
        path.set_ellipsize(gtk::pango::EllipsizeMode::Start);
        path.set_hexpand(true);
        show_path(&path, &f.path);
        let counts = ui::label("", &["m", "counts"]);
        counts.set_ellipsize(gtk::pango::EllipsizeMode::None);
        show_counts(&counts, f.added, f.deleted);
        r.append(&path);
        r.append(&counts);
        b.append(&r);
    }
    if list.is_empty() {
        b.append(&line("No files changed"));
    } else if list.len() > MOST {
        b.append(&line(&format!("{} more on GitHub", list.len() - MOST)));
    }
}
