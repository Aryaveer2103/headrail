//! The Changes view: choose files, blocks and lines, and commit them.

use crate::dialogs::{self, Tone};
use crate::diff_pane::{DiffPane, images};
use crate::diff_view::{BlockDo, Purpose};
use crate::file_list::{FileList, FileRow, Tick, show_counts};
use crate::glyph;
use crate::shell::Split;
use crate::ui;
use crate::window::{App, Facts, Session};
use adw::prelude::*;
use gtk::{gdk, gio, glib};
use headrail_core::commit::Pick;
use headrail_core::conflict::Side;
use headrail_core::diff::{Content, HUGE, LARGE, LineKind, TextDiff};
use headrail_core::status::{Change, FileChange};
use headrail_core::sync::web_url;
use headrail_core::{Cancel, Kind, RepoPath};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

/// What of a file goes into the commit. Files without an entry go in whole.
#[derive(Clone)]
enum Choice {
    None,
    Lines(Arc<TextDiff>, Vec<bool>),
}

/// A diff and which of its lines are wanted.
pub type Lines = (Arc<TextDiff>, Vec<bool>);

pub struct Changes {
    pub split: Rc<Split>,
    pub side: gtk::Box,
    pub pane: DiffPane,
    pub list: FileList,
    pub search: gtk::SearchEntry,
    pub summary: gtk::Entry,
    length: gtk::Label,
    message: gtk::TextView,
    head: gtk::Box,
    title: gtk::Label,
    counts: gtk::Label,
    all: gtk::CheckButton,
    amend: gtk::CheckButton,
    commit: gtk::Button,
    stack: gtk::Stack,
    empty: gtk::Label,
    pub form: gtk::Box,
    pub merge_bar: gtk::Box,
    pub merge_text: gtk::Label,
    pub merge_go: gtk::Button,
    pub merge_stop: gtk::Button,
    /// Added and deleted lines of each file. They arrive after the list.
    lines: RefCell<HashMap<RepoPath, (usize, usize)>>,
    counting: RefCell<Cancel>,
    choices: RefCell<HashMap<RepoPath, Choice>>,
    loading: RefCell<Cancel>,
    /// Large files that the user asked to see anyway.
    huge: RefCell<Option<RepoPath>>,
    menu_file: RefCell<Option<RepoPath>>,
    updating: Cell<bool>,
}

impl Changes {
    pub fn new() -> Self {
        let list = FileList::new("Changed files", "Commit this file");
        let all = gtk::CheckButton::builder()
            .active(true)
            .tooltip_text("Commit all files")
            .valign(gtk::Align::Center)
            .build();
        ui::name(&all, "Commit all files");
        let title = ui::label("", &["b"]);
        title.set_hexpand(true);
        let counts = ui::label("", &["m"]);
        let head = ui::row(8);
        head.add_css_class("head");
        head.append(&all);
        head.append(&title);
        head.append(&counts);
        let search = search_field("Filter files");
        let bar = ui::row(0);
        bar.add_css_class("filter");
        bar.append(&search);

        let empty = ui::text("", &["empty"]);
        empty.set_valign(gtk::Align::Start);
        let stack = gtk::Stack::builder().vexpand(true).build();
        stack.add_named(&empty, Some("empty"));
        stack.add_named(&list.root, Some("list"));

        let what = ui::label("Commit message", &["dim"]);
        what.set_hexpand(true);
        let length = ui::label("", &["m", "faint", "small"]);
        let line = ui::row(8);
        line.append(&what);
        line.append(&length);
        let summary = gtk::Entry::builder().placeholder_text("Summary").build();
        ui::name(&summary, "Commit message, summary");
        let message = gtk::TextView::builder()
            .wrap_mode(gtk::WrapMode::WordChar)
            .accepts_tab(false)
            .css_classes(["message"])
            .build();
        ui::name(&message, "Commit message, description");
        let hint = ui::label("Description", &["placeholder"]);
        hint.set_can_target(false);
        hint.set_valign(gtk::Align::Start);
        hint.set_margin_start(9);
        hint.set_margin_top(7);
        let scroll = gtk::ScrolledWindow::builder()
            .child(&message)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .min_content_height(84)
            .max_content_height(180)
            .propagate_natural_height(true)
            .build();
        let over = gtk::Overlay::builder().child(&scroll).css_classes(["field", "area"]).build();
        over.add_overlay(&hint);
        message.buffer().connect_changed(move |b| hint.set_visible(b.char_count() == 0));
        let amend = gtk::CheckButton::builder()
            .label("Amend last commit")
            .tooltip_text("Put these changes into the last commit instead of a new one")
            .css_classes(["dim"])
            .build();
        amend.set_hexpand(true);
        let commit = gtk::Button::builder().css_classes(["suggested-action"]).label("Commit").build();
        let last = ui::row(8);
        last.set_margin_top(2);
        last.append(&amend);
        last.append(&commit);
        let form = ui::column(6);
        form.add_css_class("commit-box");
        form.append(&line);
        form.append(&summary);
        form.append(&over);
        form.append(&last);

        let merge_text = ui::text("", &[]);
        let merge_go = gtk::Button::builder().action_name("win.continue").css_classes(["suggested-action"]).build();
        let merge_stop = gtk::Button::builder().label("Abort\u{2026}").action_name("win.abort").build();
        let merge_buttons = ui::row(6);
        merge_buttons.append(&merge_go);
        merge_buttons.append(&merge_stop);
        let merge_bar = ui::column(8);
        merge_bar.add_css_class("merge-bar");
        merge_bar.append(&merge_text);
        merge_bar.append(&merge_buttons);

        let side = ui::column(0);
        side.append(&head);
        side.append(&merge_bar);
        side.append(&bar);
        side.append(&stack);
        side.append(&form);

        let pane = DiffPane::new(Purpose::Commit);
        pane.tools.append(
            &gtk::Button::builder()
                .label("Open in editor")
                .action_name("win.file-edit")
                .css_classes(["txt"])
                .valign(gtk::Align::Center)
                .build(),
        );
        let more = gtk::MenuButton::builder()
            .child(&glyph::new("more", 14))
            .menu_model(&file_menu(&[
                ("Stash file", "win.file-aside"),
                ("Discard changes\u{2026}", "win.file-discard"),
            ]))
            .tooltip_text("More for this file")
            .valign(gtk::Align::Center)
            .css_classes(["sq"])
            .build();
        ui::name(&more, "More for this file");
        pane.tools.append(&more);
        let split = Split::new(&side, &pane.root, &pane.back);
        Self {
            split,
            side,
            pane,
            list,
            search,
            summary,
            length,
            message,
            head,
            title,
            counts,
            all,
            amend,
            commit,
            stack,
            empty,
            form,
            merge_bar,
            merge_text,
            merge_go,
            merge_stop,
            lines: RefCell::default(),
            counting: RefCell::default(),
            choices: RefCell::default(),
            loading: RefCell::default(),
            huge: RefCell::default(),
            menu_file: RefCell::default(),
            updating: Cell::new(false),
        }
    }

    fn text(&self) -> String {
        let b = self.message.buffer();
        let more = b.text(&b.start_iter(), &b.end_iter(), false);
        let (one, more) = (self.summary.text(), more.trim_end().to_owned());
        if more.trim().is_empty() { one.trim().to_owned() } else { format!("{}\n\n{more}", one.trim()) }
    }

    fn set_text(&self, message: &str) {
        let (one, more) = message.split_once('\n').unwrap_or((message, ""));
        self.summary.set_text(one.trim());
        self.message.buffer().set_text(more.trim());
    }

    /// Fills in a message, but never over one that somebody typed.
    pub fn offer_message(&self, message: &str) {
        if self.text().is_empty() {
            self.set_text(message);
        }
    }

    /// Empties the box again if nobody changed what `offer_message` put there.
    pub fn take_message_back(&self, message: &str) {
        if !message.is_empty() && self.text() == message.trim() {
            self.set_text("");
        }
    }

    pub fn reset(&self) {
        self.choices.borrow_mut().clear();
        self.loading.replace(Cancel::new()).cancel();
        self.huge.replace(None);
        self.search.set_text("");
        self.amend.set_active(false);
        self.set_text("");
        self.list.set_rows(Vec::new());
        self.counting.replace(Cancel::new()).cancel();
        self.lines.borrow_mut().clear();
        self.split.leave();
        self.pane.say("");
    }

    /// The file for file actions: the one under the menu, or the selected one.
    pub fn target(&self) -> Option<RepoPath> {
        self.menu_file.take().or_else(|| self.pane.shown())
    }

    /// Everything that is ticked.
    pub fn picks(&self, files: &[FileChange]) -> Vec<(FileChange, Option<Lines>)> {
        let m = self.choices.borrow();
        files
            .iter()
            .filter(|f| can_commit(f))
            .filter_map(|f| match m.get(&f.path) {
                None => Some((f.clone(), None)),
                Some(Choice::None) => None,
                Some(Choice::Lines(d, on)) => Some((f.clone(), Some((d.clone(), on.clone())))),
            })
            .collect()
    }

    /// The chosen lines are used up. Those that stayed out are still wanted
    /// later: tick them again.
    pub fn forget_lines(&self) {
        self.choices.borrow_mut().retain(|_, x| matches!(x, Choice::None));
    }

    fn tick(&self, p: &RepoPath) -> Tick {
        match self.choices.borrow().get(p) {
            None => Tick::On,
            Some(Choice::None) => Tick::Off,
            Some(Choice::Lines(..)) => Tick::Some,
        }
    }
}

/// Longer first lines get cut off in most places that show them.
const BEST: usize = 72;

/// With more files than this, nobody needs the lines of each one.
const MOST_COUNTED: usize = 3000;

pub fn search_field(text: &str) -> gtk::SearchEntry {
    let e = gtk::SearchEntry::builder().placeholder_text(text).hexpand(true).build();
    ui::name(&e, text);
    // The words in the empty field say what it does.
    if let Some(icon) = e.first_child().and_downcast::<gtk::Image>() {
        icon.set_visible(false);
    }
    e
}

/// What can be done with a file, and at the end what puts changes away.
pub fn file_menu(last: &[(&str, &str)]) -> gio::Menu {
    let m = gio::Menu::new();
    m.append(Some("Open in editor"), Some("win.file-edit"));
    m.append(Some("Show in file manager"), Some("win.file-folder"));
    m.append(Some("Copy path"), Some("win.file-copy-path"));
    let end = gio::Menu::new();
    for (text, action) in last {
        end.append(Some(text), Some(action));
    }
    m.append_section(None, &end);
    m
}

fn can_commit(f: &FileChange) -> bool {
    f.unsupported.is_none() && !matches!(f.change, Change::Conflicted(_))
}

/// Finds the chosen lines again after the file changed. Lines that were not
/// there before stay out, because the user has not seen them yet.
fn carry_over(old: &TextDiff, on: &[bool], new: &TextDiff) -> Vec<bool> {
    let mut known: HashMap<(LineKind, &[u8]), Vec<bool>> = HashMap::new();
    for (i, l) in old.lines.iter().enumerate().rev() {
        if l.kind != LineKind::Context {
            known.entry((l.kind, old.bytes(i))).or_default().push(on[i]);
        }
    }
    new.lines
        .iter()
        .enumerate()
        .map(|(i, l)| {
            l.kind != LineKind::Context && known.get_mut(&(l.kind, new.bytes(i))).and_then(Vec::pop).unwrap_or(false)
        })
        .collect()
}

impl App {
    pub fn connect_changes(self: &Rc<Self>) {
        let c = &self.changes;
        c.list.connect_selected(glib::clone!(
            #[weak(rename_to = app)]
            self,
            move |p| app.show_change(p)
        ));
        c.list.connect_ticked(glib::clone!(
            #[weak(rename_to = app)]
            self,
            move |p| {
                let on = app.changes.tick(p) != Tick::On;
                app.choose_file(p, on);
            }
        ));
        c.list.connect_activated(glib::clone!(
            #[weak(rename_to = app)]
            self,
            move |_| {
                app.changes.split.enter();
                app.changes.pane.view.list().grab_focus();
            }
        ));
        c.list.connect_clicked(glib::clone!(
            #[weak(rename_to = app)]
            self,
            move |_| app.changes.split.enter_if_narrow()
        ));
        c.list.connect_menu(glib::clone!(
            #[weak(rename_to = app)]
            self,
            move |p, w, at| {
                app.changes.menu_file.replace(Some(p.clone()));
                app.file_menu(w, at);
            }
        ));
        c.search.connect_search_changed(glib::clone!(
            #[weak(rename_to = app)]
            self,
            move |s| {
                app.changes.list.set_filter(&s.text());
                app.show_list_or_hint();
            }
        ));
        c.all.connect_toggled(glib::clone!(
            #[weak(rename_to = app)]
            self,
            move |b| {
                if app.changes.updating.get() {
                    return;
                }
                let Some(s) = app.session() else { return };
                let files = s.files();
                {
                    let mut m = app.changes.choices.borrow_mut();
                    m.clear();
                    if !b.is_active() {
                        m.extend(files.iter().map(|f| (f.path.clone(), Choice::None)));
                    }
                }
                app.changes_ticks_to_diff();
                app.update_changes();
            }
        ));
        c.pane.view.connect_changed(glib::clone!(
            #[weak(rename_to = app)]
            self,
            move || app.lines_chosen()
        ));
        c.pane.view.connect_block(glib::clone!(
            #[weak(rename_to = app)]
            self,
            move |what, block| {
                let lines = app.changes.pane.view.block_range(block);
                match what {
                    BlockDo::Stash => ui::spawn(async move { app.stash_lines(lines).await }),
                    BlockDo::Discard => ui::spawn(async move { app.discard_lines(lines).await }),
                    BlockDo::Ours => ui::spawn(async move { app.take_side_in(block, Side::First).await }),
                    BlockDo::Theirs => ui::spawn(async move { app.take_side_in(block, Side::Second).await }),
                    BlockDo::Edit => app.run("file-edit"),
                    BlockDo::Reviewed => {}
                }
            }
        ));
        c.pane.load_anyway.connect_clicked(glib::clone!(
            #[weak(rename_to = app)]
            self,
            move |_| {
                if let Some(p) = app.changes.pane.shown() {
                    app.changes.huge.replace(Some(p.clone()));
                    app.show_change(&p);
                }
            }
        ));
        c.summary.connect_changed(glib::clone!(
            #[weak(rename_to = app)]
            self,
            move |e| {
                let n = e.text().chars().count();
                app.changes.length.set_text(&if n == 0 { String::new() } else { format!("{n}/{BEST}") });
                app.changes.length.set_css_classes(&["m", if n > BEST { "warn" } else { "faint" }, "small"]);
                app.update_commit_button();
            }
        ));
        c.amend.connect_toggled(glib::clone!(
            #[weak(rename_to = app)]
            self,
            move |b| {
                if b.is_active()
                    && app.changes.text().is_empty()
                    && let Some(last) = app.session().and_then(|s| s.facts.borrow().last.clone())
                {
                    app.changes.set_text(&format!("{}\n{}", last.subject, last.body));
                }
                app.update_commit_button();
            }
        ));
        c.commit.connect_clicked(glib::clone!(
            #[weak(rename_to = app)]
            self,
            move |_| ui::spawn(async move { app.commit().await })
        ));
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        keys.connect_key_pressed(glib::clone!(
            #[weak(rename_to = app)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, key, _, mods| {
                if matches!(key, gdk::Key::Return | gdk::Key::KP_Enter)
                    && mods.contains(gdk::ModifierType::CONTROL_MASK)
                {
                    app.changes.commit.emit_clicked();
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            }
        ));
        c.side.add_controller(keys);
    }

    fn choose_file(self: &Rc<Self>, p: &RepoPath, on: bool) {
        {
            let mut m = self.changes.choices.borrow_mut();
            if on {
                m.remove(p);
            } else {
                m.insert(p.clone(), Choice::None);
            }
        }
        self.changes_ticks_to_diff();
        self.update_changes();
    }

    /// Lines were ticked in the diff.
    fn lines_chosen(self: &Rc<Self>) {
        let c = &self.changes;
        let (Some(p), Some(d)) = (c.pane.shown(), c.pane.view.diff()) else {
            return;
        };
        let on = c.pane.view.chosen();
        let total = d.lines.iter().filter(|l| l.kind != LineKind::Context).count();
        let n = on.iter().filter(|x| **x).count();
        {
            let mut m = c.choices.borrow_mut();
            match n {
                0 => drop(m.insert(p, Choice::None)),
                n if n == total => drop(m.remove(&p)),
                _ => drop(m.insert(p, Choice::Lines(d, on))),
            }
        }
        self.update_changes();
    }

    /// Shows the choice for the current file in the diff.
    fn changes_ticks_to_diff(&self) {
        let c = &self.changes;
        let (Some(p), Some(d)) = (c.pane.shown(), c.pane.view.diff()) else {
            return;
        };
        let mut m = c.choices.borrow_mut();
        let on = match m.get(&p) {
            None => Vec::new(),
            Some(Choice::None) => vec![false; d.lines.len()],
            Some(Choice::Lines(old, on)) => {
                let on = if Arc::ptr_eq(old, &d) { on.clone() } else { carry_over(old, on, &d) };
                let any = on.iter().any(|x| *x);
                m.insert(p, if any { Choice::Lines(d, on.clone()) } else { Choice::None });
                on
            }
        };
        c.pane.view.set_chosen(on);
    }

    pub fn show_change(self: &Rc<Self>, p: &RepoPath) {
        let c = &self.changes;
        let Some(s) = self.session() else { return };
        let Some(f) = s.files().iter().find(|f| f.path == *p).cloned() else {
            return;
        };
        let cancel = Cancel::new();
        c.loading.replace(cancel.clone()).cancel();
        let limit = if c.huge.borrow().as_ref() == Some(p) { HUGE } else { LARGE };
        let (repo, p, stop) = (s.repo.clone(), p.clone(), cancel.clone());
        let conflict = matches!(f.change, Change::Conflicted(_));
        ui::spawn(glib::clone!(
            #[weak(rename_to = app)]
            self,
            async move {
                let r = match f.unsupported {
                    Some(why) => Err(headrail_core::Error::unsupported(why)),
                    None => {
                        ui::blocking(move || {
                            #[cfg(debug_assertions)]
                            crate::testing::slow_diff();
                            let d = repo.diff_file(&f, limit, &stop)?;
                            let i = images(&f.path, &d, || repo.change_pictures(&f));
                            Ok((d, i))
                        })
                        .await
                    }
                };
                if cancel.is_cancelled() {
                    return;
                }
                let pane = &app.changes.pane;
                match r {
                    Ok((d, i)) => {
                        // The same diff again: leave everything alone.
                        if pane.shown().as_ref() == Some(&p)
                            && let (Content::Text(new), Some(old)) = (&d.content, pane.view.diff())
                            && *old == *new
                        {
                            return;
                        }
                        pane.view.set_purpose(if conflict { Purpose::Conflict } else { Purpose::Commit });
                        let same = matches!(d.content, Content::Same);
                        pane.show(&p, d);
                        if conflict && same {
                            pane.nothing_to_compare();
                        }
                        if let Some(i) = i {
                            pane.show_images(i);
                        }
                        app.show_conflict(&p);
                        app.changes_ticks_to_diff();
                        app.update_changes();
                    }
                    Err(e) if e.kind == Kind::Cancelled => {}
                    Err(e) => {
                        pane.show_error(&p, &e);
                        app.show_conflict(&p);
                    }
                }
            }
        ));
    }

    /// New facts from git arrived.
    pub fn refresh_changes(self: &Rc<Self>, s: &Session) {
        let c = &self.changes;
        let files = s.files();
        c.choices.borrow_mut().retain(|p, _| files.iter().any(|f| f.path == *p));
        self.update_changes();
        self.count_lines(s);
        // First what was clicked. Its diff may still be on the way.
        let there = |p: &RepoPath| files.iter().any(|f| f.path == *p);
        let shown = c.list.current().filter(there).or_else(|| c.pane.shown().filter(there));
        match shown.or_else(|| c.list.first()) {
            Some(p) => {
                c.list.select(&p);
                self.show_change(&p);
            }
            None if files.is_empty() => {
                c.loading.replace(Cancel::new()).cancel();
                c.split.leave();
                c.pane.say(if s.facts.borrow().last.is_none() {
                    "This repo is empty. Add a file to its folder, then commit it here."
                } else {
                    "Everything is committed."
                });
            }
            None => c.pane.say(""),
        }
    }

    /// Added and deleted lines for the list, away from the interface thread.
    fn count_lines(self: &Rc<Self>, s: &Session) {
        let cancel = Cancel::new();
        self.changes.counting.replace(cancel.clone()).cancel();
        let files = s.files().to_vec();
        if files.is_empty() || files.len() > MOST_COUNTED {
            self.changes.lines.borrow_mut().clear();
            return;
        }
        let (repo, stop) = (s.repo.clone(), cancel.clone());
        ui::spawn(glib::clone!(
            #[weak(rename_to = app)]
            self,
            async move {
                let r = ui::blocking(move || {
                    let n = repo.line_counts(&files, LARGE, &stop)?;
                    Ok(files.into_iter().zip(n).filter_map(|(f, n)| Some((f.path, n?))).collect::<HashMap<_, _>>())
                });
                if let Ok(lines) = r.await
                    && !cancel.is_cancelled()
                    && app.changes.lines.replace(lines.clone()) != lines
                {
                    app.update_changes();
                }
            }
        ));
    }

    fn show_list_or_hint(&self) {
        let c = &self.changes;
        let n = self.session().map_or(0, |s| s.files().len());
        c.empty.set_text(&match n {
            0 => "No changes.".to_owned(),
            1 => "No match. 1 changed file is hidden.".to_owned(),
            n => format!("No match. {n} changed files are hidden."),
        });
        c.stack.set_visible_child_name(if c.list.first().is_some() { "list" } else { "empty" });
    }

    fn update_changes(self: &Rc<Self>) {
        let c = &self.changes;
        let Some(s) = self.session() else { return };
        let files = s.files();
        let lines = c.lines.borrow();
        let mut rows: Vec<FileRow> = files
            .iter()
            .map(|f| FileRow {
                tick: can_commit(f).then(|| c.tick(&f.path)),
                counts: lines.get(&f.path).copied(),
                ..FileRow::new(f.path.clone(), f.change.into())
            })
            .collect();
        rows.sort_by(|a, b| a.place().cmp(&b.place()));
        let sum = rows.iter().filter_map(|r| r.counts).fold((0, 0), |a, b| (a.0 + b.0, a.1 + b.1));
        drop(lines);
        c.head.set_visible(!rows.is_empty());
        c.title.set_text(&ui::count(rows.len(), "changed file", "changed files"));
        show_counts(&c.counts, sum.0, sum.1);
        c.counts.set_visible(sum != (0, 0));
        c.list.set_rows(rows);
        self.show_list_or_hint();
        let ticks: Vec<Tick> = files.iter().filter(|f| can_commit(f)).map(|f| c.tick(&f.path)).collect();
        c.updating.set(true);
        let all = ticks.iter().all(|t| *t == Tick::On);
        let none = ticks.iter().all(|t| *t == Tick::Off);
        c.all.set_active(all);
        c.all.set_inconsistent(!all && !none);
        c.all.set_sensitive(!ticks.is_empty());
        c.updating.set(false);
        self.show_chosen();
        let facts = s.facts.borrow();
        self.show_merge_bar(&s);
        c.amend.set_visible(facts.last.is_some() && s.status.borrow().operation.is_none());
        drop(facts);
        self.update_commit_button();
    }

    /// "10 of 15 lines selected", when it is not simply all of them.
    fn show_chosen(&self) {
        let c = &self.changes;
        let Some(d) = c.pane.view.diff().filter(|_| c.pane.view.purpose() == Purpose::Commit) else { return };
        let total = d.lines.iter().filter(|l| l.kind != LineKind::Context).count();
        let n = c.pane.view.chosen().iter().filter(|x| **x).count();
        c.pane.about.set_text(&if n == total { String::new() } else { format!("{n} of {total} lines selected") });
    }

    pub fn update_commit_button(&self) {
        let c = &self.changes;
        let Some(s) = self.session() else { return };
        let st = s.status.borrow();
        let n = st.files.iter().filter(|f| can_commit(f) && c.tick(&f.path) != Tick::Off).count();
        let to = st.branch().map(|b| format!(" to {b}")).unwrap_or_default();
        let amend = c.amend.is_active();
        let what = match (amend, n) {
            (true, _) => "Amend last commit".to_owned(),
            (false, 0) => format!("Commit{to}"),
            (false, n) => format!("Commit {n}{to}"),
        };
        let l = ui::label(&what, &[]);
        l.set_halign(gtk::Align::Center);
        c.commit.set_child(Some(&l));
        let files = ui::count(n, "file", "files");
        let long = if amend { what } else { format!("Commit {files}{to}") };
        ui::name(&c.commit, &long);
        let ready = (n > 0 || amend)
            && !c.summary.text().trim().is_empty()
            && st.conflicts() == 0
            && st.operation.is_none()
            && !self.is_busy();
        c.commit.set_sensitive(ready);
        let why = if st.operation.is_some() {
            "Finish what git is in the middle of first".to_owned()
        } else if n == 0 && !amend {
            "Tick at least one file".to_owned()
        } else if c.summary.text().trim().is_empty() {
            "Write a summary first".to_owned()
        } else {
            format!("{long} (Ctrl+Enter)")
        };
        c.commit.set_tooltip_text(Some(&why));
    }

    async fn commit(self: Rc<Self>) {
        let c = &self.changes;
        let Some(s) = self.session() else { return };
        if !c.commit.is_sensitive() {
            return;
        }
        let amend = c.amend.is_active();
        if amend && s.facts.borrow().last_is_pushed && !dialogs::confirm(&self, "This commit is already on the server", "Amending it here means the server has another version. You would have to force push, and others may already have the old one.", "Amend anyway", Tone::Danger).await {
            return;
        }
        if s.facts.borrow().no_identity && !dialogs::identity(&self).await {
            return;
        }
        let picks = c.picks(&s.files());
        let text = c.text();
        let r = self
            .act("Committing", move |repo, cache, cancel, on_line| {
                let picks: Vec<Pick<'_>> = picks
                    .iter()
                    .map(|(file, l)| Pick { file, lines: l.as_ref().map(|(d, on)| (&**d, on.as_slice())) })
                    .collect();
                repo.commit(&picks, &text, amend, cache, cancel, on_line)
            })
            .await;
        match r {
            Ok(_) => {
                c.set_text("");
                c.amend.set_active(false);
                c.forget_lines();
                if amend {
                    self.toast("Amended the last commit");
                } else {
                    let app = Rc::downgrade(&self);
                    self.toast_action("Committed", "Undo", move || {
                        if let Some(app) = app.upgrade() {
                            ui::spawn(app.undo_commit());
                        }
                    });
                }
            }
            Err(e) if e.kind == Kind::IdentityMissing => {
                if dialogs::identity(&self).await {
                    self.refresh();
                }
            }
            Err(e) => dialogs::show_error(&self, &e).await,
        }
    }

    pub async fn undo_commit(self: Rc<Self>) {
        let Some(s) = self.session() else { return };
        if !s.facts.borrow().can_undo {
            self.toast("There is no commit to undo. A pushed commit stays.");
            return;
        }
        match self.act("Undoing the commit", |r, cache, cancel, _| r.undo_last_commit(cache, cancel)).await {
            Ok((message, _)) => {
                // Something that was typed already must not get lost.
                let typed = self.changes.text();
                let both = if typed.is_empty() { message } else { format!("{typed}\n\n{message}") };
                self.changes.set_text(&both);
                self.show_view("changes");
                self.toast("Undid the commit. Its changes are here again.");
            }
            Err(e) => dialogs::show_error(&self, &e).await,
        }
    }

    pub async fn discard_file(self: Rc<Self>) {
        let Some(p) = self.changes.target() else {
            return;
        };
        self.discard(Some(p)).await;
    }

    /// Discards one file, or all of them. A recovery point comes first.
    pub async fn discard(self: Rc<Self>, one: Option<RepoPath>) {
        let Some(s) = self.session() else { return };
        let files: Vec<FileChange> = s
            .files()
            .iter()
            .filter(|f| one.as_ref().is_none_or(|p| f.path == *p))
            .filter(|f| can_commit(f))
            .cloned()
            .collect();
        let Some(first) = files.first() else { return };
        let title = if one.is_some() {
            format!("Discard the changes in \u{201c}{}\u{201d}?", first.path.file_name())
        } else {
            format!("Discard the changes in {}?", ui::count(files.len(), "file", "files"))
        };
        let new = files.iter().filter(|f| f.change == Change::New).count();
        let mut body = "Your files go back to the last commit.".to_owned();
        if new > 0 {
            body.push_str(if new == 1 && files.len() == 1 {
                " This file is new, so it is deleted."
            } else {
                " New files are deleted."
            });
        }
        body.push_str(" Headrail saves a recovery point first, so you can get everything back.");
        if !dialogs::confirm(&self, &title, &body, "Discard", Tone::Danger).await {
            return;
        }
        let r = self.act("Discarding changes", move |r, cache, cancel, _| r.discard_files(&files, cache, cancel)).await;
        self.after_discard(r).await;
    }

    async fn after_discard(self: &Rc<Self>, r: headrail_core::Result<headrail_core::snapshot::Point>) {
        match r {
            Ok(point) => self.toast_undo("Changes discarded", point),
            Err(e) => dialogs::show_error(self, &e).await,
        }
    }

    async fn stash_lines(self: Rc<Self>, lines: std::ops::Range<usize>) {
        let c = &self.changes;
        let Some(s) = self.session() else { return };
        let (Some(p), Some(d)) = (c.pane.shown(), c.pane.view.diff()) else { return };
        let Some(f) = s.files().iter().find(|f| f.path == p).cloned() else { return };
        let name = format!("Part of {}", p.file_name());
        // A new or deleted file is one hunk, and goes aside as a whole.
        let some = (f.change == Change::Modified).then(|| {
            let on = (0..d.lines.len()).map(|i| lines.contains(&i) && d.lines[i].kind != LineKind::Context).collect();
            (d, on)
        });
        self.aside(name, Some(vec![(f, some)]), false).await;
    }

    async fn discard_lines(self: Rc<Self>, lines: std::ops::Range<usize>) {
        let c = &self.changes;
        let Some(s) = self.session() else { return };
        let (Some(p), Some(d)) = (c.pane.shown(), c.pane.view.diff()) else {
            return;
        };
        let Some(f) = s.files().iter().find(|f| f.path == p).cloned() else {
            return;
        };
        if !dialogs::confirm(
            &self,
            "Discard this hunk?",
            "These lines go back to how they were in the last commit. Headrail saves a recovery point first.",
            "Discard",
            Tone::Danger,
        )
        .await
        {
            return;
        }
        let whole = f.change != Change::Modified;
        let r = self
            .act("Discarding a hunk", move |r, cache, cancel, _| {
                if whole {
                    r.discard_files(&[f], cache, cancel)
                } else {
                    r.discard_lines(&f, &d, |i| lines.contains(&i), cache, cancel)
                }
            })
            .await;
        self.after_discard(r).await;
    }
}

/// Facts that the Changes view needs besides the status.
pub fn facts(
    repo: &headrail_core::Repo,
    st: &headrail_core::status::Status,
    cancel: &Cancel,
) -> headrail_core::Result<Facts> {
    // Each of these waits for a git program, so they wait at the same time.
    std::thread::scope(|s| {
        let last = s.spawn(|| -> headrail_core::Result<_> {
            let Some(c) = &st.commit else { return Ok((None, false)) };
            let last = repo.log(c, 0, 1, cancel)?.pop();
            let pushed = last.is_some() && repo.is_pushed(c)?;
            Ok((last, pushed))
        });
        let who = s.spawn(|| repo.identity());
        let server = || -> headrail_core::Result<_> {
            let remote = repo.default_remote()?;
            let web = remote.as_deref().and_then(|r| repo.remote_url(r)).and_then(|u| web_url(&u));
            Ok((remote, web, headrail_core::github::GitHub::of(repo)?.is_some()))
        };
        let (remote, web, github) = server()?;
        let broken =
            |_| headrail_core::Error::new(Kind::Io, "Something in Headrail went wrong while reading the repo.");
        let (last, last_is_pushed) = last.join().map_err(broken)??;
        let (name, email) = who.join().map_err(broken)?;
        Ok(Facts {
            can_undo: last.as_ref().is_some_and(|l| !l.is_merge()) && !last_is_pushed && st.operation.is_none(),
            last,
            last_is_pushed,
            no_identity: name.is_none() || email.is_none(),
            remote,
            web,
            github,
            last_fetch: repo.last_fetch(),
            sides: (st.conflicts() > 0).then(|| repo.sides()),
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use headrail_core::diff::compare;

    fn text(a: &str, b: &str) -> TextDiff {
        match compare(a.as_bytes(), b.as_bytes()) {
            Content::Text(t) => t,
            c => panic!("{c:?}"),
        }
    }

    #[test]
    fn chosen_lines_survive_an_edit_but_new_ones_stay_out() {
        let old = text("a\nb\n", "a\nX\nb\nY\n");
        let on: Vec<bool> = (0..old.lines.len()).map(|i| old.bytes(i) == b"X").collect();
        let new = text("a\nb\n", "W\na\nX\nb\nY\nX\n");
        let kept = carry_over(&old, &on, &new);
        let chosen: Vec<_> =
            (0..kept.len()).filter(|i| kept[*i]).map(|i| (new.lines[i].new, new.bytes(i).to_vec())).collect();
        assert_eq!(chosen, [(3, b"X".to_vec())]);
    }
}
