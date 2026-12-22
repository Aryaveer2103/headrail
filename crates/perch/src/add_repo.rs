//! Cloning and creating repos.

use crate::dialogs::{self, Form};
use crate::ui;
use crate::window::App;
use adw::prelude::*;
use gtk::glib;
use perch_core::{Cancel, Kind, clone, sync};
use std::path::{Path, PathBuf};
use std::rc::Rc;

fn projects_folder(app: &App) -> PathBuf {
    let s = app.settings.borrow();
    s.clone_folder
        .clone()
        .filter(|p| p.is_dir())
        .or_else(|| {
            s.last_repo
                .as_ref()
                .and_then(|r| r.parent())
                .map(Path::to_owned)
        })
        .unwrap_or_else(glib::home_dir)
}

fn remember_folder(app: &App, p: &Path) {
    app.settings.borrow_mut().clone_folder = Some(p.to_owned());
}

pub fn clone_dialog(app: &Rc<App>, link: &str) {
    let f = Form::new("Clone a repo", "Clone");
    f.body.append(&ui::text(
        "Paste the address of a repo, or type owner/name for one on GitHub.",
        &["dim-label"],
    ));
    let url = dialogs::entry("Address", link);
    let first = url.clone();
    let name = dialogs::entry("Folder name", &clone::folder_name(link));
    let (row, folder) = dialogs::folder_row(app, "Save in", &projects_folder(app));
    f.body.append(&dialogs::group(&[
        url.upcast_ref(),
        row.upcast_ref(),
        name.upcast_ref(),
    ]));
    let bar = gtk::ProgressBar::builder()
        .show_text(true)
        .text("Connecting\u{2026}")
        .visible(false)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .build();
    f.body.append(&bar);
    let ready = {
        let (url, name, yes) = (url.clone(), name.clone(), f.yes.clone());
        move || yes.set_sensitive(!url.text().trim().is_empty() && !name.text().trim().is_empty())
    };
    ready();
    let (n, r) = (name.clone(), ready.clone());
    url.connect_changed(move |u| {
        n.set_text(&clone::folder_name(&clone::expand_url(u.text().trim())));
        r();
    });
    name.connect_changed(move |_| ready());
    let cancel = Cancel::new();
    let c = cancel.clone();
    f.dialog.connect_closed(move |_| c.cancel());
    let (dialog, problem) = (f.dialog.clone(), f.problem.clone());
    let clicked = glib::clone!(
        #[weak]
        app,
        #[weak]
        dialog,
        move |yes: &gtk::Button| {
            let link = clone::expand_url(url.text().trim());
            let dest = folder.borrow().join(name.text().trim());
            if name.text().contains('/') || name.text().starts_with('.') {
                return problem.say("The folder name cannot start with a dot or contain a slash.");
            }
            problem.say("");
            yes.set_sensitive(false);
            bar.set_visible(true);
            bar.set_text(Some("Connecting\u{2026}"));
            bar.set_fraction(0.0);
            remember_folder(&app, &folder.borrow());
            let (tx, rx) = async_channel::unbounded::<String>();
            let b = bar.clone();
            ui::spawn(async move {
                while let Ok(line) = rx.recv().await {
                    if let Some((what, part)) = sync::progress(&line) {
                        b.set_text(Some(what));
                        b.set_fraction(part);
                    }
                }
            });
            let (stop, bar, problem, yes) =
                (cancel.clone(), bar.clone(), problem.clone(), yes.clone());
            ui::spawn(async move {
                let r = ui::blocking(move || {
                    clone::clone(&link, &dest, &stop, &mut |l| {
                        drop(tx.try_send(l.to_owned()))
                    })
                })
                .await;
                bar.set_visible(false);
                yes.set_sensitive(true);
                match r {
                    Ok((repo, warning)) => {
                        dialog.force_close();
                        app.open(repo.root().to_owned());
                        if let Some(w) = warning {
                            dialogs::show_error(&app, &w).await;
                        }
                    }
                    Err(e) if e.kind == Kind::Cancelled => {}
                    Err(e) => {
                        problem.error(&e);
                    }
                }
            });
        }
    );
    f.yes.connect_clicked(clicked);
    f.dialog.present(Some(&app.window));
    first.grab_focus();
}

/// With `here`, starts a repo in that folder. Its files are not touched.
pub fn create_dialog(app: &Rc<App>, here: Option<PathBuf>) {
    let f = Form::new(
        if here.is_some() {
            "Create a repo here"
        } else {
            "Create a new repo"
        },
        "Create",
    );
    let name = dialogs::entry("Name", "");
    let (row, folder) = dialogs::folder_row(app, "Save in", &projects_folder(app));
    let readme = adw::SwitchRow::builder()
        .title("Add a README file")
        .subtitle("A short text that says what this project is")
        .active(here.is_none())
        .build();
    match &here {
        Some(p) => {
            f.body.append(&ui::text(
                &format!(
                    "Git will start to track {}. Your files stay as they are.",
                    dialogs::short(p)
                ),
                &["dim-label"],
            ));
            f.body.append(&dialogs::group(&[readme.upcast_ref()]));
        }
        None => f.body.append(&dialogs::group(&[
            name.upcast_ref(),
            row.upcast_ref(),
            readme.upcast_ref(),
        ])),
    }
    f.yes.set_sensitive(here.is_some());
    let yes = f.yes.clone();
    name.connect_changed(move |n| yes.set_sensitive(!n.text().trim().is_empty()));
    let (dialog, problem) = (f.dialog.clone(), f.problem.clone());
    let n = name.clone();
    f.yes.connect_clicked(glib::clone!(
        #[weak]
        app,
        #[weak]
        dialog,
        move |yes| {
            let typed = n.text().trim().to_owned();
            if here.is_none() && (typed.contains('/') || typed.starts_with('.')) {
                return problem.say("The name cannot start with a dot or contain a slash.");
            }
            let dest = here.clone().unwrap_or_else(|| folder.borrow().join(&typed));
            if here.is_none() {
                remember_folder(&app, &folder.borrow());
            }
            yes.set_sensitive(false);
            let (yes, problem, with) = (yes.clone(), problem.clone(), readme.is_active());
            ui::spawn(async move {
                match ui::blocking(move || clone::create(&dest, with)).await {
                    Ok(repo) => {
                        dialog.force_close();
                        app.open(repo.root().to_owned());
                    }
                    Err(e) => {
                        problem.error(&e);
                        yes.set_sensitive(true);
                    }
                }
            });
        }
    ));
    f.dialog.present(Some(&app.window));
    name.grab_focus();
}
