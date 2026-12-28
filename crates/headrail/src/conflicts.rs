//! Merges that git could not finish alone. Shown inside the Changes view.

use crate::dialogs::{self, Tone};
use crate::ui;
use crate::window::{App, Session};
use adw::prelude::*;
use gtk::glib;
use headrail_core::RepoPath;
use headrail_core::conflict::{Side, Sides};
use headrail_core::repo::Operation;
use headrail_core::status::{Change, Conflict, FileChange};
use std::rc::Rc;

fn name(o: Operation) -> &'static str {
    match o {
        Operation::Merge => "merge",
        Operation::Rebase => "rebase",
        Operation::CherryPick => "cherry-pick",
        Operation::Revert => "revert",
        Operation::Bisect => "bisect",
    }
}

/// Which side is the user's own work. While rebasing git swaps the two.
fn own(op: Option<Operation>) -> [Side; 2] {
    if op == Some(Operation::Rebase) { [Side::Second, Side::First] } else { [Side::First, Side::Second] }
}

/// The names of both sides without the word that says whose it is.
fn names(op: Option<Operation>, s: &Sides) -> [String; 2] {
    let short = |n: &str| n.trim_end_matches(" (yours)").trim_end_matches(" (theirs)").to_owned();
    own(op).map(|x| short(if x == Side::First { &s.first } else { &s.second }))
}

/// What happened to a file, in one sentence.
fn story(c: Conflict, s: &Sides) -> String {
    use Conflict::*;
    let short = |n: &str| n.trim_end_matches(" (yours)").trim_end_matches(" (theirs)").to_owned();
    let (a, b) = (short(&s.first), short(&s.second));
    match c {
        BothModified => "Both sides changed the same lines.".into(),
        BothAdded => "Both sides added a file with this name.".into(),
        BothDeleted => "Both sides deleted or renamed this file.".into(),
        DeletedByUs => format!("{a} deleted this file, {b} changed it."),
        DeletedByThem => format!("{b} deleted this file, {a} changed it."),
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
            (Some(Operation::Bisect), _) => "A git bisect is running. Finish it in the terminal.".to_owned(),
            (_, 0) => format!("No conflicts left. Check the files, then finish the {what}."),
            (_, n) => format!("The {what} stopped at {}.", ui::count(n, "conflict", "conflicts")),
        });
        let can = op.is_some() && op != Some(Operation::Bisect);
        c.merge_go.set_label(&format!("Finish {what}"));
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
        let op = s.status.borrow().operation;
        let [ours, theirs] = names(op, sides);
        let text = format!("{} Ours: {ours}. Theirs: {theirs}.", story(c, sides));
        let b = ui::column(7);
        b.add_css_class("note");
        b.append(&ui::text(&text, &[]));
        let line = gtk::FlowBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .column_spacing(6)
            .row_spacing(6)
            .max_children_per_line(4)
            .halign(gtk::Align::Start)
            .build();
        for (side, (word, who)) in own(op).into_iter().zip([("ours", ours), ("theirs", theirs)]) {
            let deletes = side.deletes(c);
            let text = if deletes { format!("Delete like {word}") } else { format!("Use {word} for the file") };
            let f = f.clone();
            let b = self.settle_button(&text, move |app| ui::spawn(app.clone().take_side(f.clone(), side)));
            b.set_tooltip_text(Some(&format!("The whole file as it is in: {who}")));
            line.append(&b);
        }
        line.append(&self.settle_button("Mark resolved", move |app| ui::spawn(app.clone().settle(f.clone()))));
        b.append(&line);
        pane.notes.append(&b);
    }

    /// Settles only the conflicts in one block of the diff.
    pub async fn take_side_in(self: Rc<Self>, block: usize, side: Side) {
        let Some(s) = self.session() else { return };
        let pane = &self.changes.pane;
        let (Some(p), Some(d)) = (pane.shown(), pane.view.diff()) else { return };
        let Some(f) = s.files().iter().find(|f| f.path == p).cloned() else { return };
        let mine = own(s.status.borrow().operation)[0] == Side::First;
        // "Ours" is what the user calls it, which git swaps while rebasing.
        let side = if mine == (side == Side::First) { Side::First } else { Side::Second };
        let word = if mine == (side == Side::First) { "ours" } else { "theirs" };
        let r = self
            .act("Resolving", move |r, cache, cancel, _| r.choose_side_in(&f, &d, block, side, cache, cancel))
            .await;
        match r {
            Ok((point, left)) => {
                let text = if left == 0 {
                    format!("Used {word}. No conflicts left in this file, so you can mark it resolved.")
                } else {
                    format!("Used {word}. {} left in this file.", ui::count(left, "conflict", "conflicts"))
                };
                let app = Rc::downgrade(&self);
                self.toast_action(&text, "Undo", move || {
                    if let Some(app) = app.upgrade() {
                        let (point, p) = (point.clone(), p.clone());
                        ui::spawn(async move { app.restore(point, Some(vec![p])).await });
                    }
                });
            }
            Err(e) => dialogs::show_error(&self, &e).await,
        }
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
        match self.act("Resolving", move |r, cache, cancel, _| r.choose_side(&f, side, cache, cancel)).await {
            Ok(point) => {
                let app = self.clone();
                self.toast_action("Resolved", "Undo", move || {
                    let (app, point, path) = (app.clone(), point.clone(), path.clone());
                    ui::spawn(async move {
                        let r = app.act("Reopening the conflict", move |r, cache, cancel, _| {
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
        if marks && !dialogs::confirm(&self, "This file still has conflict marks", "Git wrote lines that start with <<<<<<< and >>>>>>> around both versions. They usually have to go before the file works again.", "Mark resolved", Tone::Danger).await {
            return;
        }
        match self.act("Marking it resolved", move |r, _, _, _| r.mark_solved(&f)).await {
            Ok(()) => self.toast("Marked resolved"),
            Err(e) => dialogs::show_error(&self, &e).await,
        }
    }

    pub async fn continue_merge(self: Rc<Self>) {
        match self.act("Finishing", |r, _, cancel, on_line| r.continue_operation(cancel, on_line)).await {
            Ok(true) => self.toast("Finished"),
            Ok(false) => self.toast("The next commit conflicts as well."),
            Err(e) => dialogs::show_error(&self, &e).await,
        }
    }

    pub async fn abort_merge(self: Rc<Self>) {
        let Some(op) = self.session().and_then(|s| s.status.borrow().operation) else { return };
        let body = "Everything goes back to how it was before it started. Headrail saves the current state first, so what you resolved so far is not lost.";
        if !dialogs::confirm(&self, &format!("Abort the {}?", name(op)), body, "Abort", Tone::Danger).await {
            return;
        }
        match self.act("Aborting", |r, cache, cancel, _| r.abort_operation(cache, cancel)).await {
            Ok(_) => self.toast("Aborted. Everything is as it was before."),
            Err(e) => dialogs::show_error(&self, &e).await,
        }
    }
}
