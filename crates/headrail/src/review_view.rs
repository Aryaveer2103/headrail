//! Review mode: see everything that changed since a checkpoint, tick off what
//! you have read, and put back what you do not want.

use crate::dialogs::{self, Tone};
use crate::diff_pane::{DiffPane, images};
use crate::diff_view::{BlockDo, Purpose};
use crate::file_list::{FileList, FileRow, Tick};
use crate::glyph;
use crate::picker::{Item, Picker};
use crate::settings::state_dir;
use crate::shell::{Split, StatusBar};
use crate::ui;
use crate::window::{App, Session};
use adw::prelude::*;
use gtk::glib;
use headrail_core::diff::{Content, HUGE, LARGE};
use headrail_core::review::{Progress, ReviewFile, Reviewed, Summary, SummaryCache, block_marks};
use headrail_core::snapshot::{Point, PointKind};
use headrail_core::warnings::Warning;
use headrail_core::{Cancel, Kind, RepoPath};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::{Arc, Mutex};

pub struct Review {
    pub split: Rc<Split>,
    pub pane: DiffPane,
    pub list: FileList,
    base_button: gtk::MenuButton,
    pub problem: gtk::Label,
    base_label: gtk::Label,
    base_picker: Picker,
    save: gtk::Button,
    restore_all: gtk::Button,
    found: gtk::Box,
    warnings: gtk::Box,
    /// What the list of warnings was made from.
    listed: RefCell<String>,
    since: gtk::Label,
    progress_box: gtk::Box,
    progress_text: gtk::Label,
    progress: gtk::ProgressBar,
    finish: gtk::Button,
    stack: gtk::Stack,
    empty: gtk::Label,
    mark: gtk::ToggleButton,
    mark_word: gtk::Label,
    mark_key: gtk::Label,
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
    /// The first result has arrived. Large repos need a moment for it.
    ready: Cell<bool>,
    /// The line to show as soon as the diff is there.
    go_to: Cell<Option<usize>>,
}

impl Review {
    pub fn new() -> Self {
        let list = FileList::new("Files to review", "Reviewed");
        list.root.set_vexpand(false);
        list.root.set_propagate_natural_height(true);
        let since = ui::label("Since checkpoint", &["b"]);
        since.set_ellipsize(gtk::pango::EllipsizeMode::None);
        let base_label = ui::label("", &["m"]);
        let line = ui::row(5);
        line.append(&base_label);
        let g = glyph::new("down", 11);
        g.add_css_class("faint");
        line.append(&g);
        let base_picker = Picker::new("Find a checkpoint", "Compare with");
        base_picker.set_empty("Nothing found.");
        base_picker.set_actions(&[("Automatic checkpoints for agents\u{2026}", "win.agent-checkpoints")]);
        let pop = gtk::Popover::builder().child(&base_picker.root).has_arrow(false).halign(gtk::Align::Start).build();
        let base_button = gtk::MenuButton::builder()
            .child(&line)
            .popover(&pop)
            .css_classes(["txt"])
            .valign(gtk::Align::Center)
            .build();
        base_button.set_hexpand(true);
        base_button.set_halign(gtk::Align::Start);
        let save = gtk::Button::builder()
            .label("Save new")
            .action_name("win.checkpoint")
            .tooltip_text("Save a checkpoint: how all files look right now (Ctrl+Shift+C)")
            .valign(gtk::Align::Center)
            .build();
        ui::name(&save, "Save new checkpoint");
        let head = ui::row(4);
        head.add_css_class("head");
        head.append(&since);
        head.append(&base_button);
        head.append(&save);
        let problem = ui::text("", &["note"]);
        problem.set_visible(false);

        let progress_text = ui::label("", &[]);
        let progress = gtk::ProgressBar::builder().hexpand(true).valign(gtk::Align::Center).build();
        let finish = gtk::Button::builder()
            .label("Commit\u{2026}")
            .css_classes(["txt", "low"])
            .action_name("win.commit-message")
            .valign(gtk::Align::Center)
            .build();
        let progress_box = ui::row(8);
        progress_box.add_css_class("progress-line");
        progress_box.append(&progress_text);
        progress_box.append(&progress);
        progress_box.append(&finish);

        let empty = ui::text("", &["empty"]);
        empty.set_valign(gtk::Align::Start);
        let stack = gtk::Stack::builder().vhomogeneous(false).build();
        stack.add_named(&empty, Some("empty"));
        stack.add_named(&list.root, Some("list"));

        let warnings = ui::column(0);
        let scroll = gtk::ScrolledWindow::builder()
            .child(&warnings)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .min_content_height(26)
            .max_content_height(190)
            .build();
        let found = ui::column(0);
        found.append(&ui::label("Warnings", &["lab"]));
        found.append(&scroll);
        let space = ui::column(0);
        space.set_vexpand(true);
        let note = ui::text("Simple rules. They can miss things.", &["dim"]);
        note.set_tooltip_text(Some("No warning does not mean that a change is safe."));
        note.set_hexpand(true);
        let restore_all = gtk::Button::builder()
            .label("Restore all")
            .action_name("win.restore-all")
            .tooltip_text("Put every file back to how it was")
            .valign(gtk::Align::Center)
            .build();
        let foot = ui::row(8);
        foot.add_css_class("foot");
        foot.append(&note);
        foot.append(&restore_all);

        let side = ui::column(0);
        side.append(&head);
        side.append(&problem);
        side.append(&progress_box);
        side.append(&stack);
        side.append(&found);
        side.append(&space);
        side.append(&foot);

        let pane = DiffPane::new(Purpose::Review);
        pane.hide_layout();
        pane.tools.append(
            &gtk::Button::builder()
                .label("Restore file")
                .tooltip_text("Put this file back to how it was. You can undo this.")
                .action_name("win.restore-file")
                .valign(gtk::Align::Center)
                .build(),
        );
        let mark_word = ui::label("", &[]);
        mark_word.set_ellipsize(gtk::pango::EllipsizeMode::None);
        let mark_key = ui::label("Space", &["m", "small"]);
        let line = ui::row(6);
        line.append(&mark_word);
        line.append(&mark_key);
        let mark = gtk::ToggleButton::builder().child(&line).valign(gtk::Align::Center).build();
        pane.tools.append(&mark);
        let split = Split::new(&side, &pane.root, &pane.back);
        let me = Self {
            split,
            pane,
            list,
            problem,
            base_button,
            base_label,
            base_picker,
            save,
            restore_all,
            found,
            warnings,
            listed: RefCell::default(),
            since,
            progress_box,
            progress_text,
            progress,
            finish,
            stack,
            empty,
            mark,
            mark_word,
            mark_key,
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
            ready: Cell::new(false),
            go_to: Cell::default(),
        };
        me.wait();
        me
    }

    /// What an empty view says.
    fn hint(&self) -> &'static str {
        if self.base.borrow().is_some() {
            "Nothing has changed since the checkpoint."
        } else {
            "Save a checkpoint before you start an agent. Then this shows exactly what it changed."
        }
    }

    /// Nothing is known yet, so nothing can be said or done.
    fn wait(&self) {
        self.ready.set(false);
        self.progress_box.set_visible(false);
        self.found.set_visible(false);
        self.restore_all.set_sensitive(false);
        self.stack.set_visible_child_name("empty");
        self.set_narrow(self.split.is_narrow());
    }

    /// With one panel at a time the list has to say it.
    pub fn set_narrow(&self, narrow: bool) {
        self.empty.set_text(match (self.ready.get(), narrow) {
            (false, _) => "Comparing\u{2026}",
            (true, true) => self.hint(),
            (true, false) => "No changes.",
        });
        self.label_mark();
    }

    fn label_mark(&self) {
        let on = self.mark.is_active();
        self.mark_word.set_text(if on { "Reviewed" } else { "Mark reviewed" });
        self.mark_key.set_visible(!on && !self.split.is_narrow());
        self.mark.set_css_classes(if on { &[] } else { &["suggested-action"] });
        ui::name(&self.mark, if on { "Reviewed" } else { "Mark reviewed" });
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
        self.split.leave();
        self.pane.say("");
        self.wait();
    }

    fn progress_of(&self, p: &RepoPath, blocks: &[String]) -> Progress {
        self.reviewed.borrow().as_ref().map_or(Progress::None, |r| r.progress(p, blocks))
    }

    fn summary(&self, p: &RepoPath) -> Option<(ReviewFile, Summary)> {
        self.files.borrow().iter().find(|(f, _)| f.path == *p).cloned()
    }
}

/// A checkpoint in a few words.
pub fn title(p: &Point) -> String {
    let when = ui::clock((p.meta.created / 1000) as i64);
    match p.meta.kind {
        PointKind::Checkpoint if !p.is_automatic() => format!("Checkpoint {when}"),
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
                let Some((_, s)) = app.review.summary(p) else { return };
                let on = app.review.progress_of(p, &s.blocks) != Progress::All;
                if app.review.pane.shown().as_ref() == Some(p) {
                    app.mark_file(on);
                } else {
                    app.set_reviewed(p, &s.blocks, on);
                }
            }
        ));
        v.list.connect_activated(glib::clone!(
            #[weak(rename_to = app)]
            self,
            move |_| {
                app.review.split.enter();
                app.review.pane.view.list().grab_focus();
            }
        ));
        v.list.connect_clicked(glib::clone!(
            #[weak(rename_to = app)]
            self,
            move |_| app.review.split.enter_if_narrow()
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
        v.pane.view.connect_block(glib::clone!(
            #[weak(rename_to = app)]
            self,
            move |what, i| {
                if what != BlockDo::Reviewed {
                    return;
                }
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
        // "Since checkpoint 11:05", "Since last commit".
        let (since, name) = match &base {
            None => ("Since", "last commit".to_owned()),
            Some(p) if p.meta.kind == PointKind::Checkpoint && !p.is_automatic() => {
                ("Since checkpoint", ui::clock((p.meta.created / 1000) as i64))
            }
            Some(p) => ("Since", title(p)),
        };
        v.since.set_text(since);
        v.base_label.set_text(&name);
        v.base_button.set_tooltip_text(Some("Choose what to compare with"));
        ui::name(&v.base_button, &format!("{since} {name}"));
        let point = base.as_ref().map(|p| match p.meta.kind {
            PointKind::Checkpoint if !p.is_automatic() => format!("Checkpoint {name}"),
            _ => title(p),
        });
        StatusBar::say(&self.stat.checkpoint, point);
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
            title: "Last commit".into(),
            detail: "Everything that is not committed yet".into(),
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
            .act("Saving checkpoint", |r, cache, cancel, _| {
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
            "{} Files that are new since then are deleted. Commits stay in the history.\n\nHeadrail saves the current state first, so you can undo this.",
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
        picker.set_empty("Nothing is saved yet.");
        picker.set_items(points.iter().map(|p| point_item(p, None)).collect());
        let hint = "Your own checkpoints stay until you delete them. Headrail keeps the newest 50 that it saved for an agent, and what it saved before changing your files for at least 60 days.";
        let Some(p) = self
            .pick_from("Checkpoints and recovery points", hint, &picker)
            .await
            .and_then(|i| points.into_iter().nth(i))
        else {
            return;
        };
        let body = "You can look at the differences first, or put all files back to how they were then. Headrail saves the current state before it restores anything.";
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
        v.ready.set(true);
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
                v.split.leave();
                v.pane.say(v.hint());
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
        self.list_warnings(&files);
        drop(files);
        v.list.set_rows(rows);
        v.stack.set_visible_child_name(if n == 0 { "empty" } else { "list" });
        v.set_narrow(v.split.is_narrow());
        v.progress_box.set_visible(n > 0);
        v.progress_text.set_text(&if done == n {
            format!("All {n} reviewed")
        } else {
            format!("{done} of {n} reviewed")
        });
        // At exactly 0 GTK fills the whole height with the empty line.
        v.progress.set_fraction((done as f64 / n.max(1) as f64).max(0.0001));
        v.finish.set_visible(done == n && self.session().is_some_and(|s| !s.files().is_empty()));
        v.restore_all.set_sensitive(n > 0);
        // Without a checkpoint and changes, saving one is the thing to do here.
        if v.base.borrow().is_some() || n > 0 {
            v.save.remove_css_class("suggested-action");
        } else {
            v.save.add_css_class("suggested-action");
        }
        let count = if n == 0 { String::new() } else { format!("{done}/{n}") };
        self.nav.set_count("review", &count, &if n == 0 { String::new() } else { format!("{done} of {n} reviewed") });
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
            "Mark as not reviewed (Space)"
        } else {
            "Mark this file as reviewed and go to the next (Space)"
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
                        if let Some(at) = v.go_to.take() {
                            v.pane.view.scroll_to_line(at);
                        }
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
            let line = ui::row(9);
            line.set_css_classes(if w.rule.is_serious() { &["note"] } else { &["note", "calm"] });
            let name = ui::label(w.rule.title(), &["warn", "b"]);
            name.set_ellipsize(gtk::pango::EllipsizeMode::None);
            name.set_valign(gtk::Align::BaselineFill);
            let text = ui::text(&format!("{}. {}", w.what, w.rule.why()), &[]);
            text.set_hexpand(true);
            text.set_valign(gtk::Align::BaselineFill);
            line.append(&name);
            line.append(&text);
            pane.notes.append(&line);
        }
    }

    /// All warnings with file and line. A click goes there.
    fn list_warnings(self: &Rc<Self>, files: &[(ReviewFile, Summary)]) {
        let v = &self.review;
        // Serious ones first, else in the order of the files.
        let mut all: Vec<(&RepoPath, &Warning)> =
            files.iter().flat_map(|(f, s)| s.warnings.iter().map(move |w| (&f.path, w))).collect();
        all.sort_by_key(|(_, w)| !w.rule.is_serious());
        let n = all.len();
        StatusBar::say(&self.stat.warnings, (n > 0).then(|| ui::count(n, "warning", "warnings")));
        v.found.set_visible(n > 0);
        let text = format!("{all:?}");
        // Building them again would steal the keyboard focus.
        if *v.listed.borrow() == text {
            return;
        }
        v.listed.replace(text);
        while let Some(c) = v.warnings.first_child() {
            v.warnings.remove(&c);
        }
        for (path, w) in all.into_iter().take(200) {
            let name = ui::label(w.rule.title(), &["warn"]);
            name.set_width_request(104);
            let place = ui::label("", &["m"]);
            place.set_ellipsize(gtk::pango::EllipsizeMode::Start);
            place.set_text(&w.number.map_or_else(|| path.to_string(), |n| format!("{path}:{n}")));
            let line = ui::row(10);
            line.append(&name);
            line.append(&place);
            let b = gtk::Button::builder().child(&line).css_classes(["found"]).build();
            b.set_tooltip_text(Some(&format!("{}: {path}. {}", w.rule.title(), w.what)));
            let (path, at) = (path.clone(), w.line);
            b.connect_clicked(glib::clone!(
                #[weak(rename_to = app)]
                self,
                move |_| {
                    let v = &app.review;
                    v.list.select(&path);
                    v.split.enter();
                    if v.pane.shown().as_ref() == Some(&path) {
                        if let Some(at) = at {
                            v.pane.view.scroll_to_line(at);
                        }
                    } else {
                        v.go_to.set(at);
                        app.show_review_file(&path);
                    }
                }
            ));
            v.warnings.append(&b);
        }
    }
}

fn point_item(p: &Point, now: Option<&str>) -> Item {
    Item {
        title: title(p),
        detail: match (&p.meta.branch, p.meta.kind) {
            (Some(b), _) if p.is_automatic() => format!("Saved by itself on {b}"),
            (Some(b), PointKind::Checkpoint) => format!("Saved by you on {b}"),
            (Some(b), PointKind::Recovery) => format!("Saved by Headrail on {b}"),
            (None, _) => "Saved without a branch".into(),
        },
        note: ui::ago((p.meta.created / 1000) as i64),
        current: now == Some(p.reference.as_str()),
        ..Default::default()
    }
}
