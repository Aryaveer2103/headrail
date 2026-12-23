//! Review mode: see everything that changed since a checkpoint, tick off what
//! you have read, and put back what you do not want.

use crate::dialogs::{self, Tone};
use crate::diff_pane::{DiffPane, images};
use crate::diff_view::Purpose;
use crate::file_list::{FileList, FileRow, Tick};
use crate::picker::{Item, Picker};
use crate::settings::state_dir;
use crate::ui;
use crate::window::menu_button;
use crate::window::{App, Session};
use adw::prelude::*;
use gtk::glib;
use perch_core::diff::{Content, HUGE, LARGE};
use perch_core::review::{Progress, ReviewFile, Reviewed, Summary, SummaryCache, block_marks};
use perch_core::snapshot::{Point, PointKind};
use perch_core::warnings::Warning;
use perch_core::{Cancel, Kind, RepoPath};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::{Arc, Mutex};

pub struct Review {
    pub side: gtk::Box,
    pub pane: DiffPane,
    edit: gtk::Button,
    put_back_label: gtk::Label,
    buttons: gtk::Box,
    pub list: FileList,
    base_button: gtk::MenuButton,
    pub problem: gtk::Label,
    base_label: gtk::Label,
    base_picker: Picker,
    save: gtk::Button,
    restore_all: gtk::Button,
    progress_box: gtk::Box,
    progress_text: gtk::Label,
    progress: gtk::ProgressBar,
    finish: gtk::Button,
    stack: gtk::Stack,
    empty: adw::StatusPage,
    mark: gtk::ToggleButton,
    narrow: Cell<bool>,
    /// What we compare with. `None` is the last commit.
    base: RefCell<Option<Point>>,
    points: RefCell<Vec<Point>>,
    files: RefCell<Vec<(ReviewFile, Summary)>>,
    reviewed: RefCell<Option<Reviewed>>,
    cache: RefCell<Arc<Mutex<SummaryCache>>>,
    /// Marks of the blocks on the screen, in order.
    shown: RefCell<Vec<String>>,
    working: RefCell<Cancel>,
    loading: RefCell<Cancel>,
    huge: RefCell<Option<RepoPath>>,
    updating: Cell<bool>,
    loaded: Cell<bool>,
}

impl Review {
    pub fn new() -> Self {
        let list = FileList::new("Files to review", "Reviewed");
        let base_label = ui::label("", &["heading"]);
        base_label.set_hexpand(true);
        let line = ui::row(8);
        line.append(&base_label);
        line.append(&gtk::Image::from_icon_name("pan-down-symbolic"));
        let base_picker = Picker::new("Find a checkpoint", "Compare with");
        base_picker.set_empty("Nothing found", "");
        let pop = gtk::Popover::builder().child(&base_picker.root).has_arrow(false).halign(gtk::Align::Start).build();
        base_picker.footer.append(&menu_button(
            "Save one whenever my agent starts\u{2026}",
            "win.agent-checkpoints",
            &pop,
        ));
        let base_button =
            gtk::MenuButton::builder().child(&line).popover(&pop).css_classes(["flat", "base-button"]).build();

        let save = gtk::Button::builder()
            .label("Save checkpoint")
            .action_name("win.checkpoint")
            .css_classes(["suggested-action"])
            .tooltip_text("Remember how all files look right now. Do this before you start an agent.")
            .hexpand(true)
            .build();
        let restore_all = gtk::Button::builder()
            .label("Restore all\u{2026}")
            .action_name("win.restore-all")
            .tooltip_text("Put every file back to how it was")
            .build();
        let buttons = ui::row(8);
        buttons.append(&save);
        buttons.append(&restore_all);
        let card = ui::column(6);
        card.add_css_class("review-card");
        card.append(&ui::label("Changes since", &["caption", "dim-label"]));
        card.append(&base_button);
        card.append(&buttons);
        let problem = ui::text("", &["caption", "error"]);
        problem.set_visible(false);
        card.append(&problem);

        let progress_text = ui::label("", &["caption-heading"]);
        progress_text.set_hexpand(true);
        let finish = gtk::Button::builder()
            .label("Commit\u{2026}")
            .css_classes(["flat", "caption"])
            .action_name("win.commit-message")
            .build();
        let texts = ui::row(6);
        texts.append(&progress_text);
        texts.append(&finish);
        let progress = gtk::ProgressBar::new();
        let progress_box = ui::column(4);
        progress_box.add_css_class("review-progress");
        progress_box.append(&texts);
        progress_box.append(&progress);

        let empty = adw::StatusPage::builder().css_classes(["compact"]).build();
        let stack = gtk::Stack::builder().vexpand(true).build();
        stack.add_named(&empty, Some("empty"));
        stack.add_named(&list.root, Some("list"));
        let note = ui::text(
            "Warnings come from simple rules. They can miss things, so no warning does not mean safe.",
            &["caption", "dim-label", "review-note"],
        );

        let side = ui::column(0);
        side.append(&card);
        side.append(&progress_box);
        side.append(&stack);
        side.append(&note);

        let pane = DiffPane::new(Purpose::Review);
        let edit = ui::icon_button("document-edit-symbolic", "Open in your editor");
        edit.set_action_name(Some("win.file-edit"));
        pane.tools.append(&edit);
        let put_back = ui::icon_button("edit-undo-symbolic", "Put this file back to how it was. You can undo this.");
        let put_back_label = ui::label("Put back", &[]);
        let line = ui::row(6);
        line.append(&gtk::Image::from_icon_name("edit-undo-symbolic"));
        line.append(&put_back_label);
        put_back.set_child(Some(&line));
        put_back.remove_css_class("flat");
        put_back.set_action_name(Some("win.restore-file"));
        pane.tools.append(&put_back);
        let mark = gtk::ToggleButton::builder().css_classes(["review-toggle"]).valign(gtk::Align::Center).build();
        pane.tools.append(&mark);
        Self {
            side,
            pane,
            edit,
            put_back_label,
            buttons,
            list,
            problem,
            base_button,
            base_label,
            base_picker,
            save,
            restore_all,
            progress_box,
            progress_text,
            progress,
            finish,
            stack,
            empty,
            mark,
            narrow: Cell::new(false),
            base: RefCell::default(),
            points: RefCell::default(),
            files: RefCell::default(),
            reviewed: RefCell::default(),
            cache: RefCell::default(),
            shown: RefCell::default(),
            working: RefCell::default(),
            loading: RefCell::default(),
            huge: RefCell::default(),
            updating: Cell::new(false),
            loaded: Cell::new(false),
        }
    }

    pub fn make_narrow(&self, b: &adw::Breakpoint) {
        b.add_setter(&self.put_back_label, "visible", Some(&false.to_value()));
        // It is also in the menu of each file.
        b.add_setter(&self.edit, "visible", Some(&false.to_value()));
        b.add_setter(&self.buttons, "orientation", Some(&gtk::Orientation::Vertical.to_value()));
    }

    pub fn set_narrow(&self, narrow: bool) {
        self.narrow.set(narrow);
        self.label_mark();
    }

    /// The tooltip still says all of it where only one word fits.
    fn label_mark(&self) {
        self.mark.set_label(match (self.mark.is_active(), self.narrow.get()) {
            (true, _) => "\u{2713} Reviewed",
            (false, false) => "Mark as reviewed",
            (false, true) => "Reviewed",
        });
    }

    pub fn reset(&self) {
        self.working.replace(Cancel::new()).cancel();
        self.loading.replace(Cancel::new()).cancel();
        self.base.replace(None);
        self.points.replace(Vec::new());
        self.files.replace(Vec::new());
        self.reviewed.replace(None);
        self.cache.replace(Arc::default());
        self.shown.replace(Vec::new());
        self.huge.replace(None);
        self.loaded.set(false);
        self.list.set_rows(Vec::new());
        self.pane.say("", "", "");
    }

    fn progress_of(&self, p: &RepoPath, blocks: &[String]) -> Progress {
        self.reviewed.borrow().as_ref().map_or(Progress::None, |r| r.progress(p, blocks))
    }

    fn summary(&self, p: &RepoPath) -> Option<(ReviewFile, Summary)> {
        self.files.borrow().iter().find(|(f, _)| f.path == *p).cloned()
    }
}

/// A checkpoint in a few words.
fn title(p: &Point) -> String {
    let when = ui::clock((p.meta.created / 1000) as i64);
    match p.meta.kind {
        PointKind::Checkpoint if !p.is_automatic() => format!("Checkpoint, {when}"),
        _ => format!("{}, {when}", p.title),
    }
}

impl App {
    pub fn connect_review(self: &Rc<Self>) {
        let v = &self.review;
        v.list.connect_selected(glib::clone!(
            #[weak(rename_to = app)]
            self,
            move |p| app.show_review_file(p)
        ));
        v.list.connect_ticked(glib::clone!(
            #[weak(rename_to = app)]
            self,
            move |p| {
                if let Some((_, s)) = app.review.summary(p) {
                    let on = app.review.progress_of(p, &s.blocks) != Progress::All;
                    app.set_reviewed(p, &s.blocks, on);
                }
            }
        ));
        v.list.connect_activated(glib::clone!(
            #[weak(rename_to = app)]
            self,
            move |_| {
                app.review.pane.view.list().grab_focus();
            }
        ));
        v.list.connect_menu(glib::clone!(
            #[weak(rename_to = app)]
            self,
            move |p, w, at| {
                app.review.list.select(p);
                app.show_review_file(p);
                app.review_menu(w, at);
            }
        ));
        v.pane.view.connect_reviewed(glib::clone!(
            #[weak(rename_to = app)]
            self,
            move |i| {
                let (Some(p), Some(b)) = (app.review.pane.shown(), app.review.shown.borrow().get(i).cloned()) else {
                    return;
                };
                let on = app.review.progress_of(&p, std::slice::from_ref(&b)) != Progress::All;
                app.set_reviewed(&p, &[b], on);
            }
        ));
        v.mark.connect_toggled(glib::clone!(
            #[weak(rename_to = app)]
            self,
            move |b| {
                if !app.review.updating.get() {
                    app.mark_file(b.is_active());
                }
            }
        ));
        v.pane.load_anyway.connect_clicked(glib::clone!(
            #[weak(rename_to = app)]
            self,
            move |_| {
                if let Some(p) = app.review.pane.shown() {
                    app.review.huge.replace(Some(p.clone()));
                    app.show_review_file(&p);
                }
            }
        ));
        if let Some(pop) = v.base_button.popover() {
            pop.connect_show(glib::clone!(
                #[weak(rename_to = app)]
                self,
                move |_| {
                    app.review.base_picker.reset();
                    ui::spawn(async move { app.fill_base_picker().await });
                }
            ));
        }
        v.base_picker.connect_chosen(glib::clone!(
            #[weak(rename_to = app)]
            self,
            move |i| {
                app.review.base_button.popdown();
                let p = i.checked_sub(1).and_then(|i| app.review.points.borrow().get(i).cloned());
                app.compare_with(p);
            }
        ));
    }

    /// Called when a repo was opened: finds what was compared last time.
    pub fn load_review(self: &Rc<Self>, s: &Rc<Session>) {
        let want = self.settings.borrow().compare_with.get(s.repo.root()).cloned();
        let repo = s.repo.clone();
        let s = s.clone();
        ui::spawn(glib::clone!(
            #[weak(rename_to = app)]
            self,
            async move {
                let points = ui::blocking(move || repo.points()).await.unwrap_or_default();
                if !app.is_current(&s) {
                    return;
                }
                let base = want.and_then(|w| points.iter().find(|p| p.reference == w).cloned());
                app.review.points.replace(points);
                app.review.loaded.set(true);
                app.use_base(base);
            }
        ));
    }

    fn use_base(self: &Rc<Self>, base: Option<Point>) {
        let v = &self.review;
        let Some(s) = self.session() else { return };
        let key = base.as_ref().map_or("last commit", |p| p.commit.as_str());
        v.reviewed.replace(Some(Reviewed::load(&state_dir(), &s.repo, key)));
        v.cache.replace(Arc::default());
        let text = base.as_ref().map_or_else(|| "The last commit".to_owned(), title);
        v.base_label.set_text(&text);
        v.base_button.set_tooltip_text(Some("Choose what to compare with"));
        v.base_button.update_property(&[gtk::accessible::Property::Label(&format!("Changes since: {text}"))]);
        v.base.replace(base);
        self.refresh_review();
    }

    fn compare_with(self: &Rc<Self>, base: Option<Point>) {
        let Some(s) = self.session() else { return };
        {
            let mut set = self.settings.borrow_mut();
            match &base {
                Some(p) => drop(set.compare_with.insert(s.repo.root().to_owned(), p.reference.clone())),
                None => drop(set.compare_with.remove(s.repo.root())),
            }
        }
        self.save_settings();
        self.use_base(base);
    }

    async fn fill_base_picker(self: Rc<Self>) {
        let Some(s) = self.session() else { return };
        let repo = s.repo.clone();
        let points = ui::blocking(move || repo.points()).await.unwrap_or_default();
        let now = self.review.base.borrow().as_ref().map(|b| b.reference.clone());
        let mut items = vec![Item {
            title: "The last commit".into(),
            detail: "Everything that is not committed yet".into(),
            icon: "emblem-ok-symbolic",
            current: now.is_none(),
            ..Default::default()
        }];
        items.extend(points.iter().map(|p| point_item(p, now.as_deref())));
        self.review.points.replace(points);
        self.review.base_picker.set_items(items);
    }

    // ----------------------------------------------------------- checkpoints

    pub async fn checkpoint(self: Rc<Self>) {
        let r = self
            .act("Saving a checkpoint", |r, cache, cancel, _| {
                r.save_point(PointKind::Checkpoint, "Checkpoint", cache, cancel)
            })
            .await;
        match r {
            Ok(p) => {
                self.show_view("review");
                if p.meta.not_saved.is_empty() {
                    self.toast("Checkpoint saved");
                } else {
                    let n = p.meta.not_saved.len();
                    self.toast(&format!(
                        "Checkpoint saved, but {} could not be included: {}",
                        ui::count(n, "item", "items"),
                        p.meta.not_saved.join(", ")
                    ));
                }
                self.compare_with(Some(p));
            }
            Err(e) => dialogs::show_error(&self, &e).await,
        }
    }

    pub async fn restore_all(self: Rc<Self>) {
        let n = self.review.files.borrow().len();
        let Some(p) = self.review.base.borrow().clone() else {
            // Without a checkpoint this means: back to the last commit.
            return self.discard(None).await;
        };
        if n == 0 {
            self.toast("Nothing has changed since then");
            return;
        }
        let body = format!(
            "{} Files that are new since then are deleted. Commits stay in the history.\n\nPerch saves the current state first, so you can undo this.",
            if n == 1 {
                "1 file goes back to exactly how it was.".to_owned()
            } else {
                format!("{n} files go back to exactly how they were.")
            }
        );
        if dialogs::confirm(
            &self,
            &format!("Go back to \u{201c}{}\u{201d}?", title(&p)),
            &body,
            "Restore all",
            Tone::Danger,
        )
        .await
        {
            self.restore(p, None).await;
        }
    }

    pub async fn restore_file(self: Rc<Self>) {
        let Some(p) = self.review.pane.shown() else { return };
        let Some(base) = self.review.base.borrow().clone() else {
            return self.discard(Some(p)).await;
        };
        // No question: the recovery point and the Undo button make it safe.
        self.restore(base, Some(vec![p])).await;
    }

    /// All checkpoints and recovery points, to restore or delete.
    pub async fn saved_states(self: Rc<Self>) {
        let Some(s) = self.session() else { return };
        let repo = s.repo.clone();
        let points = match ui::blocking(move || repo.points()).await {
            Ok(p) => p,
            Err(e) => return dialogs::show_error(&self, &e).await,
        };
        let picker = Picker::new("Find a saved state", "Saved states");
        picker.set_empty(
            "Nothing is saved yet",
            "Checkpoints show up here. Perch also saves the state by itself before it changes your files.",
        );
        picker.set_items(points.iter().map(|p| point_item(p, None)).collect());
        let hint = "Your own checkpoints stay until you delete them. Perch keeps the newest 50 that it saved for an agent, and what it saved before changing your files for at least 60 days.";
        let Some(p) =
            self.pick_from("Checkpoints and recovery", hint, &picker).await.and_then(|i| points.into_iter().nth(i))
        else {
            return;
        };
        let body = "You can look at the differences first, or put all files back to how they were then. Perch saves the current state before it restores anything.";
        match dialogs::choose(
            &self,
            &title(&p),
            body,
            &[
                ("look", "Show the differences"),
                ("restore", "Restore all files"),
                ("delete", "Delete this saved state"),
            ],
        )
        .await
        {
            Some(0) => {
                self.show_view("review");
                self.compare_with(Some(p));
            }
            Some(1) => self.restore(p, None).await,
            Some(_) => {
                let gone = p.clone();
                match self.act("Deleting", move |r, _, _, _| r.delete_point(&gone)).await {
                    Ok(()) => {
                        let used = self.review.base.borrow().as_ref().is_some_and(|b| b.reference == p.reference);
                        if used {
                            self.compare_with(None);
                        }
                        self.toast("Deleted");
                    }
                    Err(e) => dialogs::show_error(&self, &e).await,
                }
            }
            None => {}
        }
    }

    // ------------------------------------------------------------ refreshing

    /// Compares again. Only while the view is open, as it reads files.
    pub fn refresh_review(self: &Rc<Self>) {
        let v = &self.review;
        let Some(s) = self.session() else { return };
        if !self.is_showing("review") || !v.loaded.get() {
            return;
        }
        self.show_checkpoint_problem();
        let cancel = Cancel::new();
        v.working.replace(cancel.clone()).cancel();
        let (repo, ids, base, cache, stop) =
            (s.repo.clone(), s.cache.clone(), v.base.borrow().clone(), v.cache.borrow().clone(), cancel.clone());
        let files = s.files().to_vec();
        ui::spawn(glib::clone!(
            #[weak(rename_to = app)]
            self,
            async move {
                let r = ui::blocking(move || {
                    let list: Vec<ReviewFile> = match &base {
                        Some(p) => repo.changed_since(p, &ids, &stop)?,
                        None => files.iter().map(ReviewFile::from_status).collect(),
                    };
                    let mut cache = cache.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                    let sums = repo.summaries(&list, &mut cache, &stop)?;
                    Ok(list.into_iter().zip(sums).collect::<Vec<_>>())
                })
                .await;
                if cancel.is_cancelled() || !app.is_current(&s) {
                    return;
                }
                match r {
                    Ok(list) => app.review_arrived(list),
                    Err(e) if e.kind == Kind::Cancelled => {}
                    Err(e) => {
                        app.toast(&e.message);
                        // The checkpoint may be gone, for example deleted by hand.
                        if app.review.base.borrow().is_some() {
                            app.compare_with(None);
                        }
                    }
                }
            }
        ));
    }

    fn review_arrived(self: &Rc<Self>, list: Vec<(ReviewFile, Summary)>) {
        let v = &self.review;
        if let Some(r) = v.reviewed.borrow_mut().as_mut() {
            let now: Vec<(&RepoPath, &[String])> = list.iter().map(|(f, s)| (&f.path, s.blocks.as_slice())).collect();
            if r.keep_only(&now)
                && let Err(e) = r.save()
            {
                self.toast(&e.message);
            }
        }
        v.files.replace(list);
        self.update_review();
        // First what was clicked. Its diff may still be on the way.
        let there = |p: &RepoPath| v.summary(p).is_some();
        let shown = v.list.current().filter(there).or_else(|| v.pane.shown().filter(there));
        match shown.or_else(|| v.list.first()) {
            Some(p) => {
                v.list.select(&p);
                self.show_review_file(&p);
            }
            None => {
                v.loading.replace(Cancel::new()).cancel();
                if v.base.borrow().is_some() {
                    v.pane.say(
                        "perch-symbolic",
                        "Nothing has changed since the checkpoint",
                        "Start your coding agent, or edit files yourself. Every change shows up here while it happens.",
                    );
                } else {
                    v.pane.say("perch-symbolic", "Check what your agent did", "1. Save a checkpoint\n2. Let your coding agent work\n3. Read its changes here, and restore what you do not want");
                }
            }
        }
    }

    fn update_review(self: &Rc<Self>) {
        let v = &self.review;
        let files = v.files.borrow();
        let mut done = 0;
        let rows: Vec<FileRow> = files
            .iter()
            .map(|(f, s)| {
                let p = v.progress_of(&f.path, &s.blocks);
                done += usize::from(p == Progress::All);
                FileRow {
                    tick: Some(match p {
                        Progress::None => Tick::Off,
                        Progress::Some => Tick::Some,
                        Progress::All => Tick::On,
                    }),
                    counts: Some((s.added, s.deleted)),
                    warnings: (s.warnings.len(), s.warnings.iter().any(|w| w.rule.is_serious())),
                    done: p == Progress::All,
                    ..FileRow::new(f.path.clone(), f.change.into())
                }
            })
            .collect();
        let n = rows.len();
        drop(files);
        v.list.set_rows(rows);
        v.stack.set_visible_child_name(if n == 0 { "empty" } else { "list" });
        v.empty.set_title("No changes");
        v.empty.set_description(Some("Watching for new ones."));
        v.progress_box.set_visible(n > 0);
        v.progress_text.set_text(&if done == n {
            format!("All {n} reviewed")
        } else {
            format!("{done} of {n} reviewed")
        });
        v.progress.set_fraction(if n == 0 { 0.0 } else { done as f64 / n as f64 });
        v.finish.set_visible(done == n && self.session().is_some_and(|s| !s.files().is_empty()));
        v.restore_all.set_sensitive(n > 0);
        // While there is something to read, reading it comes first.
        if v.base.borrow().is_some() && n > 0 {
            v.save.remove_css_class("suggested-action");
        } else {
            v.save.add_css_class("suggested-action");
        }
        self.set_tab("review", if n == done { "Review".to_owned() } else { format!("Review ({})", n - done) });
        self.update_marks();
    }

    /// Shows in the diff which blocks were reviewed.
    fn update_marks(&self) {
        let v = &self.review;
        let shown = v.shown.borrow();
        let Some(p) = v.pane.shown() else { return };
        v.pane
            .view
            .set_reviewed(shown.iter().map(|b| v.progress_of(&p, std::slice::from_ref(b)) == Progress::All).collect());
        let all = !shown.is_empty() && v.progress_of(&p, &shown) == Progress::All;
        v.updating.set(true);
        v.mark.set_active(all);
        v.label_mark();
        v.mark.set_tooltip_text(Some(if all {
            "Click to look at it again later"
        } else {
            "Then go to the next file (Ctrl+M)"
        }));
        v.updating.set(false);
    }

    fn set_reviewed(self: &Rc<Self>, p: &RepoPath, blocks: &[String], on: bool) {
        let r = {
            let mut r = self.review.reviewed.borrow_mut();
            let Some(r) = r.as_mut() else { return };
            r.set(p, blocks, on);
            r.save()
        };
        if let Err(e) = r {
            self.toast(&e.message);
        }
        self.update_review();
    }

    /// Marks what is on the screen, and not a newer version nobody has seen.
    pub fn mark_file(self: &Rc<Self>, on: bool) {
        let v = &self.review;
        let Some(p) = v.pane.shown() else { return };
        let blocks = v.shown.borrow().clone();
        if blocks.is_empty() {
            return;
        }
        self.set_reviewed(&p, &blocks, on);
        if on && let Some(next) = v.list.next_after(&p, |r| !r.done) {
            v.list.select(&next);
            self.show_review_file(&next);
        }
    }

    pub fn toggle_mark(self: &Rc<Self>) {
        if self.is_showing("review") {
            self.mark_file(!self.review.mark.is_active());
        }
    }

    fn show_review_file(self: &Rc<Self>, p: &RepoPath) {
        let v = &self.review;
        let Some(s) = self.session() else { return };
        let Some((f, sum)) = v.summary(p) else { return };
        let cancel = Cancel::new();
        v.loading.replace(cancel.clone()).cancel();
        let limit = if v.huge.borrow().as_ref() == Some(p) { HUGE } else { LARGE };
        let (repo, p, stop) = (s.repo.clone(), p.clone(), cancel.clone());
        ui::spawn(glib::clone!(
            #[weak(rename_to = app)]
            self,
            async move {
                let r = ui::blocking(move || {
                    #[cfg(debug_assertions)]
                    crate::testing::slow_diff();
                    let d = repo.review_diff(&f, limit, &stop)?;
                    let marks = block_marks(&d);
                    let i = images(&f.path, &d, || repo.review_pictures(&f));
                    Ok((d, marks, i))
                })
                .await;
                if cancel.is_cancelled() {
                    return;
                }
                let v = &app.review;
                match r {
                    Ok((d, marks, i)) => {
                        let text = matches!(d.content, Content::Text(_));
                        // Text above the size limit of the summary counts as one block.
                        let whole = !text || (sum.blocks.len() == 1 && marks.len() > 1);
                        let same = v.pane.shown().as_ref() == Some(&p)
                            && match (&d.content, v.pane.view.diff()) {
                                (Content::Text(new), Some(old)) => *old == *new,
                                _ => false,
                            };
                        v.shown.replace(if whole { sum.blocks.clone() } else { marks });
                        if !same {
                            v.pane.view.set_purpose(if whole { Purpose::Read } else { Purpose::Review });
                            v.pane.show(&p, d);
                            if let Some(i) = i {
                                v.pane.show_images(i);
                            }
                        }
                        app.show_warnings(&sum.warnings);
                    }
                    Err(e) if e.kind == Kind::Cancelled => return,
                    Err(e) => {
                        v.shown.replace(sum.blocks.clone());
                        v.pane.show_error(&p, &e);
                        app.show_warnings(&sum.warnings);
                    }
                }
                app.update_marks();
            }
        ));
    }

    fn show_warnings(self: &Rc<Self>, list: &[Warning]) {
        let pane = &self.review.pane;
        let text: String = list.iter().map(|w| format!("{:?}{}{:?}", w.rule, w.what, w.line)).collect();
        // Building them again would steal the keyboard focus.
        if pane.notes.widget_name() == text && pane.notes.first_child().is_some() == !list.is_empty() {
            return;
        }
        pane.clear_notes();
        pane.notes.set_widget_name(&text);
        for w in list {
            let line = ui::row(10);
            line.set_css_classes(if w.rule.is_serious() { &["note"] } else { &["note", "calm"] });
            let icon = gtk::Image::from_icon_name(if w.rule.is_serious() {
                "dialog-warning-symbolic"
            } else {
                "dialog-information-symbolic"
            });
            icon.set_valign(gtk::Align::Start);
            icon.set_margin_top(2);
            let texts = ui::column(1);
            texts.set_hexpand(true);
            texts.append(&ui::text(&format!("{}: {}", w.rule.title(), w.what), &["heading"]));
            texts.append(&ui::text(w.rule.why(), &["caption"]));
            line.append(&icon);
            line.append(&texts);
            if let Some(at) = w.line {
                let b = gtk::Button::builder().label("Show").css_classes(["flat"]).valign(gtk::Align::Center).build();
                let view = pane.view.clone();
                b.connect_clicked(move |_| view.scroll_to_line(at));
                line.append(&b);
            }
            pane.notes.append(&line);
        }
    }
}

fn point_item(p: &Point, now: Option<&str>) -> Item {
    Item {
        title: title(p),
        detail: match (&p.meta.branch, p.meta.kind) {
            (Some(b), _) if p.is_automatic() => format!("Saved by itself on {b}"),
            (Some(b), PointKind::Checkpoint) => format!("Saved by you on {b}"),
            (Some(b), PointKind::Recovery) => format!("Saved by Perch on {b}"),
            (None, _) => "Saved without a branch".into(),
        },
        icon: if p.meta.kind == PointKind::Checkpoint { "starred-symbolic" } else { "document-revert-symbolic" },
        note: ui::ago((p.meta.created / 1000) as i64),
        current: now == Some(p.reference.as_str()),
        ..Default::default()
    }
}
