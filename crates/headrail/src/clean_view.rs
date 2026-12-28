//! Cleaning up commits in History: drag to reorder, drop one onto another to
//! combine them, change a message, split one into two.

use crate::changes::Lines;
use crate::dialogs::{self, Form};
use crate::diff_pane::DiffPane;
use crate::diff_view::Purpose;
use crate::file_list::{FileList, FileRow, Tick};
use crate::ui;
use crate::window::App;
use adw::prelude::*;
use gtk::{gdk, glib};
use headrail_core::diff::{LARGE, LineKind};
use headrail_core::history::{Commit, CommitFile, FileKind};
use headrail_core::rewrite::{Group, Part, Rewritten, credits};
use headrail_core::{Cancel, Error, Kind, RepoPath, Result};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

/// Where a commit lands. The list shows the newest one on top.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Place {
    Above,
    Into,
    Below,
}

impl Place {
    fn class(self) -> &'static str {
        match self {
            Self::Above => "drop-above",
            Self::Into => "drop-into",
            Self::Below => "drop-below",
        }
    }
}

/// A type of its own, so that nothing but another commit takes it. A search
/// field would put text in.
#[derive(Clone, Debug, glib::Boxed)]
#[boxed_type(name = "HeadrailDraggedCommit")]
struct Dragged(String);

/// The new order after moving `from` to stand at `to`, oldest first, from the
/// first commit that changes. `None` if nothing moves.
fn moved(own: &[String], from: usize, to: usize) -> Option<Vec<Group>> {
    if from >= own.len() || to > own.len() || to == from || to == from + 1 {
        return None;
    }
    let mut v = own.to_vec();
    let c = v.remove(from);
    v.insert(if to > from { to - 1 } else { to }, c);
    let last = from.max(to.saturating_sub(1));
    Some(v[..=last].iter().rev().map(|c| Group::same(c)).collect())
}

/// `from` and `to` become one commit where `to` was.
fn combined(own: &[String], from: usize, to: usize, message: &str) -> Option<Vec<Group>> {
    if from == to || from.max(to) >= own.len() {
        return None;
    }
    let mut v: Vec<Group> = own[..=from.max(to)].iter().map(|c| Group::same(c)).collect();
    let (older, newer) = (from.max(to), from.min(to));
    v[to] = Group { commits: vec![own[older].clone(), own[newer].clone()], message: Some(message.to_owned()) };
    v.remove(from);
    v.reverse();
    Some(v)
}

fn whole_message(c: &Commit) -> String {
    if c.body.is_empty() { c.subject.clone() } else { format!("{}\n\n{}", c.subject, c.body) }
}

/// A summary and more text below it. Returns the widget and how to read it.
pub fn message_fields(
    title: &str,
    message: &str,
) -> (adw::PreferencesGroup, adw::EntryRow, impl Fn() -> String + use<>) {
    let (one, more) = message.split_once('\n').unwrap_or((message, ""));
    let summary = dialogs::entry(title, one.trim());
    let text =
        gtk::TextView::builder().wrap_mode(gtk::WrapMode::WordChar).accepts_tab(false).css_classes(["message"]).build();
    text.buffer().set_text(more.trim());
    ui::name(&text, "More details, optional");
    let scroll = gtk::ScrolledWindow::builder()
        .child(&text)
        .min_content_height(80)
        .max_content_height(180)
        .propagate_natural_height(true)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .build();
    let hint = ui::label("More details (optional)", &["dim-label"]);
    hint.set_can_target(false);
    hint.set_halign(gtk::Align::Start);
    hint.set_valign(gtk::Align::Start);
    hint.set_margin_start(14);
    hint.set_margin_top(10);
    hint.set_visible(more.trim().is_empty());
    let h = hint.clone();
    text.buffer().connect_changed(move |b| h.set_visible(b.char_count() == 0));
    let framed = gtk::Overlay::builder().child(&scroll).css_classes(["message-frame", "details-card"]).build();
    framed.add_overlay(&hint);
    let g = dialogs::group(&[summary.upcast_ref()]);
    framed.set_margin_top(9);
    g.add(&framed);
    let s = summary.clone();
    let read = move || {
        let b = text.buffer();
        let more = b.text(&b.start_iter(), &b.end_iter(), false);
        let more = more.trim();
        if more.is_empty() { s.text().trim().to_owned() } else { format!("{}\n\n{more}", s.text().trim()) }
    };
    (g, summary, read)
}

impl App {
    /// Drag and drop for one row. `id` says which commit it shows now.
    pub fn connect_commit_row(self: &Rc<Self>, row: &gtk::Box, id: impl Fn() -> Option<String> + Clone + 'static) {
        let drag = gtk::DragSource::builder().actions(gdk::DragAction::MOVE).build();
        let get = id.clone();
        drag.connect_prepare(glib::clone!(
            #[weak(rename_to = app)]
            self,
            #[upgrade_or]
            None,
            move |_, _, _| {
                let id = get()?;
                if !app.history.own.borrow().contains(&id) {
                    app.say_why_not(id);
                    return None;
                }
                Some(gdk::ContentProvider::for_value(&Dragged(id).to_value()))
            }
        ));
        let name = id.clone();
        // A small label beside the pointer, so that it never hides the target.
        drag.connect_drag_begin(glib::clone!(
            #[weak(rename_to = app)]
            self,
            move |_, d| {
                let Some(subject) = name().and_then(|id| app.history.subject(&id)) else { return };
                let chip = ui::label(&subject, &["drag-chip"]);
                chip.set_ellipsize(gtk::pango::EllipsizeMode::End);
                chip.set_max_width_chars(36);
                if let Ok(icon) = gtk::DragIcon::for_drag(d).downcast::<gtk::DragIcon>() {
                    icon.set_child(Some(&chip));
                }
                d.set_hotspot(-14, -6);
            }
        ));
        row.add_controller(drag);
        let app = Rc::downgrade(self);
        self.connect_drop_place(row, move |y| {
            let (p, at) = app.upgrade()?.place_at(&id()?, y)?;
            Some((p, p, at))
        });
    }

    /// The line above a group of commits, for a drop above the first one or below the last.
    /// `before` says how many commits come before the group.
    pub fn connect_commit_heading(self: &Rc<Self>, line: &gtk::Box, before: impl Fn() -> usize + Clone + 'static) {
        let app = Rc::downgrade(self);
        self.connect_drop_place(line, move |_| {
            let own = app.upgrade()?.history.own.borrow().len();
            match before() {
                _ if own == 0 => None,
                0 => Some((Place::Below, Place::Above, 0)),
                n => (n == own).then_some((Place::Above, Place::Above, n)),
            }
        });
    }

    /// `place` says for a height between 0 and 1 where the line shows, and what a drop does.
    fn connect_drop_place(
        self: &Rc<Self>,
        row: &gtk::Box,
        place: impl Fn(f64) -> Option<(Place, Place, usize)> + Clone + 'static,
    ) {
        let drop = gtk::DropTarget::new(Dragged::static_type(), gdk::DragAction::MOVE);
        let clear = |row: &gtk::Box| {
            for p in [Place::Above, Place::Into, Place::Below] {
                row.remove_css_class(p.class());
            }
        };
        let get = place.clone();
        drop.connect_motion(glib::clone!(
            #[weak]
            row,
            #[upgrade_or]
            gdk::DragAction::empty(),
            move |_, _, y| {
                clear(&row);
                match get(y / f64::from(row.height().max(1))) {
                    Some((line, ..)) => {
                        row.add_css_class(line.class());
                        gdk::DragAction::MOVE
                    }
                    None => gdk::DragAction::empty(),
                }
            }
        ));
        drop.connect_leave(glib::clone!(
            #[weak]
            row,
            move |_| clear(&row)
        ));
        drop.connect_drop(glib::clone!(
            #[weak(rename_to = app)]
            self,
            #[weak]
            row,
            #[upgrade_or]
            false,
            move |_, v, _, y| {
                clear(&row);
                let own = app.history.own.borrow().clone();
                let from = v.get::<Dragged>().ok().and_then(|c| own.iter().position(|o| *o == c.0));
                let to = place(y / f64::from(row.height().max(1)));
                let (Some(from), Some((_, place, at))) = (from, to) else { return false };
                let app = app.clone();
                ui::spawn(async move {
                    match place {
                        Place::Into => app.combine(from, at).await,
                        Place::Above => app.move_commit(from, at).await,
                        Place::Below => app.move_commit(from, at + 1).await,
                    }
                });
                true
            }
        ));
        row.add_controller(drop);
    }

    /// What dropping at this height of a row means. The first commit that may
    /// not change still has a place above it.
    fn place_at(&self, id: &str, height: f64) -> Option<(Place, usize)> {
        let h = &self.history;
        let own = h.own.borrow();
        if let Some(i) = own.iter().position(|o| o == id) {
            let p = match height {
                h if h < 0.27 => Place::Above,
                h if h > 0.73 => Place::Below,
                _ => Place::Into,
            };
            return Some((p, i));
        }
        (!own.is_empty() && h.is_own_base(id)).then_some((Place::Above, own.len()))
    }

    /// Tells why a commit has to stay as it is.
    fn say_why_not(self: &Rc<Self>, id: String) {
        let Some(s) = self.session() else { return };
        let app = self.clone();
        ui::spawn(async move {
            let repo = s.repo.clone();
            if let Err(e) = ui::blocking(move || repo.check_clean_up(&id, &Cancel::new())).await {
                app.toast(&e.message);
            }
        });
    }

    /// The chosen commit and its place among those that may change. Says why
    /// if it may not.
    async fn own_place(self: &Rc<Self>) -> Option<(Commit, usize)> {
        let Some(c) = self.picked() else {
            self.show_view("history");
            self.toast("Choose a commit first");
            return None;
        };
        let s = self.session()?;
        let (repo, id) = (s.repo.clone(), c.id.clone());
        let r = ui::blocking(move || {
            repo.check_clean_up(&id, &Cancel::new())?;
            repo.own_commits(&Cancel::new())
        })
        .await;
        match r {
            Ok(list) => {
                let own: Vec<String> = list.into_iter().map(|c| c.id).collect();
                let at = own.iter().position(|o| *o == c.id);
                self.history.own.replace(own);
                at.map(|at| (c, at))
            }
            Err(e) => {
                dialogs::show_error(self, &e).await;
                None
            }
        }
    }

    async fn rewrite(
        self: &Rc<Self>,
        title: &str,
        done: &str,
        job: impl FnOnce(&headrail_core::Repo, &headrail_core::snapshot::IdCache, &Cancel) -> Result<Rewritten>
        + Send
        + 'static,
    ) -> bool {
        match self.act(title, move |r, cache, cancel, _| job(r, cache, cancel)).await {
            Ok(r) => {
                self.history.choose_next(&r.commit);
                self.refresh();
                let app = Rc::downgrade(self);
                self.toast_action(done, "Undo", move || {
                    let (Some(app), r) = (app.upgrade(), r.clone()) else { return };
                    ui::spawn(async move {
                        match app.act("Going back", move |repo, _, _, _| repo.undo_rewrite(&r)).await {
                            Ok(()) => app.toast("Your commits are as they were before"),
                            Err(e) => dialogs::show_error(&app, &e).await,
                        }
                    });
                });
                true
            }
            Err(e) if e.kind == Kind::Cancelled => false,
            Err(e) if e.kind == Kind::IdentityMissing => {
                if dialogs::identity(self).await {
                    self.toast("Saved. Now try again.");
                }
                false
            }
            Err(e) => {
                dialogs::show_error(self, &e).await;
                false
            }
        }
    }

    async fn move_commit(self: Rc<Self>, from: usize, to: usize) {
        let own = self.history.own.borrow().clone();
        let Some(order) = moved(&own, from, to) else { return };
        let focus = own[from].clone();
        self.rewrite("Moving the commit", "Commit moved. Your files are the same.", move |r, cache, cancel| {
            r.arrange(&order, &focus, cache, cancel)
        })
        .await;
    }

    /// By keyboard: one step up (newer) or down (older).
    pub async fn step_commit(self: Rc<Self>, up: bool) {
        let Some((_, at)) = self.own_place().await else { return };
        let n = self.history.own.borrow().len();
        if up && at == 0 {
            return self.toast("This is the newest commit already");
        }
        if !up && at + 1 == n {
            return self.toast("It cannot go further down. Older commits are on the server or stay as they are.");
        }
        self.move_commit(at, if up { at - 1 } else { at + 2 }).await;
    }

    pub async fn combine_with_older(self: Rc<Self>) {
        let Some((_, at)) = self.own_place().await else { return };
        if at + 1 == self.history.own.borrow().len() {
            return self.toast("There is no older commit that may change. They are on the server or stay as they are.");
        }
        self.combine(at, at + 1).await;
    }

    async fn combine(self: Rc<Self>, from: usize, to: usize) {
        if from == to {
            return;
        }
        let Some(s) = self.session() else { return };
        let own = self.history.own.borrow().clone();
        let (Some(a), Some(b)) = (own.get(from.max(to)).cloned(), own.get(from.min(to)).cloned()) else { return };
        let (repo, ids) = (s.repo.clone(), [a, b]);
        let pair = ui::blocking(move || {
            let one = |id: &str| Ok(repo.log(id, 0, 1, &Cancel::new())?.pop());
            Ok(one(&ids[0])?.zip(one(&ids[1])?))
        })
        .await;
        let (older, newer) = match pair {
            Ok(Some(p)) => p,
            Ok(None) => return,
            Err(e) => return dialogs::show_error(&self, &e).await,
        };
        let f = Form::new("Squash two commits", "Squash");
        f.body.append(&ui::text(
            &format!(
                "\u{201c}{}\u{201d} and \u{201c}{}\u{201d} become one commit. Your files stay the same.",
                older.subject, newer.subject
            ),
            &["dim-label"],
        ));
        let mut more = Vec::new();
        if !older.body.is_empty() {
            more.push(older.body.clone());
        }
        more.push(whole_message(&newer));
        let text = format!("{}\n\n{}{}", older.subject, more.join("\n\n"), {
            let c = credits(&[older.clone(), newer.clone()]);
            if c.is_empty() { c } else { format!("\n{c}") }
        });
        let Some(message) = self.ask_message(f, "Summary", &text).await else { return };
        let Some(order) = combined(&own, from, to, &message) else { return };
        let focus = older.id;
        self.rewrite("Squashing", "Two commits are one now", move |r, cache, cancel| {
            r.arrange(&order, &focus, cache, cancel)
        })
        .await;
    }

    /// Shows the form until the user agrees to a message.
    async fn ask_message(self: &Rc<Self>, f: Form, title: &str, start: &str) -> Option<String> {
        let (group, summary, read) = message_fields(title, start);
        f.body.append(&group);
        let yes = f.yes.clone();
        yes.set_sensitive(!summary.text().trim().is_empty());
        summary.connect_changed(move |s| yes.set_sensitive(!s.text().trim().is_empty()));
        let (tx, rx) = async_channel::bounded(1);
        let t = tx.clone();
        f.dialog.connect_closed(move |_| {
            let _ = t.try_send(false);
        });
        f.yes.connect_clicked(move |_| {
            let _ = tx.try_send(true);
        });
        f.dialog.present(Some(&self.window));
        summary.grab_focus();
        let ok = rx.recv().await.unwrap_or(false);
        let text = read();
        f.dialog.force_close();
        ok.then_some(text)
    }

    pub async fn reword(self: Rc<Self>) {
        let Some((c, at)) = self.own_place().await else { return };
        let own = self.history.own.borrow().clone();
        let old = whole_message(&c);
        let f = Form::new("Reword", "Reword");
        let Some(message) = self.ask_message(f, "Summary", &old).await else { return };
        if message == old {
            return;
        }
        let mut order: Vec<Group> = own[..=at].iter().rev().map(|c| Group::same(c)).collect();
        order[0].message = Some(message);
        self.rewrite("Changing the message", "The message was changed", move |r, cache, cancel| {
            r.arrange(&order, &c.id, cache, cancel)
        })
        .await;
    }

    /// This commit and those above it go to another branch.
    pub async fn move_to_branch(self: Rc<Self>) {
        let Some((_, at)) = self.own_place().await else { return };
        self.open_recover(Some((headrail_core::trouble::Trouble::WrongBranch, at + 1)));
    }

    /// The user ticks what goes into the first of the two new commits.
    pub async fn split(self: Rc<Self>) {
        let Some((c, _)) = self.own_place().await else { return };
        let Some(s) = self.session() else { return };
        let (repo, commit) = (s.repo.clone(), c.clone());
        let mut files = match ui::blocking(move || repo.commit_files(&commit, &Cancel::new())).await {
            Ok(f) => f,
            Err(e) => return dialogs::show_error(&self, &e).await,
        };
        if files.is_empty() {
            return self.toast("This commit changed no files, so there is nothing to split");
        }
        files.sort_by(|a, b| a.path.cmp(&b.path));
        let Some((picks, messages)) = SplitForm::ask(&self, &s.repo, &c, files).await else { return };
        self.rewrite("Splitting the commit", "One commit is two now", move |r, cache, cancel| {
            let parts: Vec<Part<'_>> = picks
                .iter()
                .map(|(file, l)| Part { file, lines: l.as_ref().map(|(d, on)| (&**d, on.as_slice())) })
                .collect();
            r.split_commit(&c.id, &parts, [&messages[0], &messages[1]], cache, cancel)
        })
        .await;
    }
}

type Picked = Vec<(CommitFile, Option<Lines>)>;

/// The window for splitting a commit.
struct SplitForm {
    files: Vec<CommitFile>,
    list: FileList,
    pane: DiffPane,
    /// Files that are not in here are not ticked at all.
    ticks: RefCell<HashMap<RepoPath, Option<Lines>>>,
    summaries: [adw::EntryRow; 2],
    yes: gtk::Button,
}

impl SplitForm {
    async fn ask(
        app: &Rc<App>,
        repo: &std::sync::Arc<headrail_core::Repo>,
        c: &Commit,
        files: Vec<CommitFile>,
    ) -> Option<(Picked, [String; 2])> {
        let list = FileList::new("Files of this commit", "In the first commit");
        list.root.set_size_request(120, 90);
        let pane = DiffPane::new(Purpose::Commit);
        pane.view.set_splitting();
        let yes = gtk::Button::builder().label("Split").css_classes(["suggested-action"]).sensitive(false).build();
        let no = gtk::Button::with_label("Cancel");
        let summaries = [
            dialogs::entry("First commit: what you tick", &c.subject),
            dialogs::entry("Second commit: everything else", ""),
        ];
        let me = Rc::new(Self { files, list, pane, ticks: RefCell::default(), summaries, yes });
        let paned = gtk::Paned::builder()
            .start_child(&me.list.root)
            .end_child(&me.pane.root)
            .position(240)
            .resize_start_child(false)
            .shrink_start_child(false)
            .vexpand(true)
            .build();
        let head = adw::HeaderBar::builder().show_start_title_buttons(false).show_end_title_buttons(false).build();
        head.set_title_widget(Some(&adw::WindowTitle::new(
            "Split into two commits",
            "Tick files, or click single lines, for the first one",
        )));
        head.pack_start(&no);
        head.pack_end(&me.yes);
        let names = dialogs::group(&[me.summaries[0].upcast_ref(), me.summaries[1].upcast_ref()]);
        names.add_css_class("split-names");
        let all = ui::column(0);
        all.append(&names);
        all.append(&paned);
        let view = adw::ToolbarView::new();
        view.add_top_bar(&head);
        view.set_content(Some(&all));
        let d = adw::Dialog::builder()
            .title("Split into two commits")
            .content_width(940)
            .content_height(640)
            .width_request(340)
            .height_request(300)
            .child(&view)
            .default_widget(&me.yes)
            .build();
        let small = adw::Breakpoint::new(adw::BreakpointCondition::new_length(
            adw::BreakpointConditionLengthType::MaxWidth,
            640.0,
            adw::LengthUnit::Px,
        ));
        small.add_setter(&paned, "orientation", Some(&gtk::Orientation::Vertical.to_value()));
        small.add_setter(&paned, "position", Some(&140.to_value()));
        d.add_breakpoint(small);

        let (tx, rx) = async_channel::bounded(1);
        let t = tx.clone();
        d.connect_closed(move |_| {
            let _ = t.try_send(false);
        });
        no.connect_clicked(glib::clone!(
            #[weak]
            d,
            move |_| {
                d.close();
            }
        ));
        me.yes.connect_clicked(move |_| {
            let _ = tx.try_send(true);
        });
        me.connect(repo, c);
        me.update();
        d.present(Some(&app.window));
        if let Some(p) = me.list.first() {
            me.list.select(&p);
            me.show(repo, c, &p);
        }
        me.list.list.grab_focus();
        let ok = rx.recv().await.unwrap_or(false);
        d.force_close();
        if !ok {
            return None;
        }
        let ticks = me.ticks.borrow();
        let picks = me.files.iter().filter_map(|f| Some((f.clone(), ticks.get(&f.path)?.clone()))).collect();
        // Only the first one keeps the longer text.
        let one = me.summaries[0].text().trim().to_owned();
        let first = if c.body.is_empty() { one } else { format!("{one}\n\n{}", c.body) };
        Some((picks, [first, me.summaries[1].text().trim().to_owned()]))
    }

    fn connect(self: &Rc<Self>, repo: &std::sync::Arc<headrail_core::Repo>, c: &Commit) {
        let me = Rc::downgrade(self);
        let (repo, c) = (repo.clone(), c.clone());
        self.list.connect_selected(move |p| {
            if let Some(me) = me.upgrade() {
                me.show(&repo, &c, p);
            }
        });
        let me = Rc::downgrade(self);
        self.list.connect_ticked(move |p| {
            let Some(me) = me.upgrade() else { return };
            {
                let mut t = me.ticks.borrow_mut();
                if t.remove(p).is_none() {
                    t.insert(p.clone(), None);
                }
            }
            me.ticks_to_diff();
            me.update();
        });
        let me = Rc::downgrade(self);
        self.pane.view.connect_changed(move || {
            let Some(me) = me.upgrade() else { return };
            let (Some(p), Some(d)) = (me.pane.shown(), me.pane.view.diff()) else { return };
            let on = me.pane.view.chosen();
            let total = d.lines.iter().filter(|l| l.kind != LineKind::Context).count();
            match on.iter().filter(|x| **x).count() {
                0 => drop(me.ticks.borrow_mut().remove(&p)),
                n if n == total => drop(me.ticks.borrow_mut().insert(p, None)),
                _ => drop(me.ticks.borrow_mut().insert(p, Some((d, on)))),
            }
            me.update();
        });
        for s in &self.summaries {
            let me = Rc::downgrade(self);
            s.connect_changed(move |_| {
                if let Some(me) = me.upgrade() {
                    me.update();
                }
            });
        }
    }

    /// Both commits need something, and a name.
    fn update(&self) {
        let ticks = self.ticks.borrow();
        let tick = |f: &CommitFile| match ticks.get(&f.path) {
            None => Tick::Off,
            Some(None) => Tick::On,
            Some(Some(_)) => Tick::Some,
        };
        let rows =
            self.files.iter().map(|f| FileRow { tick: Some(tick(f)), ..FileRow::new(f.path.clone(), f.kind.into()) });
        self.list.set_rows(rows.collect());
        let all = self.files.iter().all(|f| tick(f) == Tick::On);
        let named = self.summaries.iter().all(|s| !s.text().trim().is_empty());
        self.yes.set_sensitive(!ticks.is_empty() && !all && named);
    }

    fn ticks_to_diff(&self) {
        let (Some(p), Some(d)) = (self.pane.shown(), self.pane.view.diff()) else { return };
        let on = match self.ticks.borrow().get(&p) {
            None => vec![false; d.lines.len()],
            Some(None) => vec![true; d.lines.len()],
            Some(Some((_, on))) => on.clone(),
        };
        self.pane.view.set_chosen(on);
    }

    fn show(self: &Rc<Self>, repo: &std::sync::Arc<headrail_core::Repo>, c: &Commit, p: &RepoPath) {
        let Some(f) = self.files.iter().find(|f| f.path == *p).cloned() else { return };
        let (me, repo, c, p) = (self.clone(), repo.clone(), c.clone(), p.clone());
        // Lines of a renamed file belong together with its new name.
        let lines = !matches!(f.kind, FileKind::Renamed | FileKind::TypeChanged);
        ui::spawn(async move {
            let r: Result<_> = ui::blocking(move || repo.commit_diff(&c, &f, LARGE, &Cancel::new())).await;
            if me.list.current().as_ref() != Some(&p) {
                return;
            }
            match r {
                Ok(d) => {
                    me.pane.view.set_purpose(if lines { Purpose::Commit } else { Purpose::Read });
                    me.pane.show(&p, d);
                    me.ticks_to_diff();
                }
                Err(e) => me.pane.show_error(&p, &Error::new(e.kind, e.message)),
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(g: Option<Vec<Group>>) -> String {
        g.map_or("none".into(), |g| g.iter().map(|g| g.commits.concat()).collect::<Vec<_>>().join(" "))
    }

    #[test]
    fn dropping_gives_the_order_that_was_shown() {
        // Newest first, as in the list.
        let own: Vec<String> = ["d", "c", "b", "a"].map(String::from).to_vec();
        assert_eq!(text(moved(&own, 0, 2)), "d c");
        assert_eq!(text(moved(&own, 2, 0)), "c d b");
        assert_eq!(text(moved(&own, 0, 4)), "d a b c");
        assert_eq!(text(moved(&own, 3, 0)), "b c d a");
        for (from, to) in [(1, 1), (1, 2), (9, 0), (0, 9)] {
            assert_eq!(text(moved(&own, from, to)), "none");
        }
        assert_eq!(text(combined(&own, 0, 1, "m")), "cd");
        assert_eq!(text(combined(&own, 0, 3, "m")), "ad b c");
        assert_eq!(text(combined(&own, 3, 0, "m")), "b c ad");
        assert_eq!(text(combined(&own, 2, 2, "m")), "none");
    }
}
