//! Merges that git could not finish alone. Shown inside the Changes view.

use crate::dialogs::{self, Tone};
use crate::ui;
use crate::window::{App, Session};
use adw::prelude::*;
use gtk::{gio, glib};
use perch_core::RepoPath;
use perch_core::conflict::{Side, Sides};
use perch_core::repo::Operation;
use perch_core::status::{Change, Conflict, FileChange};
use std::rc::Rc;

fn name(o: Operation) -> &'static str {
    match o {
        Operation::Merge => "merge",
        Operation::Rebase => "rebase",
        Operation::CherryPick => "copy",
        Operation::Revert => "revert",
        Operation::Bisect => "search (bisect)",
    }
}

/// What happened to a file, in one sentence.
fn story(c: Conflict, s: &Sides) -> String {
    use Conflict::*;
    let (a, b) = (&s.first, &s.second);
    match c {
        BothModified => "Both sides changed the same place in this file. Which version do you want?".into(),
        BothAdded => "Both sides added a file with this name. Which one do you want?".into(),
        BothDeleted => "Both sides removed or renamed this file.".into(),
        DeletedByUs => format!("{a} deleted this file, but {b} changed it."),
        DeletedByThem => format!("{b} deleted this file, but {a} changed it."),
        AddedByUs => format!("Only {a} has this file."),
        AddedByThem => format!("Only {b} has this file."),
    }
}

impl App {
    pub fn show_merge_bar(&self, s: &Session) {
        let st = s.status.borrow();
        let n = st.conflicts();
        let c = &self.changes;
        let op = st.operation;
        c.merge_bar.set_visible(op.is_some() || n > 0);
        c.form.set_visible(op.is_none());
        let what = op.map_or("stash", name);
        c.merge_text.set_text(&match (op, n) {
            (Some(Operation::Bisect), _) => {
                "Git is searching for a bad commit (bisect). Finish that in the terminal.".to_owned()
            }
            (_, 0) => format!("The {what} is ready. Check the files, then finish it."),
            (_, n) => format!("The {what} needs your help: {} could not be combined.", ui::count(n, "file", "files")),
        });
        let can = op.is_some() && op != Some(Operation::Bisect);
        c.merge_go.set_label(&format!("Finish the {what}"));
        c.merge_go.set_visible(can);
        c.merge_go.set_sensitive(n == 0 && !self.is_busy());
        c.merge_stop.set_visible(can);
    }

    /// Buttons to settle a conflict, above the diff.
    pub fn show_conflict(self: &Rc<Self>, p: &RepoPath) {
        let pane = &self.changes.pane;
        pane.clear_notes();
        let Some(s) = self.session() else { return };
        let Some(f) = s.files().iter().find(|f| f.path == *p).cloned() else { return };
        let Change::Conflicted(c) = f.change else { return };
        let facts = s.facts.borrow();
        let Some(sides) = &facts.sides else { return };
        let b = ui::column(8);
        b.add_css_class("note");
        b.append(&ui::text(&story(c, sides), &["heading"]));
        let line = gtk::FlowBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .column_spacing(6)
            .row_spacing(6)
            .max_children_per_line(4)
            .halign(gtk::Align::Start)
            .build();
        for (side, who) in [(Side::First, &sides.first), (Side::Second, &sides.second)] {
            let deletes = side.deletes(c);
            let text = if deletes { format!("Delete it, like {who}") } else { format!("Use {who}") };
            let f = f.clone();
            line.append(&self.settle_button(&text, move |app| ui::spawn(app.clone().take_side(f.clone(), side))));
        }
        line.append(&self.settle_button("Edit it myself", |app| {
            gio::prelude::ActionGroupExt::activate_action(&app.window, "file-edit", None);
        }));
        line.append(&self.settle_button("It is settled", move |app| ui::spawn(app.clone().settle(f.clone()))));
        b.append(&line);
        pane.notes.append(&b);
    }

    fn settle_button(self: &Rc<Self>, text: &str, then: impl Fn(&Rc<Self>) + 'static) -> gtk::Button {
        let b = gtk::Button::with_label(text);
        b.connect_clicked(glib::clone!(
            #[weak(rename_to = app)]
            self,
            move |_| then(&app)
        ));
        b
    }

    async fn take_side(self: Rc<Self>, f: FileChange, side: Side) {
        let path = f.path.clone();
        match self.act("Choosing a version", move |r, cache, cancel, _| r.choose_side(&f, side, cache, cancel)).await {
            Ok(point) => {
                let app = self.clone();
                self.toast_action("Settled", "Undo", move || {
                    let (app, point, path) = (app.clone(), point.clone(), path.clone());
                    ui::spawn(async move {
                        let r = app.act("Opening it again", move |r, cache, cancel, _| {
                            r.reopen_conflict(&path, &point, cache, cancel)
                        });
                        if let Err(e) = r.await {
                            dialogs::show_error(&app, &e).await;
                        }
                    });
                });
            }
            Err(e) => dialogs::show_error(&self, &e).await,
        }
    }

    /// The user edited the file and says that it is fine now.
    async fn settle(self: Rc<Self>, f: FileChange) {
        let Some(s) = self.session() else { return };
        let (repo, g) = (s.repo.clone(), f.clone());
        let marks = ui::blocking(move || repo.has_conflict_marks(&g)).await.unwrap_or(false);
        if marks && !dialogs::confirm(&self, "There are still conflict marks in this file", "Git wrote lines that start with <<<<<<< and >>>>>>> around both versions. They usually have to go before the file works again.", "Settle it anyway", Tone::Danger).await {
            return;
        }
        match self.act("Settling", move |r, _, _, _| r.mark_solved(&f)).await {
            Ok(()) => self.toast("Settled"),
            Err(e) => dialogs::show_error(&self, &e).await,
        }
    }

    pub async fn continue_merge(self: Rc<Self>) {
        match self.act("Finishing", |r, _, cancel, on_line| r.continue_operation(cancel, on_line)).await {
            Ok(true) => self.toast("Done"),
            Ok(false) => self.toast("On to the next commit. It needs your help as well."),
            Err(e) => dialogs::show_error(&self, &e).await,
        }
    }

    pub async fn abort_merge(self: Rc<Self>) {
        let Some(op) = self.session().and_then(|s| s.status.borrow().operation) else { return };
        let body = "Everything goes back to how it was before it started. Perch saves the current state first, so what you settled so far is not lost.";
        if !dialogs::confirm(&self, &format!("Stop the {}?", name(op)), body, "Stop it", Tone::Danger).await {
            return;
        }
        match self.act("Stopping", |r, cache, cancel, _| r.abort_operation(cache, cancel)).await {
            Ok(_) => self.toast("Stopped. Everything is as it was before."),
            Err(e) => dialogs::show_error(&self, &e).await,
        }
    }
}
