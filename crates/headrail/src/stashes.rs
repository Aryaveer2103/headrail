//! The stashes: which there are, and what is inside each.

use crate::diff_pane::DiffPane;
use crate::diff_view::Purpose;
use crate::file_list::{FileList, FileRow};
use crate::glyph;
use crate::shell::Split;
use crate::ui;
use crate::window::App;
use adw::prelude::*;
use gtk::glib;
use headrail_core::diff::LARGE;
use headrail_core::stash::{Stash, StashFile};
use headrail_core::{Cancel, Kind, RepoPath};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

pub struct Stashes {
    pub split: Rc<Split>,
    list: gtk::ListBox,
    /// `None` before the first look.
    all: RefCell<Option<Vec<Stash>>>,
    /// The commit of the one that shows.
    chosen: RefCell<Option<String>>,
    title: gtk::Label,
    note: gtk::Label,
    tools: gtk::Box,
    body: gtk::Box,
    files: FileList,
    pane: DiffPane,
    inside: RefCell<Rc<Vec<StashFile>>>,
    working: RefCell<Cancel>,
    quiet: Cell<bool>,
}

impl Stashes {
    pub fn new() -> Self {
        let list = gtk::ListBox::builder().css_classes(["plain", "problems"]).build();
        ui::name(&list, "Stashes");
        let head = ui::row(8);
        head.add_css_class("head");
        let name = ui::label("Stashes", &["b"]);
        name.set_hexpand(true);
        head.append(&name);
        let new = gtk::Button::builder().label("Stash changes").action_name("win.stash").build();
        new.set_valign(gtk::Align::Center);
        head.append(&new);
        let side = ui::column(0);
        side.append(&head);
        side.append(&ui::scroll(&list));

        let back = glyph::button("back", "Back to the list (Esc)");
        back.add_css_class("back");
        back.set_valign(gtk::Align::Center);
        let title = ui::label("", &["b"]);
        let note = ui::label("", &["dim"]);
        note.set_hexpand(true);
        let tools = ui::row(8);
        for (label, tip, class, action) in [
            ("Delete\u{2026}", "Deletes the stash without applying it", "txt", "win.stash-delete"),
            ("Apply", "Puts the changes into your files and keeps the stash", "", "win.stash-apply"),
            ("Pop", "Puts the changes into your files and removes the stash", "suggested-action", "win.stash-pop"),
        ] {
            let b = gtk::Button::builder().label(label).tooltip_text(tip).action_name(action).build();
            b.set_valign(gtk::Align::Center);
            if !class.is_empty() {
                b.add_css_class(class);
            }
            tools.append(&b);
        }
        let head = ui::row(8);
        head.add_css_class("head");
        for w in [back.upcast_ref::<gtk::Widget>(), title.upcast_ref(), note.upcast_ref(), tools.upcast_ref()] {
            head.append(w);
        }
        let files = FileList::new("Files in the stash", "");
        files.root.set_size_request(170, 120);
        let pane = DiffPane::new(Purpose::Read);
        pane.make_slim();
        pane.root.set_size_request(240, 120);
        let paned = gtk::Paned::builder()
            .start_child(&files.root)
            .end_child(&pane.root)
            .position(260)
            .resize_start_child(false)
            .shrink_start_child(false)
            .shrink_end_child(false)
            .vexpand(true)
            .build();
        let p = paned.downgrade();
        let body = ui::at_left(&paned, i32::MAX, false, move |tight| {
            let Some(p) = p.upgrade() else { return };
            p.set_orientation(if tight { gtk::Orientation::Vertical } else { gtk::Orientation::Horizontal });
            p.set_position(if tight { 170 } else { 260 });
        });
        body.set_vexpand(true);
        let main = ui::column(0);
        main.append(&head);
        main.append(&body);
        main.set_size_request(300, -1);
        let s = Self {
            split: Split::new(&side, &main, &back),
            list,
            all: RefCell::default(),
            chosen: RefCell::default(),
            title,
            note,
            tools,
            body,
            files,
            pane,
            inside: RefCell::default(),
            working: RefCell::default(),
            quiet: Cell::new(false),
        };
        s.show_nothing();
        s
    }

    fn show_nothing(&self) {
        self.working.replace(Cancel::new()).cancel();
        self.chosen.replace(None);
        self.inside.replace(Rc::default());
        self.title.set_text("");
        self.note.set_text("");
        self.tools.set_visible(false);
        self.body.set_visible(false);
        self.files.set_rows(Vec::new());
        self.pane.say("");
    }

    pub fn reset(&self) {
        self.show_nothing();
        self.all.replace(None);
        self.quiet.set(true);
        self.list.remove_all();
        self.quiet.set(false);
        self.split.leave();
    }

    pub fn set_narrow(&self, narrow: bool) {
        // The buttons need the room. The list says the same.
        self.note.set_visible(!narrow);
        self.title.set_hexpand(narrow);
    }

    pub fn target(&self) -> Option<Stash> {
        let id = self.chosen.borrow().clone()?;
        self.all.borrow().as_ref()?.iter().find(|s| s.commit == id).cloned()
    }
}

fn place(s: &Stash) -> String {
    match &s.branch {
        Some(b) => format!("{b}, {}", ui::ago_short(s.when)),
        None => ui::ago_short(s.when),
    }
}

impl App {
    pub fn connect_stashes(self: &Rc<Self>) {
        self.stashes.list.connect_row_selected(glib::clone!(
            #[weak(rename_to = app)]
            self,
            move |_, row| {
                let v = &app.stashes;
                if v.quiet.get() {
                    return;
                }
                let Some(at) = row.map(|r| r.index() as usize) else { return };
                let id = v.all.borrow().as_ref().and_then(|l| l.get(at)).map(|s| s.commit.clone());
                if id.is_some() && *v.chosen.borrow() != id {
                    v.chosen.replace(id);
                    app.show_stash();
                }
            }
        ));
        self.stashes.list.connect_row_activated(glib::clone!(
            #[weak(rename_to = app)]
            self,
            move |_, _| app.stashes.split.enter_if_narrow()
        ));
        self.stashes.files.connect_selected(glib::clone!(
            #[weak(rename_to = app)]
            self,
            move |p| app.show_stash_file(p)
        ));
    }

    /// Reads the list again. Only while the screen shows.
    pub fn refresh_stashes(self: &Rc<Self>) {
        let Some(s) = self.session() else { return };
        if !self.is_showing("stashes") {
            return;
        }
        ui::spawn(glib::clone!(
            #[weak(rename_to = app)]
            self,
            async move {
                let repo = s.repo.clone();
                let r = ui::blocking(move || repo.stashes()).await;
                if !app.is_current(&s) {
                    return;
                }
                let v = &app.stashes;
                let list = match r {
                    Ok(l) => l,
                    Err(e) => return app.toast(&e.message),
                };
                if v.all.borrow().as_ref() == Some(&list) {
                    return;
                }
                v.quiet.set(true);
                let had_focus = v.list.focus_child().is_some();
                v.list.remove_all();
                for x in &list {
                    let b = ui::item(&x.title, &place(x));
                    let row = gtk::ListBoxRow::builder().child(&b).tooltip_text(&x.title).build();
                    ui::name(&row, &format!("{}, {}", x.title, place(x)));
                    v.list.append(&row);
                }
                if list.is_empty() {
                    v.list.append(&ui::note_row("No stashes"));
                }
                let before = v.chosen.borrow().clone();
                let at = before.as_ref().and_then(|id| list.iter().position(|x| x.commit == *id));
                let now = at.or((!list.is_empty()).then_some(0));
                let row = now.and_then(|i| v.list.row_at_index(i as i32));
                v.list.select_row(row.as_ref());
                if had_focus && let Some(r) = &row {
                    r.grab_focus();
                }
                v.quiet.set(false);
                let id = now.map(|i| list[i].commit.clone());
                v.all.replace(Some(list));
                if id.is_none() {
                    v.show_nothing();
                    v.split.leave();
                } else if id != before {
                    v.chosen.replace(id);
                    app.show_stash();
                }
            }
        ));
    }

    /// Shows the files of the chosen one. Changes nothing.
    fn show_stash(self: &Rc<Self>) {
        let v = &self.stashes;
        let (Some(s), Some(st)) = (self.session(), v.target()) else { return v.show_nothing() };
        v.title.set_text(&st.title);
        v.title.set_tooltip_text(Some(&st.title));
        v.note.set_text(&place(&st));
        v.tools.set_visible(true);
        v.body.set_visible(true);
        let cancel = Cancel::new();
        v.working.replace(cancel.clone()).cancel();
        ui::spawn(glib::clone!(
            #[weak(rename_to = app)]
            self,
            async move {
                let (repo, stop) = (s.repo.clone(), cancel.clone());
                let r = ui::blocking(move || {
                    let files = repo.stash_files(&st, &stop)?;
                    let counts = repo.stash_counts(&files, &stop)?;
                    Ok((files, counts))
                })
                .await;
                if cancel.is_cancelled() {
                    return;
                }
                let v = &app.stashes;
                match r {
                    Ok((files, counts)) => {
                        let row = |f: &StashFile| {
                            let mut r = FileRow::new(f.file.path.clone(), f.file.kind.into());
                            r.counts = counts.get(&f.file.path).copied();
                            r
                        };
                        v.files.set_rows(files.iter().map(row).collect());
                        v.inside.replace(Rc::new(files));
                        match v.files.first() {
                            Some(p) => {
                                v.files.select(&p);
                                app.show_stash_file(&p);
                            }
                            None => v.pane.say("Nothing is in this stash"),
                        }
                    }
                    Err(e) => {
                        v.files.set_rows(Vec::new());
                        v.pane.say(&e.message);
                    }
                }
            }
        ));
    }

    fn show_stash_file(self: &Rc<Self>, p: &RepoPath) {
        let v = &self.stashes;
        let Some(s) = self.session() else { return };
        let Some(f) = v.inside.borrow().iter().find(|f| f.file.path == *p).cloned() else { return };
        let cancel = Cancel::new();
        v.working.replace(cancel.clone()).cancel();
        let p = p.clone();
        ui::spawn(glib::clone!(
            #[weak(rename_to = app)]
            self,
            async move {
                let (repo, stop) = (s.repo.clone(), cancel.clone());
                let r = ui::blocking(move || repo.stash_diff(&f, LARGE, &stop)).await;
                let v = &app.stashes;
                match r {
                    _ if cancel.is_cancelled() => {}
                    Ok(d) => v.pane.show(&p, d),
                    Err(e) if e.kind == Kind::Cancelled => {}
                    Err(e) => v.pane.show_error(&p, &e),
                }
            }
        ));
    }
}
