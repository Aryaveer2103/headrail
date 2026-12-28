//! What can be done with stashes: making, applying and deleting them.

use crate::changes::Lines;
use crate::dialogs::{self, Form, Tone};
use crate::ui;
use crate::window::App;
use adw::prelude::*;
use headrail_core::commit::Pick;
use headrail_core::stash::{Brought, Stash};
use headrail_core::status::FileChange;
use std::rc::Rc;

impl App {
    /// Asks for a name, and whether to take everything or only what is ticked.
    pub async fn put_aside(self: Rc<Self>) {
        let Some(s) = self.session() else { return };
        let total = s.files().len();
        if total == 0 {
            self.toast("There are no changes to stash");
            return;
        }
        let picks = self.changes.picks(&s.files());
        let some = !picks.is_empty() && (picks.len() < total || picks.iter().any(|(_, l)| l.is_some()));
        let f = Form::new("Stash changes", "Stash");
        f.body.append(&ui::text(
            "Your files go back to the last commit. You can apply the changes again at any time, on any branch.",
            &["dim-label"],
        ));
        let name = dialogs::entry("Name (optional)", "");
        f.body.append(&dialogs::group(&[name.upcast_ref()]));
        let only = gtk::CheckButton::builder().active(some).build();
        let all = gtk::CheckButton::builder().group(&only).active(!some).build();
        if some {
            let row = |b: &gtk::CheckButton, title: &str, more: &str| {
                b.set_valign(gtk::Align::Center);
                let r = adw::ActionRow::builder().title(title).subtitle(more).activatable_widget(b).build();
                r.add_prefix(b);
                r
            };
            let n = format!("{} of {}", picks.len(), ui::count(total, "file", "files"));
            let lines = picks.iter().any(|(_, l)| l.is_some());
            let n = if lines { format!("{n}, some only in part") } else { n };
            let a = row(&only, "Only what is ticked", &n);
            let b = row(&all, "Everything", &ui::count(total, "file", "files"));
            f.body.append(&dialogs::group(&[a.upcast_ref(), b.upcast_ref()]));
        }
        let (tx, rx) = async_channel::bounded(1);
        let t = tx.clone();
        f.dialog.connect_closed(move |_| {
            let _ = t.try_send(false);
        });
        f.yes.connect_clicked(move |_| {
            let _ = tx.try_send(true);
        });
        f.dialog.present(Some(&self.window));
        name.grab_focus();
        let yes = rx.recv().await.unwrap_or(false);
        f.dialog.force_close();
        if yes {
            self.aside(name.text().into(), only.is_active().then_some(picks), true).await;
        }
    }

    /// From the menu of a file.
    pub async fn put_file_aside(self: Rc<Self>) {
        let (Some(s), Some(p)) = (self.session(), self.changes.target()) else { return };
        let Some(f) = s.files().iter().find(|f| f.path == p).cloned() else { return };
        let name = f.path.file_name().to_owned();
        self.aside(format!("Changes in {name}"), Some(vec![(f, None)]), false).await;
    }

    /// `None` puts everything aside. `ticked` means that the ticks said what.
    pub async fn aside(self: Rc<Self>, name: String, some: Option<Vec<(FileChange, Option<Lines>)>>, ticked: bool) {
        let r = self
            .act("Stashing", move |r, cache, cancel, _| {
                match &some {
                    None => drop(r.stash(&name, cache, cancel)?),
                    Some(picks) => {
                        let picks: Vec<Pick<'_>> = picks
                            .iter()
                            .map(|(file, l)| Pick { file, lines: l.as_ref().map(|(d, on)| (&**d, on.as_slice())) })
                            .collect();
                        r.stash_some(&picks, &name, cache, cancel)?;
                    }
                }
                Ok(r.stashes()?.into_iter().next())
            })
            .await;
        match r {
            Ok(Some(s)) => {
                if ticked {
                    self.changes.forget_lines();
                }
                let app = Rc::downgrade(&self);
                self.toast_action("Stashed", "Undo", move || {
                    if let Some(app) = app.upgrade() {
                        let s = s.clone();
                        ui::spawn(async move { app.bring_back(s, false).await });
                    }
                });
            }
            Ok(None) => self.toast("There are no changes to stash"),
            Err(e) => dialogs::show_error(&self, &e).await,
        }
    }

    /// The buttons of the Stashes screen.
    pub async fn stash_action(self: Rc<Self>, what: &'static str) {
        let Some(st) = self.stashes.target().filter(|_| self.is_showing("stashes")) else {
            return self.show_view("stashes");
        };
        match what {
            "stash-delete" => self.delete_stash(st).await,
            _ => self.bring_back(st, what == "stash-apply").await,
        }
    }

    async fn bring_back(self: Rc<Self>, st: Stash, keep: bool) {
        let s = st.clone();
        match self.act("Applying the stash", move |r, cache, cancel, _| r.bring_back(&s, keep, cache, cancel)).await {
            Ok(Brought::Done(before)) => {
                self.show_view("changes");
                let app = Rc::downgrade(&self);
                self.toast_action(
                    if keep { "Stash applied" } else { "Stash applied and removed" },
                    "Undo",
                    move || {
                        let (Some(app), st, before) = (app.upgrade(), st.clone(), before.clone()) else { return };
                        ui::spawn(async move {
                            let r = app
                                .act("Undoing", move |r, cache, cancel, _| {
                                    r.undo_bring_back(&st, &before, cache, cancel)
                                })
                                .await;
                            match r {
                                Ok(_) => app.toast("Everything is as it was before"),
                                Err(e) => dialogs::show_error(&app, &e).await,
                            }
                        });
                    },
                );
            }
            Ok(Brought::Conflicts(_)) => self.tell_conflicts(),
            Err(e) => dialogs::show_error(&self, &e).await,
        }
    }

    async fn delete_stash(self: Rc<Self>, st: Stash) {
        let body = "These changes are in no commit. You can undo this right after, and later under \u{201c}Deleted branches\u{201d} in the branch menu.";
        if !dialogs::confirm(&self, &format!("Delete \u{201c}{}\u{201d}?", st.title), body, "Delete", Tone::Danger)
            .await
        {
            return;
        }
        let s = st.clone();
        match self.act("Deleting the stash", move |r, _, _, _| r.drop_stash(&s)).await {
            Ok(()) => {
                let app = Rc::downgrade(&self);
                self.toast_action("Stash deleted", "Undo", move || {
                    let (Some(app), st) = (app.upgrade(), st.clone()) else { return };
                    ui::spawn(async move {
                        if let Err(e) = app.act("Undoing", move |r, _, _, _| r.keep_stash(&st)).await {
                            dialogs::show_error(&app, &e).await;
                        }
                    });
                });
            }
            Err(e) => dialogs::show_error(&self, &e).await,
        }
    }
}
