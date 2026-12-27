//! Changes that were put aside (stashes): naming them, looking inside, and
//! bringing them back.

use crate::changes::Lines;
use crate::dialogs::{self, Form, Tone};
use crate::diff_pane::DiffPane;
use crate::diff_view::Purpose;
use crate::file_list::{FileList, FileRow};
use crate::picker::{Item, Picker};
use crate::ui;
use crate::window::App;
use adw::prelude::*;
use perch_core::commit::Pick;
use perch_core::diff::LARGE;
use perch_core::stash::{Brought, Stash, StashFile};
use perch_core::status::FileChange;
use perch_core::{Cancel, Kind, RepoPath};
use std::cell::RefCell;
use std::rc::Rc;

/// A button of the window that shows what is inside.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Next {
    BringBack,
    BringBackAndKeep,
    Delete,
}

fn where_from(s: &Stash) -> String {
    match &s.branch {
        Some(b) => format!("Put aside on {b}, {}", ui::ago(s.when)),
        None => format!("Put aside {}", ui::ago(s.when)),
    }
}

impl App {
    /// Asks for a name, and whether to take everything or only what is ticked.
    pub async fn put_aside(self: Rc<Self>) {
        let Some(s) = self.session() else { return };
        let total = s.files().len();
        if total == 0 {
            self.toast("There are no changes to put aside");
            return;
        }
        let picks = self.changes.picks(&s.files());
        let some = !picks.is_empty() && (picks.len() < total || picks.iter().any(|(_, l)| l.is_some()));
        let f = Form::new("Put changes aside", "Put aside");
        f.body.append(&ui::text(
            "Your files go back to the last commit. You can bring the changes back at any time, on any branch.",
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
            self.aside(name.text().into(), only.is_active().then_some(picks)).await;
        }
    }

    /// From the menu of a file.
    pub async fn put_file_aside(self: Rc<Self>) {
        let (Some(s), Some(p)) = (self.session(), self.changes.target()) else { return };
        let Some(f) = s.files().iter().find(|f| f.path == p).cloned() else { return };
        let name = f.path.file_name().to_owned();
        self.aside(format!("Changes in {name}"), Some(vec![(f, None)])).await;
    }

    /// `None` puts everything aside.
    async fn aside(self: Rc<Self>, name: String, some: Option<Vec<(FileChange, Option<Lines>)>>) {
        let r = self
            .act("Putting changes aside", move |r, cache, cancel, _| {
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
                self.changes.forget_lines();
                let app = Rc::downgrade(&self);
                self.toast_action("Put aside. It is listed below your files.", "Undo", move || {
                    if let Some(app) = app.upgrade() {
                        let s = s.clone();
                        ui::spawn(async move { app.bring_back(s, false).await });
                    }
                });
            }
            Ok(None) => self.toast("There are no changes to put aside"),
            Err(e) => dialogs::show_error(&self, &e).await,
        }
    }

    pub async fn show_stashes(self: Rc<Self>) {
        let Some(s) = self.session() else { return };
        let repo = s.repo.clone();
        let list = match ui::blocking(move || repo.stashes()).await {
            Ok(l) => l,
            Err(e) => return dialogs::show_error(&self, &e).await,
        };
        let one = if list.len() == 1 {
            Some(0)
        } else {
            let picker = Picker::new("Find changes", "Changes put aside");
            picker.set_empty("Nothing is put aside", "Use \u{201c}Put changes aside\u{201d} in the branch menu.");
            picker.set_items(
                list.iter()
                    .map(|s| Item {
                        title: s.title.clone(),
                        detail: s.branch.as_ref().map(|b| format!("From {b}")).unwrap_or_default(),
                        icon: "folder-download-symbolic",
                        note: ui::ago(s.when),
                        ..Default::default()
                    })
                    .collect(),
            );
            self.pick_from("Changes put aside (stash)", "Choose one to see what is inside.", &picker).await
        };
        let Some(st) = one.and_then(|i| list.into_iter().nth(i)) else { return };
        match self.look_inside(&st).await {
            Some(Next::Delete) => self.delete_stash(st).await,
            Some(n) => self.bring_back(st, n == Next::BringBackAndKeep).await,
            None => {}
        }
    }

    /// Shows the files and differences of a stash. Changes nothing.
    async fn look_inside(self: &Rc<Self>, st: &Stash) -> Option<Next> {
        let s = self.session()?;
        let (repo, stash) = (s.repo.clone(), st.clone());
        let files = match ui::blocking(move || repo.stash_files(&stash, &Cancel::new())).await {
            Ok(f) => f,
            Err(e) => {
                dialogs::show_error(self, &e).await;
                return None;
            }
        };
        let list = FileList::new("Files in these changes", "");
        list.root.set_size_request(120, 90);
        let pane = DiffPane::new(Purpose::Read);
        let paned = gtk::Paned::builder()
            .start_child(&list.root)
            .end_child(&pane.root)
            .position(220)
            .resize_start_child(false)
            .shrink_start_child(false)
            .vexpand(true)
            .build();
        let (tx, rx) = async_channel::bounded(1);
        let button = |label: &str, tip: &str, class: &str, next: Next| {
            let b = gtk::Button::builder().label(label).tooltip_text(tip).css_classes([class]).build();
            let tx = tx.clone();
            b.connect_clicked(move |_| {
                let _ = tx.try_send(Some(next));
            });
            b
        };
        let back = button("Bring back", "Puts the changes into your files again", "suggested-action", Next::BringBack);
        let keep = button("Bring back, keep a copy", "They also stay in this list", "flat", Next::BringBackAndKeep);
        let gone = button("Delete\u{2026}", "Deletes them without bringing them back", "flat", Next::Delete);
        let bar = gtk::ActionBar::new();
        bar.pack_start(&gone);
        bar.pack_end(&back);
        bar.pack_end(&keep);
        let view = adw::ToolbarView::new();
        let head = adw::HeaderBar::new();
        head.set_title_widget(Some(&adw::WindowTitle::new(&st.title, &where_from(st))));
        view.add_top_bar(&head);
        view.add_bottom_bar(&bar);
        view.set_content(Some(&paned));
        let d = adw::Dialog::builder()
            .title(&st.title)
            .content_width(940)
            .content_height(620)
            .width_request(340)
            .height_request(300)
            .child(&view)
            .default_widget(&back)
            .build();
        let small = adw::Breakpoint::new(adw::BreakpointCondition::new_length(
            adw::BreakpointConditionLengthType::MaxWidth,
            640.0,
            adw::LengthUnit::Px,
        ));
        small.add_setter(&paned, "orientation", Some(&gtk::Orientation::Vertical.to_value()));
        small.add_setter(&paned, "position", Some(&140.to_value()));
        pane.make_narrow(&small);
        d.add_breakpoint(small);
        d.connect_closed(move |_| {
            let _ = tx.try_send(None);
        });

        let (repo, pane) = (s.repo.clone(), Rc::new(pane));
        let working: Rc<RefCell<Cancel>> = Rc::default();
        let inside: Rc<Vec<StashFile>> = Rc::new(files);
        let (all, show) = (inside.clone(), pane.clone());
        let open = Rc::new(move |p: &RepoPath| {
            let Some(f) = all.iter().find(|f| f.file.path == *p).cloned() else { return };
            let cancel = Cancel::new();
            working.replace(cancel.clone()).cancel();
            let (repo, pane, p, stop): (_, _, RepoPath, _) = (repo.clone(), show.clone(), p.clone(), cancel.clone());
            ui::spawn(async move {
                let r = ui::blocking(move || repo.stash_diff(&f, LARGE, &stop)).await;
                match r {
                    _ if cancel.is_cancelled() => {}
                    Ok(d) => pane.show(&p, d),
                    Err(e) if e.kind == Kind::Cancelled => {}
                    Err(e) => pane.show_error(&p, &e),
                }
            });
        });
        let o = open.clone();
        list.connect_selected(move |p| o(p));
        list.set_rows(inside.iter().map(|f| FileRow::new(f.file.path.clone(), f.file.kind.into())).collect());
        d.present(Some(&self.window));
        if let Some(p) = list.first() {
            list.select(&p);
            open(&p);
        }
        back.grab_focus();
        let r = rx.recv().await.ok().flatten();
        d.force_close();
        r
    }

    async fn bring_back(self: Rc<Self>, st: Stash, keep: bool) {
        let s = st.clone();
        match self.act("Bringing changes back", move |r, cache, cancel, _| r.bring_back(&s, keep, cache, cancel)).await
        {
            Ok(Brought::Done(before)) => {
                self.show_view("changes");
                let app = Rc::downgrade(&self);
                self.toast_action("Your changes are back", "Undo", move || {
                    let (Some(app), st, before) = (app.upgrade(), st.clone(), before.clone()) else { return };
                    ui::spawn(async move {
                        let r = app
                            .act("Putting them aside again", move |r, cache, cancel, _| {
                                r.undo_bring_back(&st, &before, cache, cancel)
                            })
                            .await;
                        match r {
                            Ok(_) => app.toast("Everything is as it was before"),
                            Err(e) => dialogs::show_error(&app, &e).await,
                        }
                    });
                });
            }
            Ok(Brought::Conflicts(_)) => self.tell_conflicts(),
            Err(e) => dialogs::show_error(&self, &e).await,
        }
    }

    async fn delete_stash(self: Rc<Self>, st: Stash) {
        let body = "These changes are in no commit. You can undo this right after, and later under \u{201c}Deleted branches\u{201d}.";
        if !dialogs::confirm(&self, &format!("Delete \u{201c}{}\u{201d}?", st.title), body, "Delete", Tone::Danger)
            .await
        {
            return;
        }
        let s = st.clone();
        match self.act("Deleting", move |r, _, _, _| r.drop_stash(&s)).await {
            Ok(()) => {
                let app = Rc::downgrade(&self);
                self.toast_action("Deleted", "Undo", move || {
                    let (Some(app), st) = (app.upgrade(), st.clone()) else { return };
                    ui::spawn(async move {
                        if let Err(e) = app.act("Bringing it back", move |r, _, _, _| r.keep_stash(&st)).await {
                            dialogs::show_error(&app, &e).await;
                        }
                    });
                });
            }
            Err(e) => dialogs::show_error(&self, &e).await,
        }
    }
}
