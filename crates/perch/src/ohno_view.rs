//! "Oh no": the window that helps when something went wrong. It looks first,
//! puts what fits at the top, and explains each fix before doing it.

use crate::clean_view::message_fields;
use crate::dialogs::{self, Problem};
use crate::ui;
use crate::window::{App, Session};
use adw::prelude::*;
use gtk::glib;
use perch_core::branch::Branch;
use perch_core::commit::Pick;
use perch_core::fix::{Fixed, Target, Undo};
use perch_core::git::OnLine;
use perch_core::history::Commit;
use perch_core::repo::Operation;
use perch_core::snapshot::{IdCache, Point};
use perch_core::status::Change;
use perch_core::trouble::{Finding, Fit, Look, Trouble};
use perch_core::{Cancel, Kind, Repo, RepoPath, Result};
use std::cell::RefCell;
use std::rc::{Rc, Weak};

type Job = Box<dyn FnOnce(&Repo, &IdCache, &Cancel, OnLine<'_>) -> Result<Fixed> + Send>;
type Maker = Rc<dyn Fn() -> Option<Job>>;

/// The newest fix, so that it can be undone after its message is gone.
pub struct LastFix {
    session: Weak<Session>,
    done: String,
    /// Put into the commit box by the fix.
    message: String,
    undo: Undo,
}

/// The files of one saved state, by its name, and which of them are ticked.
type SavedFiles = (String, Vec<RepoPath>, Rc<dyn Fn() -> Vec<usize>>);

/// More would not help anybody to choose.
const FEW: usize = 12;

/// The page of one problem.
#[derive(Clone)]
struct Page {
    body: gtk::Box,
    yes: gtk::Button,
    problem: Problem,
    make: Rc<RefCell<Option<Maker>>>,
    /// The field that has to be filled in, if there is one.
    first: Rc<RefCell<Option<gtk::Widget>>>,
}

impl Page {
    fn part(&self, title: &str, text: &str) {
        let b = ui::column(3);
        b.append(&ui::text(title, &["heading"]));
        b.append(&ui::text(text, &[]));
        self.body.append(&b);
    }

    /// What the fix does and leaves alone, and the button for it.
    fn offer(&self, will: &str, safe: &str, button: &str, make: impl Fn() -> Option<Job> + 'static) {
        self.part("What Perch will do", will);
        self.part("What stays as it is", safe);
        self.yes.set_label(button);
        self.yes.set_visible(true);
        self.make.replace(Some(Rc::new(make)));
        self.update();
    }

    fn update(&self) {
        update(&self.yes, &self.make);
    }

    /// Calls `update` whenever this changes. Holds on to nothing, because the
    /// page holds `w`.
    fn follow(&self, w: &impl IsA<glib::Object>, property: &str) {
        let (yes, make) = (self.yes.downgrade(), Rc::downgrade(&self.make));
        w.connect_notify_local(Some(property), move |_, _| {
            if let (Some(yes), Some(make)) = (yes.upgrade(), make.upgrade()) {
                update(&yes, &make);
            }
        });
    }
}

fn update(yes: &gtk::Button, make: &RefCell<Option<Maker>>) {
    let m = make.borrow().clone();
    yes.set_sensitive(m.is_some_and(|m| m().is_some()));
}

/// Rows of which one is chosen. Returns how to read which.
fn choices(p: &Page, title: &str, rows: &[(String, String)]) -> Rc<dyn Fn() -> usize> {
    let g = adw::PreferencesGroup::builder().title(title).build();
    let mut all: Vec<gtk::CheckButton> = Vec::new();
    for (title, detail) in rows {
        let c = gtk::CheckButton::builder().valign(gtk::Align::Center).build();
        c.set_group(all.first());
        let row =
            adw::ActionRow::builder().use_markup(false).title(title).subtitle(detail).activatable_widget(&c).build();
        row.set_title_lines(2);
        row.add_prefix(&c);
        ui::name(&c, title);
        p.follow(&c, "active");
        g.add(&row);
        all.push(c);
    }
    if let [one] = &all[..] {
        // Nothing to choose.
        one.set_visible(false);
    }
    if let Some(c) = all.first() {
        c.set_active(true);
    }
    p.body.append(&g);
    Rc::new(move || all.iter().position(|c| c.is_active()).unwrap_or(0))
}

/// Rows with a tick each. Returns how to read which are ticked.
fn ticks(p: &Page, g: &adw::PreferencesGroup, rows: &[(String, String, bool)]) -> Rc<dyn Fn() -> Vec<usize>> {
    let all: Vec<gtk::CheckButton> = rows
        .iter()
        .map(|(title, detail, on)| {
            let c = gtk::CheckButton::builder().valign(gtk::Align::Center).active(*on).build();
            ui::name(&c, title);
            let row = adw::ActionRow::builder()
                .use_markup(false)
                .title(title)
                .subtitle(detail)
                .activatable_widget(&c)
                .build();
            row.add_prefix(&c);
            p.follow(&c, "active");
            g.add(&row);
            c
        })
        .collect();
    Rc::new(move || all.iter().enumerate().filter(|(_, c)| c.is_active()).map(|(i, _)| i).collect())
}

/// "How many commits", with the names of those that it covers.
fn how_many(own: &[Commit], start: usize) -> adw::SpinRow {
    let row = adw::SpinRow::with_range(1.0, own.len() as f64, 1.0);
    row.set_title("How many commits, from the newest");
    row.set_use_markup(false);
    let names: Vec<String> = own.iter().map(|c| c.subject.clone()).collect();
    let say = move |r: &adw::SpinRow| {
        let n = r.value() as usize;
        let more = if n > 4 { format!("\nand {} more", n - 4) } else { String::new() };
        r.set_subtitle(&format!("{}{more}", names[..n.min(4)].join("\n")));
    };
    row.set_subtitle_lines(6);
    row.connect_value_notify(say.clone());
    row.set_value(start as f64);
    say(&row);
    row
}

/// A new branch with a name, or one that exists.
#[derive(Clone)]
struct Where {
    combo: adw::ComboRow,
    name: adw::EntryRow,
    list: Rc<Vec<Branch>>,
    can_be_new: bool,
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
}

impl Where {
    fn new(p: &Page, g: &adw::PreferencesGroup, list: Vec<Branch>, can_be_new: bool, prefer: Option<&str>) -> Self {
        let first = can_be_new.then_some("A new branch");
        let names: Vec<&str> = first.into_iter().chain(list.iter().map(|b| b.name.as_str())).collect();
        let combo = adw::ComboRow::builder().title("To").model(&gtk::StringList::new(&names)).build();
        if let Some(at) = prefer.and_then(|n| names.iter().position(|x| *x == n)) {
            combo.set_selected(at as u32);
        }
        let name = dialogs::entry("Name of the new branch", "");
        if names.len() > 1 || !can_be_new {
            g.add(&combo);
        }
        if can_be_new {
            g.add(&name);
            p.first.replace(Some(name.clone().upcast()));
        }
        let n = name.clone();
        combo.connect_selected_notify(move |c| n.set_visible(c.selected() == 0));
        p.follow(&combo, "selected");
        p.follow(&name, "text");
        Self { combo, name, list: Rc::new(list), can_be_new }
    }

    fn get(&self) -> Option<Chosen> {
        let at = self.combo.selected() as usize;
        if self.can_be_new && at == 0 {
            let name = perch_core::branch::tidy_branch_name(&self.name.text());
            return (!name.is_empty()).then_some(Chosen::New(name));
        }
        self.list.get(at - usize::from(self.can_be_new)).cloned().map(Chosen::Existing)
    }
}

fn when(p: &Point) -> String {
    ui::ago((p.meta.created / 1000) as i64)
}

impl App {
    pub async fn oh_no(self: Rc<Self>, moving: Option<usize>) {
        let Some(s) = self.session() else { return };
        if self.is_busy() {
            return self.toast("Wait until this is done, or cancel it first");
        }
        let nav = adw::NavigationView::new();
        let waiting =
            gtk::Spinner::builder().spinning(true).halign(gtk::Align::Center).valign(gtk::Align::Center).build();
        waiting.set_size_request(32, 32);
        ui::name(&waiting, "Looking at your repo");
        nav.add(&page("What went wrong?", waiting.upcast_ref(), None));
        let d = adw::Dialog::builder()
            .title("What went wrong?")
            .content_width(560)
            .content_height(640)
            .width_request(340)
            .height_request(300)
            .child(&nav)
            .build();
        let stop = Cancel::new();
        let c = stop.clone();
        d.connect_closed(move |_| c.cancel());
        d.present(Some(&self.window));
        let (repo, rejected) = (s.repo.clone(), s.push_refused.get());
        let r = ui::blocking(move || {
            let look = repo.look_for_trouble(rejected, &stop)?;
            Ok((look, repo.branches()?))
        })
        .await;
        let (look, branches) = match r {
            Ok(r) => r,
            Err(e) => {
                d.force_close();
                return dialogs::show_error(&self, &e).await;
            }
        };
        let look = Rc::new(look);
        let branches: Rc<Vec<Branch>> = Rc::new(branches.into_iter().filter(|b| b.remote.is_none()).collect());
        let list = ui::column(18);
        list.add_css_class("oh-no");
        self.offer_last_undo(&list, &d, &s);
        let (likely, rest): (Vec<_>, Vec<_>) = look.findings.iter().partition(|f| f.fit == Fit::Likely);
        let mut first: Option<adw::ActionRow> = None;
        for (title, found) in [("This fits what Perch sees here", likely), ("Something else", rest)] {
            if found.is_empty() {
                continue;
            }
            let g = adw::PreferencesGroup::builder().title(title).build();
            for f in found {
                let row =
                    adw::ActionRow::builder().use_markup(false).title(f.trouble.title()).activatable(true).build();
                if f.fit == Fit::Likely {
                    row.set_subtitle(&f.what);
                }
                row.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
                let (app, look, branches, f) = (Rc::downgrade(&self), look.clone(), branches.clone(), f.clone());
                let (nav, d, s) = (nav.downgrade(), d.downgrade(), Rc::downgrade(&s));
                row.connect_activated(move |_| {
                    if let (Some(app), Some(nav), Some(d), Some(s)) =
                        (app.upgrade(), nav.upgrade(), d.upgrade(), s.upgrade())
                    {
                        app.explain(&nav, &d, &s, &look, &branches, &f, 0);
                    }
                });
                g.add(&row);
                first.get_or_insert(row);
            }
            list.append(&g);
        }
        nav.replace(&[page("What went wrong?", &scrolled(&list), None)]);
        if let Some(n) = moving
            && let Some(f) = look.findings.iter().find(|f| f.trouble == Trouble::WrongBranch)
        {
            self.explain(&nav, &d, &s, &look, &branches, f, n);
        }
        // Enter opens the best guess. The page is in place a moment later.
        glib::idle_add_local_once(move || {
            if let Some(row) = first {
                row.grab_focus();
            }
        });
    }

    /// The message with "Undo" is gone after a while. This stays longer.
    fn offer_last_undo(self: &Rc<Self>, list: &gtk::Box, d: &adw::Dialog, s: &Rc<Session>) {
        let last = self.last_fix.borrow();
        let Some(l) = last.as_ref().filter(|l| l.session.upgrade().is_some_and(|x| Rc::ptr_eq(&x, s))) else { return };
        let b = gtk::Button::builder().label("Undo").valign(gtk::Align::Center).build();
        let row = adw::ActionRow::builder().use_markup(false).title("Your last fix").subtitle(&l.done).build();
        row.add_suffix(&b);
        let g = dialogs::group(&[row.upcast_ref()]);
        let (app, d) = (Rc::downgrade(self), d.downgrade());
        b.connect_clicked(move |_| {
            if let Some(d) = d.upgrade() {
                d.force_close();
            }
            if let Some(app) = app.upgrade() {
                ui::spawn(app.undo_last_fix());
            }
        });
        list.append(&g);
    }

    async fn undo_last_fix(self: Rc<Self>) {
        let undo = match (&*self.last_fix.borrow(), self.session()) {
            (Some(l), Some(s)) if l.session.upgrade().is_some_and(|x| Rc::ptr_eq(&x, &s)) => l.undo.clone(),
            _ => return,
        };
        match self.act("Going back", move |r, cache, cancel, _| r.undo_fix(&undo, cache, cancel)).await {
            Ok(()) => {
                if let Some(l) = self.last_fix.take() {
                    self.changes.take_message_back(&l.message);
                }
                self.toast("Everything is as it was before the fix");
            }
            Err(e) => dialogs::show_error(&self, &e).await,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn explain(
        self: &Rc<Self>,
        nav: &adw::NavigationView,
        d: &adw::Dialog,
        s: &Rc<Session>,
        look: &Rc<Look>,
        branches: &Rc<Vec<Branch>>,
        f: &Finding,
        moving: usize,
    ) {
        let body = ui::column(18);
        body.add_css_class("oh-no");
        let yes = gtk::Button::builder()
            .css_classes(["suggested-action", "pill"])
            .halign(gtk::Align::Center)
            .visible(false)
            .build();
        let p = Page { body, yes, problem: Problem::new(), make: Rc::default(), first: Rc::default() };
        p.part(if f.fit == Fit::No { "Perch does nothing here" } else { "What happened" }, &f.what);
        if f.fit != Fit::No {
            self.fill(&p, s, look, branches, f.trouble, moving);
        }
        p.body.append(p.problem.root());
        p.body.append(&p.yes);
        // The page holds the button, so the button must not hold the page.
        let make = Rc::downgrade(&p.make);
        let (app, dialog, problem, trouble) = (Rc::downgrade(self), d.downgrade(), p.problem.clone(), f.trouble);
        let m = make.clone();
        p.yes.connect_clicked(move |b| {
            let maker = m.upgrade().and_then(|m| m.borrow().clone());
            let (Some(app), Some(d), Some(job)) = (app.upgrade(), dialog.upgrade(), maker.and_then(|m| m())) else {
                return;
            };
            b.set_sensitive(false);
            let (b, problem) = (b.clone(), problem.clone());
            ui::spawn(async move { app.fix(&d, &b, &problem, trouble, job).await });
        });
        let m = make.clone();
        d.connect_closed(move |_| {
            if let Some(m) = m.upgrade() {
                m.take();
            }
        });
        let pg =
            page(f.trouble.title(), &scrolled(&p.body), Some(p.first.take().as_ref().unwrap_or(p.yes.upcast_ref())));
        // Lives as long as the page is open.
        let keep = p.make.clone();
        pg.connect_hidden(move |_| drop(keep.take()));
        nav.push(&pg);
    }

    async fn fix(self: Rc<Self>, d: &adw::Dialog, yes: &gtk::Button, problem: &Problem, trouble: Trouble, job: Job) {
        problem.say("");
        let r = self.act("Fixing it", job).await;
        let mut f = match r {
            Ok(f) => f,
            Err(mut e) => {
                yes.set_sensitive(true);
                if e.kind == Kind::IdentityMissing {
                    dialogs::identity(&self).await;
                } else if e.kind != Kind::Cancelled {
                    // Git checks this before it touches anything.
                    if e.kind == Kind::WouldOverwrite {
                        e.message.push_str(" Nothing was changed.");
                    }
                    problem.error(&e);
                }
                return;
            }
        };
        d.force_close();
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
        let app = Rc::downgrade(&self);
        self.toast_action(&f.done, "Undo", move || {
            if let Some(app) = app.upgrade() {
                ui::spawn(app.undo_last_fix());
            }
        });
    }

    /// The questions and the promise of one fix.
    fn fill(
        self: &Rc<Self>,
        p: &Page,
        s: &Rc<Session>,
        look: &Rc<Look>,
        branches: &Rc<Vec<Branch>>,
        t: Trouble,
        moving: usize,
    ) {
        const FILES: &str = "Your files, also those that are not committed yet.";
        let group = adw::PreferencesGroup::new();
        let l = look.clone();
        match t {
            Trouble::WrongBranch => {
                // Without a server Perch cannot know which ones are new.
                let row = how_many(&look.own, if moving > 0 { moving } else if look.sent.is_empty() { 1 } else { look.own.len() });
                p.follow(&row, "value");
                group.add(&row);
                let free = branches.iter().filter(|b| !b.current && !b.elsewhere && !b.name.starts_with('-'));
                let to = Where::new(p, &group, free.cloned().collect(), true, None);
                p.body.append(&group);
                let here = look.status.branch().unwrap_or("").to_owned();
                p.offer(
                    &format!("The commits move to the branch you choose, and you switch to it. \u{201c}{here}\u{201d} goes back to how it was before them."),
                    &format!("{FILES} They come along. The server does not notice anything. If the commits do not fit there, nothing happens."),
                    "Move the commits",
                    move || {
                        let (n, to) = (row.value() as usize, to.get()?);
                        Some(Box::new(move |r, cache, cancel, _| r.move_commits(n, &to.target(), cache, cancel)))
                    },
                );
            }
            Trouble::LastCommit => {
                let Some(c) = look.last.clone() else { return };
                let old = if c.body.is_empty() { c.subject.clone() } else { format!("{}\n\n{}", c.subject, c.body) };
                let (fields, summary, read) = message_fields("Message", &old);
                p.follow(&summary, "text");
                p.body.append(&fields);
                let files: Vec<_> = look
                    .status
                    .files
                    .iter()
                    .filter(|f| f.unsupported.is_none() && !matches!(f.change, Change::Conflicted(_) | Change::Submodule))
                    .cloned()
                    .collect();
                group.set_title("Files to add");
                let rows: Vec<_> = files.iter().take(FEW).map(|f| (f.path.to_string(), String::new(), false)).collect();
                let picked = ticks(p, &group, &rows);
                if files.len() > FEW {
                    group.set_description(Some("These are only the first ones. For others, or for single lines, use \u{201c}Change the last commit\u{201d} below the commit message."));
                }
                group.set_visible(!files.is_empty());
                p.body.append(&group);
                p.offer(
                    "The last commit is replaced by a better one. Git calls this amend.",
                    "All other commits and files. The commit was not pushed, so nobody else notices.",
                    "Change the commit",
                    move || {
                        let text = read();
                        let some: Vec<_> = picked().into_iter().map(|i| files[i].clone()).collect();
                        if text.lines().next().is_none_or(|l| l.trim().is_empty()) {
                            return None;
                        }
                        Some(Box::new(move |r, cache, cancel, on_line| {
                            let picks: Vec<Pick<'_>> = some.iter().map(|file| Pick { file, lines: None }).collect();
                            r.change_last(&picks, &text, cache, cancel, on_line)
                        }))
                    },
                );
            }
            Trouble::BackToChanges => {
                let row = how_many(&look.own, 1);
                p.follow(&row, "value");
                group.add(&row);
                p.body.append(&group);
                p.offer(
                    "The commits go away, and what they changed shows up under \u{201c}Changes\u{201d} again. You can then commit it in another way.",
                    "Not one file changes. Older commits stay.",
                    "Take them back",
                    move || {
                        let n = row.value() as usize;
                        Some(Box::new(move |r, cache, cancel, _| r.take_back(n, cache, cancel)))
                    },
                );
            }
            Trouble::LostWork => self.fill_lost_work(p, s, look),
            Trouble::DeletedBranch => {
                let rows: Vec<_> = look
                    .gone
                    .iter()
                    .take(FEW)
                    .map(|g| {
                        let how = if g.kept.is_some() { "Deleted" } else { "Deleted outside of Perch, last used" };
                        (g.name.clone(), format!("{how} {}. Newest commit: {}", ui::ago(g.when), g.subject))
                    })
                    .collect();
                let which = choices(p, "Which one?", &rows);
                p.offer(
                    "The branch comes back with all its commits. You stay on the branch where you are now.",
                    "Everything else.",
                    "Bring it back",
                    move || {
                        let g = l.gone.get(which())?.clone();
                        Some(Box::new(move |r, _, _, _| r.bring_back_gone(&g)))
                    },
                );
            }
            Trouble::PushRejected => p.offer(
                "Perch gets the commits from the server and combines them with yours. After that you can push. If both changed the same lines, you choose what to keep.",
                &format!("{FILES} Nothing is sent yet, and nobody\u{2019}s commits are replaced."),
                "Get them and combine",
                || Some(Box::new(|r, cache, cancel, on_line| r.combine_with_server(cache, cancel, on_line))),
            ),
            Trouble::Stuck => {
                let name = match look.status.operation {
                    Some(Operation::Rebase) => "rebase",
                    Some(Operation::CherryPick) => "copying",
                    Some(Operation::Revert) => "revert",
                    _ => "merge",
                };
                let undo = if look.stop_can_be_undone { "" } else { " This one cannot be started again with Undo, because it has several steps. The files are still saved." };
                p.offer(
                    &format!("Perch stops the {name}. Your branch and files go back to how they were before it. What you have settled so far is saved as a recovery point.{undo}"),
                    "All commits, on both sides. To finish it instead, close this window and settle the files under \u{201c}Changes\u{201d}.",
                    &format!("Stop the {name}"),
                    || Some(Box::new(|r, cache, cancel, _| r.get_unstuck(cache, cancel))),
                );
            }
            Trouble::Detached => {
                let new = look.loose > 0;
                let list = if new { Vec::new() } else { branches.iter().filter(|b| !b.elsewhere).cloned().collect() };
                let to = Where::new(p, &group, list, new, look.came_from.as_deref());
                p.body.append(&group);
                let (will, button) = if new {
                    ("Your commits get a branch of their own, and you are on it.", "Make the branch")
                } else {
                    ("You switch to the branch you choose.", "Go to the branch")
                };
                p.offer(will, &format!("{FILES} They come along."), button, move || {
                    let to = to.get()?;
                    Some(Box::new(move |r, cache, cancel, on_line| r.leave_detached(&to.target(), cache, cancel, on_line)))
                });
            }
            Trouble::NotForGit => {
                let list = &look.unsent_unwanted;
                group.set_title("Take out");
                let rows: Vec<_> = list.iter().map(|u| (u.path.to_string(), u.why.clone(), true)).collect();
                let picked = ticks(p, &group, &rows);
                let ignore = adw::SwitchRow::builder()
                    .title("Ignore new files among them from now on")
                    .subtitle("Adds them to .gitignore")
                    .active(list.iter().all(|u| u.whole))
                    .build();
                group.add(&ignore);
                p.body.append(&group);
                let line = if list.iter().any(|u| !u.whole) {
                    " Then remove the password from the file before you commit it again."
                } else {
                    ""
                };
                p.offer(
                    &format!("Your commits are made again without these files, as if they had never been in there. The files show up as changes.{line}"),
                    "The files in your folder, and all other files in the commits. The old commits stay on this computer as a recovery point and are never sent.",
                    "Take them out",
                    move || {
                        let paths: Vec<RepoPath> =
                            picked().into_iter().map(|i| l.unsent_unwanted[i].path.clone()).collect();
                        let ignore = ignore.is_active();
                        (!paths.is_empty())
                            .then(|| Box::new(move |r: &Repo, cache: &IdCache, cancel: &Cancel, _: OnLine<'_>| r.take_out(&paths, ignore, cache, cancel)) as Job)
                    },
                );
            }
            Trouble::SentSecret => {
                p.part(
                    "First: change it at the service",
                    "Make a new password or key where you got it, and switch the old one off there. Deleting it from git is not enough. Others may have copied it already, and it stays in the old commits.",
                );
                let paths: Vec<RepoPath> =
                    look.sent_unwanted.iter().filter(|u| u.whole && u.still_there).map(|u| u.path.clone()).collect();
                if paths.is_empty() {
                    p.part(
                        "Then",
                        "Take the old one out of the file and make a normal commit. Keep the new one in a file that git ignores. Perch does not change commits that are on the server.",
                    );
                    return;
                }
                let names: Vec<String> = paths.iter().map(|x| format!("\u{201c}{x}\u{201d}")).collect();
                p.offer(
                    &format!("After that, Perch can make a commit that takes {} out of git and adds it to .gitignore, so that the new one does not get in.", names.join(", ")),
                    "The file in your folder. The old commits stay as they are, on the server too. If others work on this repo, the file goes away in their folders when they pull.",
                    "I changed it. Stop tracking the file",
                    move || {
                        let paths = paths.clone();
                        Some(Box::new(move |r, cache, cancel, on_line| r.stop_tracking(&paths, cache, cancel, on_line)))
                    },
                );
            }
            Trouble::SentMistake => {
                let rows: Vec<_> = look
                    .sent
                    .iter()
                    .take(FEW)
                    .map(|c| (c.subject.clone(), format!("{} \u{b7} {}", c.author, ui::ago(c.when))))
                    .collect();
                let which = choices(p, "Which one?", &rows);
                p.offer(
                    "Perch makes a new commit that does the opposite (a revert). When you push it, the server is fine again too.",
                    "The old commit stays in the history. Nobody gets into trouble when they pull.",
                    "Make the commit",
                    move || {
                        let c = l.sent.get(which())?.clone();
                        Some(Box::new(move |r, cache, cancel, on_line| r.revert_sent(&c, cache, cancel, on_line)))
                    },
                );
            }
        }
    }

    fn fill_lost_work(self: &Rc<Self>, p: &Page, s: &Rc<Session>, look: &Rc<Look>) {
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
            rows.push(("Files that are missing in the folder".to_owned(), format!("{}{more}", names.join(", "))));
            sources.push(Source::Missing);
        }
        for c in look.lost.iter().take(4) {
            rows.push((
                format!("Commit \u{201c}{}\u{201d}", c.subject),
                format!("On no branch any more, made {}", ui::ago(c.when)),
            ));
            sources.push(Source::Commit(c.clone()));
        }
        for x in look.points.iter().take(FEW) {
            rows.push((x.title.clone(), format!("Saved by Perch {}", when(x))));
            sources.push(Source::Point(Box::new(x.clone())));
        }
        // What fits best comes first and is chosen.
        let fresh = look.points.first().map_or(0, |p| (p.meta.created / 1000) as i64);
        if look.deleted.is_empty() && look.lost.first().is_some_and(|c| c.when < fresh) {
            let n = look.lost.len().min(4);
            rows.rotate_left(n);
            sources.rotate_left(n);
        }
        let which = choices(p, "What do you want back?", &rows);
        let hold = ui::column(0);
        p.body.append(&hold);
        let name = dialogs::entry("Name of the branch for the commit", "found-again");
        p.follow(&name, "text");
        let files: Rc<RefCell<Option<SavedFiles>>> = Rc::default();
        let sources = Rc::new(sources);
        let fill = {
            let (app, s, p, hold, files, name) =
                (Rc::downgrade(self), Rc::downgrade(s), p.clone(), hold.clone(), files.clone(), name.clone());
            let (sources, which) = (sources.clone(), which.clone());
            let shown = std::cell::Cell::new(usize::MAX);
            move || {
                let at = which();
                if shown.replace(at) == at {
                    return;
                }
                while let Some(c) = hold.first_child() {
                    hold.remove(&c);
                }
                files.replace(None);
                match &sources[at] {
                    Source::Missing => {}
                    Source::Commit(_) => {
                        if let Some(old) =
                            name.ancestor(adw::PreferencesGroup::static_type()).and_downcast::<adw::PreferencesGroup>()
                        {
                            old.remove(&name);
                        }
                        hold.append(&dialogs::group(&[name.upcast_ref()]));
                    }
                    Source::Point(point) => {
                        let (Some(_), Some(s)) = (app.upgrade(), s.upgrade()) else { return };
                        let (repo, cache, point) = (s.repo.clone(), s.cache.clone(), point.clone());
                        let (p, hold, files) = (p.clone(), hold.clone(), files.clone());
                        let (sources, which) = (sources.clone(), which.clone());
                        ui::spawn(async move {
                            let pt = point.clone();
                            let r = ui::blocking(move || repo.differs_from(&pt, &cache, &Cancel::new())).await;
                            let same = matches!(&sources[which()], Source::Point(x) if x.reference == point.reference);
                            match r {
                                _ if !same => {}
                                Err(e) => p.problem.error(&e),
                                Ok(list) => {
                                    let g = adw::PreferencesGroup::builder().title("Files").build();
                                    if list.is_empty() {
                                        g.set_description(Some("Your files are the same as then. Nothing is missing."));
                                    }
                                    // All of them are listed, so that nothing comes back unseen.
                                    let rows: Vec<_> = list
                                        .iter()
                                        .take(200)
                                        .map(|(path, newer)| {
                                            let note =
                                                if *newer { "Has newer changes, which this would replace" } else { "" };
                                            (path.to_string(), note.to_owned(), !newer)
                                        })
                                        .collect();
                                    let ticked = ticks(&p, &g, &rows);
                                    hold.append(&g);
                                    let paths = list.into_iter().take(200).map(|(p, _)| p).collect();
                                    files.replace(Some((point.reference, paths, ticked)));
                                    p.update();
                                }
                            }
                        });
                    }
                }
            }
        };
        fill();
        let look = look.clone();
        p.offer(
            "The files you choose come back into your folder. A commit comes back on a new branch.",
            "All other files, and your current branch.",
            "Bring it back",
            move || {
                fill();
                match sources.get(which())? {
                    Source::Missing => {
                        let list = look.deleted.clone();
                        Some(Box::new(move |r, cache, cancel, _| r.bring_back_files(&list, cache, cancel)))
                    }
                    Source::Commit(c) => {
                        let (id, name) = (c.id.clone(), perch_core::branch::tidy_branch_name(&name.text()));
                        (!name.is_empty()).then(|| {
                            Box::new(move |r: &Repo, _: &IdCache, _: &Cancel, _: OnLine<'_>| {
                                r.bring_back_commit(&id, &name)
                            }) as Job
                        })
                    }
                    Source::Point(point) => {
                        let files = files.borrow();
                        let (from, paths, ticked) = files.as_ref()?;
                        if *from != point.reference {
                            return None;
                        }
                        let some: Vec<RepoPath> = ticked().into_iter().map(|i| paths[i].clone()).collect();
                        let point = point.clone();
                        (!some.is_empty()).then(|| {
                            Box::new(move |r: &Repo, cache: &IdCache, cancel: &Cancel, _: OnLine<'_>| {
                                r.bring_back_saved(&point, &some, cache, cancel)
                            }) as Job
                        })
                    }
                }
            },
        );
    }
}

pub fn scrolled(body: &gtk::Box) -> gtk::Widget {
    let clamp = adw::Clamp::builder().maximum_size(560).child(body).build();
    gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .child(&clamp)
        .vexpand(true)
        .build()
        .upcast()
}

pub fn page(title: &str, body: &gtk::Widget, start: Option<&gtk::Widget>) -> adw::NavigationPage {
    let view = adw::ToolbarView::new();
    view.add_top_bar(&adw::HeaderBar::new());
    view.set_content(Some(body));
    let p = adw::NavigationPage::new(&view, title);
    if let Some(b) = start {
        let b = b.downgrade();
        p.connect_shown(move |_| {
            let Some(b) = b.upgrade().filter(|b| b.is_visible() && b.is_sensitive()) else { return };
            // On a long page this would scroll the explanation away.
            let scroll = b.ancestor(gtk::ScrolledWindow::static_type()).and_downcast::<gtk::ScrolledWindow>();
            if scroll.map(|s| s.vadjustment()).is_none_or(|a| a.upper() <= a.page_size()) {
                b.grab_focus();
            }
        });
    }
    p
}
