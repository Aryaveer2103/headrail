//! Questions, errors and small forms.

use crate::ui;
use crate::window::App;
use adw::prelude::*;
use gtk::{gio, glib};
use headrail_core::{Error, Kind};
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// What a click on the main button does, and how it looks.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Normal,
    Danger,
}

pub async fn confirm(app: &App, title: &str, body: &str, yes: &str, tone: Tone) -> bool {
    let d = adw::AlertDialog::new(Some(title), Some(body));
    d.add_responses(&[("no", "Cancel"), ("yes", yes)]);
    d.set_response_appearance(
        "yes",
        if tone == Tone::Danger { adw::ResponseAppearance::Destructive } else { adw::ResponseAppearance::Suggested },
    );
    d.set_default_response(Some(if tone == Tone::Danger { "no" } else { "yes" }));
    d.set_close_response("no");
    d.choose_future(Some(&app.window)).await == "yes"
}

pub async fn tell(app: &App, title: &str, body: &str) {
    let d = adw::AlertDialog::new(Some(title), Some(body));
    d.add_response("ok", "Close");
    d.set_close_response("ok");
    d.choose_future(Some(&app.window)).await;
}

/// Asks to pick one of several ways to go on. `None` means cancel.
pub async fn choose(app: &App, title: &str, body: &str, ways: &[(&str, &str)]) -> Option<usize> {
    let d = adw::AlertDialog::new(Some(title), Some(body));
    d.add_response("no", "Cancel");
    for (id, text) in ways {
        d.add_response(id, text);
    }
    if let Some((id, _)) = ways.first() {
        d.set_response_appearance(id, adw::ResponseAppearance::Suggested);
        d.set_default_response(Some(id));
    }
    d.set_close_response("no");
    let r = d.choose_future(Some(&app.window)).await;
    ways.iter().position(|(id, _)| *id == r)
}

fn heading(e: &Error) -> &'static str {
    match e.kind {
        Kind::GitMissing => "Git is not installed",
        Kind::NotARepo => "No repo here",
        Kind::OtherOwner => "This repo belongs to another user",
        Kind::IdentityMissing => "Git needs your name first",
        Kind::Auth => "The server did not accept your login",
        Kind::HostKey => "This server is not known yet",
        Kind::Network => "No connection to the server",
        Kind::RemoteNotFound => "Not on the server",
        Kind::PushRejected => "The server did not accept this",
        Kind::Diverged => "Both sides have new commits",
        Kind::Conflict => "Some changes do not fit together",
        Kind::WouldOverwrite => "This would overwrite your changes",
        Kind::Locked => "Another git program is busy",
        Kind::HookFailed => "A check in this repo said no",
        Kind::ChangedMeanwhile => "Something changed in between",
        Kind::RecoveryFailed => "Stopped to protect your files",
        Kind::DiskFull => "The disk is full",
        Kind::Unsupported => "Headrail cannot do this",
        _ => "That did not work",
    }
}

/// Plain words first, and the exact message one click away.
pub async fn show_error(app: &App, e: &Error) {
    if e.kind == Kind::Cancelled {
        return;
    }
    let d = adw::AlertDialog::new(Some(heading(e)), Some(&e.message));
    d.set_body_use_markup(false);
    let details = e.details.trim();
    if !details.is_empty() {
        let text = git_output(details);
        let scroll = gtk::ScrolledWindow::builder()
            .child(&text)
            .propagate_natural_height(true)
            .max_content_height(260)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .build();
        let x = gtk::Expander::builder().label("The exact message").child(&scroll).build();
        d.set_extra_child(Some(&x));
        d.add_response("copy", "Copy details");
    }
    d.add_response("ok", "Close");
    d.set_default_response(Some("ok"));
    d.set_close_response("ok");
    if d.choose_future(Some(&app.window)).await == "copy" {
        app.window.clipboard().set_text(details);
        app.toast("Copied");
    }
}

/// A dialog window with a header, content, and one main button.
pub struct Form {
    pub dialog: adw::Dialog,
    pub body: gtk::Box,
    pub yes: gtk::Button,
    pub problem: Problem,
}

impl Form {
    pub fn new(title: &str, yes: &str) -> Self {
        let body = ui::column(12);
        body.add_css_class("form");
        let problem = Problem::new();
        let yes = gtk::Button::builder().label(yes).css_classes(["suggested-action"]).build();
        let no = gtk::Button::with_label("Cancel");
        let head = adw::HeaderBar::builder().show_start_title_buttons(false).show_end_title_buttons(false).build();
        head.pack_start(&no);
        head.pack_end(&yes);
        let view = adw::ToolbarView::new();
        view.add_top_bar(&head);
        let all = ui::column(12);
        all.append(&body);
        all.append(&problem.root);
        all.set_margin_bottom(18);
        // In a low window the end of a long form would be out of reach.
        let scroll = gtk::ScrolledWindow::builder()
            .child(&all)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .build();
        // The dialog only grows with what is needed at least, so ask for all
        // of the form as long as the window has the room.
        let s = scroll.downgrade();
        scroll.vadjustment().connect_upper_notify(move |a| {
            let (Some(s), all) = (s.upgrade(), a.upper() as i32) else { return };
            let room = s.root().map_or(0, |r| r.height()) - 110;
            // Not while GTK is still laying out.
            glib::idle_add_local_once(move || s.set_min_content_height(all.min(room).max(-1)));
        });
        view.set_content(Some(&scroll));
        let dialog = adw::Dialog::builder().title(title).content_width(460).child(&view).default_widget(&yes).build();
        no.connect_clicked(glib::clone!(
            #[weak]
            dialog,
            move |_| {
                dialog.close();
            }
        ));
        Self { dialog, body, yes, problem }
    }
}

/// What went wrong in a form, with git's own words one click away.
#[derive(Clone)]
pub struct Problem {
    root: gtk::Box,
    label: gtk::Label,
    more: gtk::Expander,
    details: gtk::Label,
}

impl Problem {
    pub fn root(&self) -> &gtk::Box {
        &self.root
    }

    pub fn new() -> Self {
        let label = ui::text("", &["error"]);
        let details = git_output("");
        let more = gtk::Expander::builder().label("The exact message").child(&details).build();
        let root = ui::column(6);
        root.set_margin_start(18);
        root.set_margin_end(18);
        root.set_visible(false);
        root.append(&label);
        root.append(&more);
        Self { root, label, more, details }
    }

    pub fn say(&self, text: &str) {
        self.label.set_text(text);
        self.more.set_visible(false);
        self.root.set_visible(!text.is_empty());
    }

    pub fn error(&self, e: &Error) {
        self.say(&e.message);
        self.details.set_text(e.details.trim());
        self.more.set_visible(!e.details.trim().is_empty());
    }
}

pub fn git_output(text: &str) -> gtk::Label {
    gtk::Label::builder()
        .label(text)
        .selectable(true)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .xalign(0.0)
        .css_classes(["monospace", "caption", "git-output"])
        .build()
}

pub fn group(rows: &[&gtk::Widget]) -> adw::PreferencesGroup {
    let g = adw::PreferencesGroup::new();
    rows.iter().for_each(|r| g.add(*r));
    g
}

pub fn entry(title: &str, text: &str) -> adw::EntryRow {
    adw::EntryRow::builder().title(title).text(text).activates_default(true).build()
}

/// A row that shows a folder and lets the user choose another one.
pub fn folder_row(app: &Rc<App>, title: &str, start: &Path) -> (adw::ActionRow, Rc<std::cell::RefCell<PathBuf>>) {
    let at = Rc::new(std::cell::RefCell::new(start.to_owned()));
    let row = adw::ActionRow::builder().title(title).subtitle(short(start)).use_markup(false).build();
    let b = gtk::Button::builder().label("Choose\u{2026}").valign(gtk::Align::Center).build();
    row.add_suffix(&b);
    let (a, r) = (at.clone(), row.clone());
    b.connect_clicked(glib::clone!(
        #[weak]
        app,
        move |_| {
            let (a, r) = (a.clone(), r.clone());
            ui::spawn(async move {
                let now = a.borrow().clone();
                if let Some(p) = pick_folder(&app, "Choose a folder", Some(&now)).await {
                    r.set_subtitle(&short(&p));
                    *a.borrow_mut() = p;
                }
            });
        }
    ));
    (row, at)
}

pub async fn pick_folder(app: &App, title: &str, start: Option<&Path>) -> Option<PathBuf> {
    let d = gtk::FileDialog::builder().title(title).build();
    if let Some(s) = start {
        d.set_initial_folder(Some(&gio::File::for_path(s)));
    }
    d.select_folder_future(Some(&app.window)).await.ok().and_then(|f| f.path())
}

/// `/home/me/code` as `~/code`.
pub fn short(p: &Path) -> String {
    match p.strip_prefix(glib::home_dir()) {
        Ok(r) if r.as_os_str().is_empty() => "~".into(),
        Ok(r) => format!("~/{}", r.display()),
        Err(_) => p.display().to_string(),
    }
}

/// Asks for name and email. Returns whether they were saved.
pub async fn identity(app: &Rc<App>) -> bool {
    let Some(s) = app.session() else { return false };
    let repo = s.repo.clone();
    let (name, email) = ui::blocking(move || Ok(repo.identity())).await.unwrap_or_default();
    let f = Form::new("Who is making these commits?", "Save");
    f.body.append(&ui::text(
        "Git writes a name and an email address into every commit. Everyone who can see the repo can see them.",
        &["dim-label"],
    ));
    let n = entry("Your name", &name.unwrap_or_default());
    let e = entry("Email address", &email.unwrap_or_default());
    e.set_input_purpose(gtk::InputPurpose::Email);
    let first = if n.text().is_empty() { n.clone() } else { e.clone() };
    let all = adw::SwitchRow::builder().title("Use for all my repos").active(true).build();
    f.body.append(&group(&[n.upcast_ref(), e.upcast_ref(), all.upcast_ref()]));
    let (tx, rx) = async_channel::bounded(1);
    let t = tx.clone();
    f.dialog.connect_closed(move |_| {
        let _ = t.try_send(false);
    });
    let problem = f.problem.clone();
    f.yes.connect_clicked(move |_| {
        let (repo, tx, problem) = (s.repo.clone(), tx.clone(), problem.clone());
        let (n, e, all) = (n.text().trim().to_owned(), e.text().trim().to_owned(), all.is_active());
        ui::spawn(async move {
            match ui::blocking(move || repo.set_identity(&n, &e, all)).await {
                Ok(()) => drop(tx.try_send(true)),
                Err(e) => problem.error(&e),
            }
        });
    });
    f.dialog.present(Some(&app.window));
    first.grab_focus();
    let saved = rx.recv().await.unwrap_or(false);
    f.dialog.force_close();
    saved
}

/// One line of text to ask for.
#[derive(Default)]
pub struct Question<'a> {
    pub title: &'a str,
    pub hint: &'a str,
    pub label: &'a str,
    pub start: &'a str,
    pub yes: &'a str,
    /// More controls below the text field.
    pub extra: Option<gtk::Widget>,
}

/// `check` returns a problem to show, if any.
pub async fn ask_text(app: &App, q: Question<'_>, check: impl Fn(&str) -> Option<String> + 'static) -> Option<String> {
    let f = Form::new(q.title, q.yes);
    if !q.hint.is_empty() {
        f.body.append(&ui::text(q.hint, &["dim-label"]));
    }
    let row = entry(q.label, q.start);
    f.body.append(&group(&[row.upcast_ref()]));
    if let Some(x) = &q.extra {
        f.body.append(x);
    }
    let (problem, button) = (f.problem.clone(), f.yes.clone());
    let test = move |r: &adw::EntryRow| {
        let text = r.text();
        let p = check(text.trim());
        problem.say(if text.trim().is_empty() { "" } else { p.as_deref().unwrap_or("") });
        button.set_sensitive(p.is_none() && !text.trim().is_empty());
    };
    test(&row);
    row.connect_changed(test);
    let (tx, rx) = async_channel::bounded(1);
    let t = tx.clone();
    f.dialog.connect_closed(move |_| drop(t.try_send(None)));
    let r = row.clone();
    f.yes.connect_clicked(move |_| drop(tx.try_send(Some(r.text().trim().to_owned()))));
    f.dialog.present(Some(&app.window));
    row.grab_focus();
    let answer = rx.recv().await.ok().flatten();
    f.dialog.force_close();
    answer
}
