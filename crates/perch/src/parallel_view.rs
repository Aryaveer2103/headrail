//! "Try it in parallel": several workspaces of one repo, with an agent in
//! each, on one screen. It only shows and starts things. The work of a copy
//! comes over when the user asks for it, as ordinary changes.

use crate::dialogs::{self, Problem, Tone};
use crate::diff_pane::DiffPane;
use crate::diff_view::Purpose;
use crate::file_list::{FileList, FileRow, Kind as RowKind};
use crate::ohno_view::{page, scrolled};
use crate::tools::{self, Agent};
use crate::ui;
use crate::window::{App, Session};
use adw::prelude::*;
use gtk::glib;
use perch_core::diff::LARGE;
use perch_core::parallel::{Compared, Glance, Ignored, Sides, Workspace, folder_for};
use perch_core::review::SummaryCache;
use perch_core::snapshot::IdCache;
use perch_core::{Cancel, Kind, Repo, RepoPath, Result};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::sync::{Arc, Mutex};
use std::time::{Duration, UNIX_EPOCH};

/// How long to wait between two looks at the workspaces.
const PAUSE: Duration = Duration::from_millis(1500);

/// What makes the next look at a workspace fast.
#[derive(Default)]
struct Memory {
    ids: IdCache,
    sums: Mutex<SummaryCache>,
}

type Seen = (Workspace, Result<Glance>);

struct Card {
    root: gtk::Box,
    title: gtk::Label,
    state: gtk::Label,
    facts: gtk::Label,
    keep: gtk::Button,
}

/// The open screen.
struct Board {
    app: Weak<App>,
    session: Rc<Session>,
    dialog: glib::WeakRef<adw::Dialog>,
    nav: glib::WeakRef<adw::NavigationView>,
    list: gtk::Box,
    compare: gtk::Button,
    cards: RefCell<Vec<(PathBuf, Card)>>,
    seen: RefCell<Vec<Seen>>,
    memory: RefCell<HashMap<PathBuf, Arc<Memory>>>,
    gone: Cell<usize>,
    stop: Cancel,
}

fn data_dir() -> PathBuf {
    glib::user_data_dir().join("perch")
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

fn who(running: &[String]) -> String {
    let agents: Vec<&str> =
        running.iter().filter_map(|r| tools::AGENTS.iter().find(|a| a.program == r)).map(|a| a.name).collect();
    match (agents.is_empty(), running.is_empty()) {
        (false, _) => format!("{} is running", agents.join(" and ")),
        (true, false) => format!("Open there: {}", running.join(", ")),
        _ => "Nothing is running there".into(),
    }
}

fn facts(g: &Glance) -> String {
    let mut v = Vec::new();
    if g.files.is_empty() && g.commits == 0 {
        return "No changes yet".into();
    }
    v.push(ui::count(g.files.len(), "file changed", "files changed"));
    v.push(format!("+{} \u{2212}{}", g.added(), g.deleted()));
    if g.commits > 0 {
        v.push(ui::count(g.commits, "commit", "commits"));
    }
    if g.warnings() > 0 {
        v.push(format!("\u{26a0} {}", ui::count(g.warnings(), "warning", "warnings")));
    }
    if let Some(t) = g.last_change.and_then(|t| t.duration_since(UNIX_EPOCH).ok()) {
        v.push(format!("last change {}", ui::ago(t.as_secs() as i64)));
    }
    v.join(" \u{b7} ")
}

impl App {
    pub async fn parallel(self: Rc<Self>) {
        let Some(s) = self.session() else { return };
        if self.is_busy() {
            return self.toast("Wait until this is done, or cancel it first");
        }
        let nav = adw::NavigationView::new();
        let d = adw::Dialog::builder()
            .title("Try it in parallel")
            .content_width(820)
            .content_height(640)
            .width_request(340)
            .height_request(300)
            .child(&nav)
            .build();
        let list = ui::column(12);
        list.add_css_class("parallel");
        let compare =
            gtk::Button::builder().label("Compare\u{2026}").tooltip_text("Look at two of them file by file").build();
        let more = gtk::Button::builder().label("Add\u{2026}").tooltip_text("Make more workspaces").build();
        let bar = adw::HeaderBar::new();
        bar.pack_start(&more);
        bar.pack_start(&compare);
        let view = adw::ToolbarView::new();
        view.add_top_bar(&bar);
        view.set_content(Some(&scrolled(&list)));
        let first = adw::NavigationPage::with_tag(&view, "Try it in parallel", "all");
        nav.add(&first);
        let board = Rc::new(Board {
            app: Rc::downgrade(&self),
            session: s,
            dialog: d.downgrade(),
            nav: nav.downgrade(),
            list,
            compare: compare.clone(),
            cards: RefCell::default(),
            seen: RefCell::default(),
            memory: RefCell::default(),
            gone: Cell::new(usize::MAX),
            stop: Cancel::new(),
        });
        let b = Rc::downgrade(&board);
        more.connect_clicked(move |_| {
            if let Some(b) = b.upgrade() {
                ui::spawn(async move { b.ask_for_more().await });
            }
        });
        let b = Rc::downgrade(&board);
        compare.connect_clicked(move |_| {
            if let Some(b) = b.upgrade() {
                b.compare();
            }
        });
        let stop = board.stop.clone();
        d.connect_closed(move |_| stop.cancel());
        d.present(Some(&self.window));
        board.look().await;
        if board.seen.borrow().is_empty() && board.gone.get() == 0 {
            board.ask_for_more().await;
        }
        // The board lives as long as this, and this as long as the dialog.
        ui::spawn(async move {
            loop {
                glib::timeout_future(PAUSE).await;
                if board.stop.is_cancelled() {
                    return;
                }
                board.look().await;
            }
        });
    }
}

impl Board {
    /// Reads all workspaces once and shows them.
    async fn look(self: &Rc<Self>) {
        let (repo, stop) = (self.session.repo.clone(), self.stop.clone());
        let known = self.memory.borrow().clone();
        let r = ui::blocking(move || {
            let mut out: Vec<(Seen, Arc<Memory>)> = Vec::new();
            for w in repo.workspaces()? {
                let m = known.get(&w.path).cloned().unwrap_or_default();
                let g = match m.sums.lock() {
                    Ok(mut sums) => repo.look_at(&w, &m.ids, &mut sums, &stop),
                    Err(_) => Err(perch_core::Error::cancelled()),
                };
                stop.check()?;
                out.push(((w, g), m));
            }
            Ok((out, repo.removed_workspaces()?.len()))
        })
        .await;
        if self.stop.is_cancelled() {
            return;
        }
        match r {
            Ok((all, gone)) => {
                let (seen, memory): (Vec<Seen>, Vec<_>) = all.into_iter().unzip();
                self.memory.replace(seen.iter().map(|s| s.0.path.clone()).zip(memory).collect());
                // Git may still be making one, and only at the end it is known to be ours.
                let kind = |s: &Seen| (s.0.path.clone(), s.0.is_ours());
                let same = self.seen.borrow().iter().map(kind).eq(seen.iter().map(kind));
                self.seen.replace(seen);
                if !same || self.list.first_child().is_none() || self.gone.replace(gone) != gone {
                    self.gone.set(gone);
                    self.lay_out();
                }
                self.show();
            }
            Err(e) if e.kind == Kind::Cancelled => {}
            Err(e) => {
                self.clear();
                self.cards.borrow_mut().clear();
                // So that the next good look draws everything again.
                self.gone.set(usize::MAX);
                self.list.append(&ui::text(&e.message, &["error"]));
            }
        }
    }

    fn clear(&self) {
        while let Some(c) = self.list.first_child() {
            self.list.remove(&c);
        }
    }

    /// Only when a workspace came or went, so that the focus stays elsewhere.
    fn lay_out(self: &Rc<Self>) {
        self.clear();
        let mut cards = Vec::new();
        let (mut ours, mut others) = (Vec::new(), Vec::new());
        for (w, _) in self.seen.borrow().iter() {
            let c = self.card(w);
            if w.is_ours() {
                ours.push(c.root.clone())
            } else {
                others.push(c.root.clone())
            }
            cards.push((w.path.clone(), c));
        }
        if ours.is_empty() {
            self.list.append(&ui::text(
                "No workspaces yet. \u{201c}Add\u{201d} makes copies of this repo, so that several agents can try the same task. Your own files stay as they are.",
                &["dim-label"],
            ));
        }
        ours.iter().for_each(|c| self.list.append(c));
        if !others.is_empty() {
            self.list.append(&ui::text("Other folders of this repo (worktrees)", &["heading"]));
            others.iter().for_each(|c| self.list.append(c));
        }
        if self.gone.get() > 0 {
            let b = gtk::Button::builder()
                .label("Bring back a removed workspace\u{2026}")
                .halign(gtk::Align::Center)
                .css_classes(["flat"])
                .build();
            b.connect_clicked(self.then(|b| async move { b.bring_back().await }));
            self.list.append(&b);
        }
        self.compare.set_sensitive(cards.len() > 1);
        self.cards.replace(cards);
    }

    /// A handler for a button that starts some work and holds nothing alive.
    fn then<F: Future<Output = ()> + 'static>(
        self: &Rc<Self>,
        f: impl Fn(Rc<Self>) -> F + 'static,
    ) -> impl Fn(&gtk::Button) + 'static {
        let b = Rc::downgrade(self);
        move |_| {
            if let Some(b) = b.upgrade() {
                ui::spawn(f(b));
            }
        }
    }

    fn card(self: &Rc<Self>, w: &Workspace) -> Card {
        let name = w.name();
        let button = |label: &str, tip: &str| {
            let b = gtk::Button::builder().label(label).tooltip_text(tip).build();
            // GTK would read only the text on the button, the same on each card.
            b.reset_relation(gtk::AccessibleRelation::LabelledBy);
            b.update_property(&[gtk::accessible::Property::Label(&format!("{label}: {name}"))]);
            b
        };
        let title = ui::label(&name, &["heading"]);
        title.set_hexpand(true);
        let state = ui::label("", &["caption"]);
        let facts = ui::text("", &["dim-label", "numeric"]);
        let top = ui::row(8);
        top.append(&title);
        top.append(&state);
        let review = button("Look at it", "Opens it in a window of its own");
        let terminal = button("Terminal", "Opens a terminal in this folder");
        let keep = button("Keep this one", "Brings the result into your folder, as changes to look at");
        let remove = ui::icon_button("user-trash-symbolic", &format!("Remove \u{201c}{name}\u{201d}\u{2026}"));
        let bar = ui::row(6);
        bar.append(&review);
        bar.append(&terminal);
        bar.append(&keep);
        let space = ui::row(0);
        space.set_hexpand(true);
        bar.append(&space);
        bar.append(&remove);
        let root = ui::column(8);
        root.set_css_classes(&["card", "workspace"]);
        root.append(&top);
        root.append(&facts);
        root.append(&bar);
        remove.set_visible(!w.is_main);
        let path = w.path.clone();
        review.connect_clicked(self.then(move |b| {
            let path = path.clone();
            async move { b.open_window(&path) }
        }));
        let path = w.path.clone();
        terminal.connect_clicked(self.then(move |b| {
            let path = path.clone();
            async move { b.start(&path, None) }
        }));
        let path = w.path.clone();
        keep.connect_clicked(self.then(move |b| {
            let path = path.clone();
            async move { b.keep(&path).await }
        }));
        let path = w.path.clone();
        remove.connect_clicked(self.then(move |b| {
            let path = path.clone();
            async move { b.remove(&path).await }
        }));
        Card { root, title, state, facts, keep }
    }

    fn show(&self) {
        for ((w, g), (_, c)) in self.seen.borrow().iter().zip(self.cards.borrow().iter()) {
            c.title.set_tooltip_text(Some(&w.path.to_string_lossy()));
            match g {
                Ok(g) => {
                    c.state.set_text(&who(&g.running));
                    c.facts.set_text(&facts(g));
                    c.keep.set_sensitive(!g.files.is_empty());
                }
                Err(e) => {
                    c.state.set_text("");
                    c.facts.set_text(if w.missing { "This folder is gone." } else { &e.message });
                    c.keep.set_sensitive(false);
                }
            }
        }
    }

    fn find(&self, path: &Path) -> Option<(Workspace, Option<Glance>)> {
        let seen = self.seen.borrow();
        let (w, g) = seen.iter().find(|s| s.0.path == path)?;
        Some((w.clone(), g.as_ref().ok().cloned()))
    }

    fn close(&self) {
        if let Some(d) = self.dialog.upgrade() {
            d.force_close();
        }
    }

    fn open_window(&self, path: &Path) {
        self.close();
        if let Some(w) = self.app.upgrade().and_then(|a| a.windows()) {
            w.open(path.to_owned());
        }
    }

    /// A terminal in the folder, with the agent in it if there is one.
    fn start(&self, path: &Path, agent: Option<&Agent>) {
        if let Some(app) = self.app.upgrade()
            && !app.terminal_at(path, agent)
        {
            app.toast("Perch found no terminal that it knows. Choose one in the settings.");
        }
    }

    async fn ask_for_more(self: &Rc<Self>) {
        let (Some(app), Some(nav)) = (self.app.upgrade(), self.nav.upgrade()) else { return };
        let repo = self.session.repo.clone();
        let ignored = ui::blocking(move || repo.ignored_files(&Cancel::new())).await.unwrap_or_default();
        let changes = self.session.files().len();
        let taken: Vec<String> = self.seen.borrow().iter().map(|s| s.0.name()).collect();
        let body = ui::column(18);
        body.add_css_class("oh-no");
        body.append(&ui::text(
            "Perch makes separate copies of this repo, each with a branch of its own, and opens a terminal in each. Give every agent the same task, then keep the result you like best. Your own files stay as they are.",
            &[],
        ));
        if changes > 0 {
            let n = ui::count(changes, "uncommitted change stays", "uncommitted changes stay");
            body.append(&ui::text(&format!("The copies start from your last commit. Your {n} here."), &["dim-label"]));
        }
        let here = tools::agents();
        let mut names: Vec<&str> = here.iter().map(|a| a.name).collect();
        names.push("Only a terminal");
        let how_many = adw::SpinRow::with_range(if taken.is_empty() { 2.0 } else { 1.0 }, 4.0, 1.0);
        how_many.set_title("How many");
        how_many.set_value(if taken.is_empty() { 2.0 } else { 1.0 });
        let who: Vec<adw::ComboRow> = (0..4)
            .map(|i| {
                let r = adw::ComboRow::builder()
                    .title(format!("Workspace {}", i + 1))
                    .model(&gtk::StringList::new(&names))
                    .build();
                r.set_selected((i % here.len().max(1)) as u32);
                r
            })
            .collect();
        let g = adw::PreferencesGroup::new();
        g.add(&how_many);
        who.iter().for_each(|r| g.add(r));
        body.append(&g);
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
        let ticks = copy_rows(&body, &ignored);
        let problem = Problem::new();
        body.append(problem.root());
        let yes = gtk::Button::builder()
            .label("Make them")
            .halign(gtk::Align::Center)
            .css_classes(["pill", "suggested-action"])
            .build();
        body.append(&yes);
        nav.push(&page("New workspaces", &scrolled(&body), Some(yes.upcast_ref())));
        let b = Rc::downgrade(self);
        let app = Rc::downgrade(&app);
        yes.connect_clicked(move |yes| {
            let (Some(b), Some(app)) = (b.upgrade(), app.upgrade()) else { return };
            let n = how_many.value() as usize;
            let picked: Vec<Option<&'static Agent>> =
                who.iter().take(n).map(|r| here.get(r.selected() as usize).copied()).collect();
            let copy: Vec<RepoPath> =
                ignored.iter().zip(&ticks).filter(|(_, t)| t.is_active()).map(|(i, _)| i.path.clone()).collect();
            let names = free_names(&picked, &taken);
            let (yes, problem) = (yes.clone(), problem.clone());
            yes.set_sensitive(false);
            ui::spawn(async move {
                let r = app
                    .act("Making the workspaces", move |r, _, cancel, on_line| {
                        r.make_workspaces(&folder_for(r, &data_dir()), &names, &copy, cancel, on_line)
                    })
                    .await;
                yes.set_sensitive(true);
                match r {
                    Ok(made) => {
                        for (w, a) in made.iter().zip(picked) {
                            b.start(&w.path, a);
                        }
                        // First, so that the page is not empty for a moment.
                        b.look().await;
                        if let Some(nav) = b.nav.upgrade() {
                            nav.pop_to_tag("all");
                        }
                    }
                    Err(e) => problem.error(&e),
                }
            });
        });
    }

    async fn keep(self: &Rc<Self>, path: &Path) {
        let (Some(app), Some((w, g))) = (self.app.upgrade(), self.find(path)) else { return };
        let running = g.map(|g| g.running).unwrap_or_default();
        if running.iter().any(|r| tools::AGENTS.iter().any(|a| a.program == r)) {
            let body = "Its work may not be finished. You get the files as they are right now.";
            if !dialogs::confirm(&app, &format!("{}. Keep it already?", who(&running)), body, "Keep it", Tone::Normal)
                .await
            {
                return;
            }
        }
        self.close();
        let name = w.name();
        match app.act("Bringing it over", move |r, cache, cancel, _| r.keep_workspace(&w, cache, cancel)).await {
            Ok(k) => {
                app.show_view("changes");
                let (a, n) = (Rc::downgrade(&app), ui::count(k.files.len(), "file", "files"));
                let text = format!("{n} from \u{201c}{name}\u{201d}. Nothing is committed yet.");
                app.toast_action(&text, "Undo", move || {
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
            Err(e) => dialogs::show_error(&app, &e).await,
        }
    }

    async fn remove(self: &Rc<Self>, path: &Path) {
        let (Some(app), Some((w, g))) = (self.app.upgrade(), self.find(path)) else { return };
        let (repo, ws, g) = (self.session.repo.clone(), w.clone(), g.unwrap_or_default());
        let open = ui::blocking(move || repo.unfinished(&ws, &g, &Cancel::new())).await;
        let mut body = String::new();
        if !w.is_ours() {
            body.push_str("Another tool made this one, and may still need it.\n\n");
        }
        match open {
            Ok(list) if !list.is_empty() => body.push_str(&format!("{}\n\n", list.join("\n"))),
            Ok(_) => {}
            Err(e) => return dialogs::show_error(&app, &e).await,
        }
        body.push_str("Perch saves the files first, so you can bring it back later. Commits stay on their branch.");
        let title = format!("Remove \u{201c}{}\u{201d}?", w.name());
        if !dialogs::confirm(&app, &title, &body, "Remove", Tone::Danger).await {
            return;
        }
        // A window without a folder would only show errors.
        if let Some(other) = app.windows().and_then(|all| all.with(&w.path)) {
            if Rc::ptr_eq(&other, &app) || other.is_busy() {
                return app.toast("This workspace is busy in another window");
            }
            other.close_dialogs();
            other.window.close();
        }
        let r = app
            .act("Removing the workspace", move |r, _, cancel, _| r.remove_workspace(&w, &IdCache::default(), cancel))
            .await;
        if let Err(e) = r {
            dialogs::show_error(&app, &e).await;
        }
        self.look().await;
    }

    async fn bring_back(self: &Rc<Self>) {
        let Some(app) = self.app.upgrade() else { return };
        let repo = self.session.repo.clone();
        let list = match ui::blocking(move || repo.removed_workspaces()).await {
            Ok(l) => l,
            Err(e) => return dialogs::show_error(&app, &e).await,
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
        let Some(gone) =
            dialogs::choose(&app, "Bring back a workspace", body, &ways).await.and_then(|i| list.into_iter().nth(i))
        else {
            return;
        };
        if let Err(e) = app.act("Bringing it back", move |r, _, c, _| r.bring_back_workspace(&gone, c)).await {
            dialogs::show_error(&app, &e).await;
        }
        self.look().await;
    }

    /// Two workspaces file by file, as they were when this was opened.
    fn compare(self: &Rc<Self>) {
        let Some(nav) = self.nav.upgrade() else { return };
        let all: Vec<(Workspace, Glance)> =
            self.seen.borrow().iter().filter_map(|(w, g)| Some((w.clone(), g.as_ref().ok()?.clone()))).collect();
        if all.len() < 2 {
            return;
        }
        let names: Vec<String> = all.iter().map(|(w, _)| w.name()).collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let pick = |title: &str, at: u32| {
            let d = gtk::DropDown::from_strings(&names);
            d.set_selected(at);
            d.update_property(&[gtk::accessible::Property::Label(title)]);
            d
        };
        let (first, second) = (pick("First workspace", 0), pick("Second workspace", 1));
        let line = ui::row(8);
        line.add_css_class("bar");
        line.append(&ui::label("From", &["dim-label"]));
        line.append(&first);
        line.append(&ui::label("to", &["dim-label"]));
        line.append(&second);
        let list = FileList::new("Files that one of them changed", "");
        list.root.set_size_request(120, 90);
        let pane = Rc::new(DiffPane::new(Purpose::Read));
        let paned = gtk::Paned::builder()
            .start_child(&list.root)
            .end_child(&pane.root)
            .position(230)
            .resize_start_child(false)
            .shrink_start_child(false)
            .vexpand(true)
            .build();
        let body = ui::column(0);
        body.append(&line);
        body.append(&paned);
        let c = Rc::new(Comparison {
            repo: self.session.repo.clone(),
            all,
            pair: Cell::new((0, 1)),
            files: RefCell::default(),
            working: RefCell::default(),
            list: list.weak(),
            pane: Rc::downgrade(&pane),
        });
        let fill = {
            let (c, a, b) = (c.clone(), first.downgrade(), second.downgrade());
            move |_: &gtk::DropDown| {
                if let (Some(a), Some(b)) = (a.upgrade(), b.upgrade()) {
                    c.fill(a.selected() as usize, b.selected() as usize);
                }
            }
        };
        first.connect_selected_notify(fill.clone());
        second.connect_selected_notify(fill.clone());
        list.connect_selected(move |p| c.show(p));
        let p = page("Compare", body.upcast_ref(), Some(list.list.upcast_ref()));
        fill(&first);
        // Widgets do not own what fills them, so the page does.
        p.connect_hidden(move |_| {
            let _ = (&list, &pane);
        });
        nav.push(&p);
    }
}

struct Comparison {
    repo: Arc<Repo>,
    all: Vec<(Workspace, Glance)>,
    pair: Cell<(usize, usize)>,
    files: RefCell<Vec<Compared>>,
    working: RefCell<Cancel>,
    list: Weak<crate::file_list::Inner>,
    pane: Weak<DiffPane>,
}

impl Comparison {
    fn fill(&self, a: usize, b: usize) {
        let (Some(list), Some(pane)) = (self.list.upgrade().map(FileList::from), self.pane.upgrade()) else { return };
        let (Some(x), Some(y)) = (self.all.get(a), self.all.get(b)) else { return };
        self.pair.set((a, b));
        self.working.replace(Cancel::new()).cancel();
        let files = if a == b { Vec::new() } else { Repo::compare_workspaces(&x.1, &y.1) };
        let rows = files
            .iter()
            .map(|c| {
                let kind = match c.sides {
                    Sides::OnlyFirst => RowKind::First,
                    Sides::OnlySecond => RowKind::Second,
                    Sides::Same => RowKind::Same,
                    Sides::Different => RowKind::Both,
                };
                FileRow::new(c.path.clone(), kind)
            })
            .collect();
        // The place where they disagree is what matters most.
        let first = files.iter().find(|c| c.sides == Sides::Different).map(|c| c.path.clone());
        self.files.replace(files);
        list.set_rows(rows);
        match first.or_else(|| list.first()) {
            Some(p) => {
                list.select(&p);
                self.show(&p);
            }
            None if a == b => pane.say("view-dual-symbolic", "Choose two different ones", ""),
            None => pane.say("object-select-symbolic", "Neither changed anything", ""),
        }
    }

    fn show(&self, p: &RepoPath) {
        let Some(pane) = self.pane.upgrade() else { return };
        let Some(c) = self.files.borrow().iter().find(|c| c.path == *p).cloned() else { return };
        let (a, b) = self.pair.get();
        let (a, b) = (self.all[a].0.clone(), self.all[b].0.clone());
        pane.clear_notes();
        let note = match c.sides {
            Sides::OnlyFirst => format!("Only \u{201c}{}\u{201d} changed this file.", a.name()),
            Sides::OnlySecond => format!("Only \u{201c}{}\u{201d} changed this file.", b.name()),
            Sides::Same => "Both made the same change.".into(),
            Sides::Different => "Both changed this file, and not in the same way.".into(),
        };
        let signs = format!("{note} \u{2212} is \u{201c}{}\u{201d}, + is \u{201c}{}\u{201d}.", a.name(), b.name());
        let text = ui::text(if c.sides == Sides::Same { &note } else { &signs }, &["dim-label", "compare-note"]);
        pane.notes.append(&text);
        let cancel = Cancel::new();
        self.working.replace(cancel.clone()).cancel();
        let (repo, stop, p) = (self.repo.clone(), cancel.clone(), p.clone());
        let same = c.sides == Sides::Same;
        ui::spawn(async move {
            let r = ui::blocking(move || repo.compare_file((&a, &b), &c, LARGE, &stop)).await;
            match r {
                _ if cancel.is_cancelled() => {}
                Ok(_) if same => pane.say("object-select-symbolic", "The same in both", ""),
                Ok(d) => pane.show(&p, d),
                Err(e) if e.kind == Kind::Cancelled => {}
                Err(e) => pane.show_error(&p, &e),
            }
        });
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
            c.update_property(&[gtk::accessible::Property::Label(&name)]);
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
        assert_eq!(who(&["claude".into(), "zsh".into()]), "Claude Code is running");
        assert_eq!(who(&["zsh".into()]), "Open there: zsh");
    }
}
