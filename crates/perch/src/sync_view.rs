//! The third button in the top bar: fetch, pull, push and publish.

use crate::dialogs::{self, Form, Question, Tone};
use crate::ui;
use crate::window::{App, Facts};
use adw::prelude::*;
use gtk::{gio, glib};
use perch_core::branch::Merged;
use perch_core::github::{NewRepo, create_repo, tidy_repo_name};
use perch_core::status::{Head, Status};
use perch_core::{Error, Kind};
use std::rc::Rc;
use std::time::UNIX_EPOCH;

/// The one thing that makes sense next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Next {
    /// No server is known.
    Connect,
    Publish,
    Pull,
    Push,
    Fetch,
    Nothing,
}

pub fn next(st: &Status, facts: &Facts) -> (Next, String, String) {
    let server = facts.remote.clone().unwrap_or_default();
    let commits = |n: u32| ui::count(n as usize, "commit", "commits");
    if st.commit.is_none() {
        return (Next::Nothing, "Nothing to send yet".into(), "Make a first commit".into());
    }
    if st.operation.is_some() || st.head == Head::Detached {
        return (
            Next::Nothing,
            "Send and get".into(),
            if st.operation.is_some() { "Finish the merge first".into() } else { "Switch to a branch first".into() },
        );
    }
    if facts.remote.is_none() {
        return (Next::Connect, "Put it on a server (publish)".into(), "Only on this computer so far".into());
    }
    match &st.upstream {
        None => (Next::Publish, "Send this branch (publish)".into(), "Not on the server yet".into()),
        Some(u) if u.gone => {
            (Next::Publish, "Send this branch again (publish)".into(), "It was deleted on the server".into())
        }
        Some(u) if u.behind > 0 => {
            let more = if u.ahead > 0 {
                format!("You also have {} to send", commits(u.ahead))
            } else {
                format!("From {server}")
            };
            (Next::Pull, format!("Get {} (pull)", commits(u.behind)), more)
        }
        Some(u) if u.ahead > 0 => (Next::Push, format!("Send {} (push)", commits(u.ahead)), format!("To {server}")),
        Some(_) => {
            let last = facts
                .last_fetch
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map_or_else(|| "Not checked yet".to_owned(), |d| format!("Checked {}", ui::ago(d.as_secs() as i64)));
            (Next::Fetch, "Check for news (fetch)".into(), last)
        }
    }
}

pub struct SyncButton {
    pub root: gtk::Box,
    pub main: gtk::Button,
    more: gtk::MenuButton,
    icon: gtk::Image,
    title: gtk::Label,
    detail: gtk::Label,
}

impl SyncButton {
    pub fn new() -> Self {
        let (title, detail) = (ui::label("", &["heading"]), ui::label("", &["caption"]));
        let texts = ui::column(0);
        texts.set_valign(gtk::Align::Center);
        texts.append(&detail);
        texts.append(&title);
        let icon = gtk::Image::new();
        let line = ui::row(10);
        line.append(&icon);
        line.append(&texts);
        let main = gtk::Button::builder()
            .child(&line)
            .action_name("win.sync")
            .css_classes(["flat", "segment"])
            .hexpand(true)
            .build();
        let menu = gio::Menu::new();
        let a = gio::Menu::new();
        a.append(Some("Check for news (fetch)"), Some("win.fetch"));
        a.append(Some("Get commits (pull)"), Some("win.pull"));
        a.append(Some("Send commits (push)"), Some("win.push"));
        let b = gio::Menu::new();
        b.append(Some("Replace the server's version (force push)\u{2026}"), Some("win.force-push"));
        menu.append_section(None, &a);
        menu.append_section(None, &b);
        let more = gtk::MenuButton::builder()
            .icon_name("pan-down-symbolic")
            .menu_model(&menu)
            .tooltip_text("More ways to send and get")
            .css_classes(["flat", "segment", "narrow"])
            .build();
        let root = ui::row(0);
        root.append(&main);
        root.append(&more);
        Self { root, main, more, icon, title, detail }
    }

    fn show(&self, st: &Status, facts: &Facts, busy: bool) {
        let (what, title, detail) = next(st, facts);
        self.title.set_text(&title);
        self.detail.set_text(&detail);
        self.icon.set_icon_name(Some(match what {
            Next::Pull => "go-down-symbolic",
            Next::Push | Next::Publish | Next::Connect => "go-up-symbolic",
            _ => "view-refresh-symbolic",
        }));
        self.main.set_tooltip_text(Some(&format!("{title}\n{detail}")));
        self.main.update_property(&[gtk::accessible::Property::Label(&format!("{title}. {detail}"))]);
        self.main.set_sensitive(what != Next::Nothing && !busy);
        self.more.set_sensitive(what != Next::Nothing && what != Next::Connect && !busy);
        if matches!(what, Next::Pull | Next::Push) {
            self.root.add_css_class("wants-you");
        } else {
            self.root.remove_css_class("wants-you");
        }
    }
}

impl App {
    pub fn show_sync(&self) {
        if let Some(s) = self.session() {
            self.sync.show(&s.status.borrow(), &s.facts.borrow(), self.is_busy());
        }
    }

    pub async fn sync_next(self: Rc<Self>) {
        let Some(s) = self.session() else { return };
        let what = next(&s.status.borrow(), &s.facts.borrow()).0;
        match what {
            Next::Connect => self.connect_server().await,
            Next::Publish | Next::Push => self.push().await,
            Next::Pull => self.pull().await,
            Next::Fetch => self.fetch().await,
            Next::Nothing => {}
        }
    }

    pub async fn fetch(self: Rc<Self>) {
        match self.act("Checking for news", |r, _, cancel, on_line| r.fetch(cancel, on_line)).await {
            Ok(()) => {
                let Some(s) = self.session() else { return };
                // The counts arrive with the refresh, so look at them directly.
                let repo = s.repo.clone();
                let behind =
                    ui::blocking(move || Ok(repo.status(&perch_core::Cancel::new())?.upstream.map_or(0, |u| u.behind)))
                        .await
                        .unwrap_or(0);
                self.toast(&if behind == 0 {
                    "You have everything that is on the server".to_owned()
                } else {
                    format!("{} to get", ui::count(behind as usize, "new commit", "new commits"))
                });
            }
            Err(e) => dialogs::show_error(&self, &e).await,
        }
    }

    pub async fn pull(self: Rc<Self>) {
        match self.act("Getting commits", |r, cache, cancel, on_line| r.pull(cache, cancel, on_line)).await {
            Ok((Merged::AlreadyUpToDate, _)) => self.toast("You have everything that is on the server"),
            Ok((Merged::Done, _)) => self.toast("Got the new commits"),
            Ok((Merged::Conflicts, _)) => self.tell_conflicts(),
            Err(e) if e.kind == Kind::WouldOverwrite => self.offer_stash(&e, "pull").await,
            Err(e) => dialogs::show_error(&self, &e).await,
        }
    }

    pub fn tell_conflicts(self: &Rc<Self>) {
        self.show_view("changes");
        self.toast("Some changes do not fit together. Choose what to keep.");
    }

    pub async fn push(self: Rc<Self>) {
        let r = self.act("Sending commits", |r, _, cancel, on_line| r.push(cancel, on_line)).await;
        if let Some(s) = self.session() {
            let refused = |e: &Error| matches!(e.kind, Kind::Diverged | Kind::PushRejected);
            s.push_refused.set(r.as_ref().is_err_and(refused));
        }
        match r {
            Ok(()) => self.toast("Everything is on the server now"),
            Err(e) if e.kind == Kind::Diverged => {
                let body = "Someone added commits to this branch on the server. Get them first, then send yours.";
                if dialogs::confirm(
                    &self,
                    "The server has commits that you do not have",
                    body,
                    "Get them (pull)",
                    Tone::Normal,
                )
                .await
                {
                    self.pull().await;
                }
            }
            Err(e) => dialogs::show_error(&self, &e).await,
        }
    }

    pub async fn force_push(self: Rc<Self>) {
        let Some(s) = self.session() else { return };
        let (branch, behind) = {
            let st = s.status.borrow();
            let Some(b) = st.branch().map(str::to_owned) else {
                return;
            };
            (b, st.upstream.as_ref().map_or(0, |u| u.behind))
        };
        let (repo, b) = (s.repo.clone(), branch.clone());
        let seen = match ui::blocking(move || repo.server_commit(&b)).await {
            Ok(Some(c)) => c,
            Ok(None) => return self.push().await,
            Err(e) => return dialogs::show_error(&self, &e).await,
        };
        let gone = if behind == 0 {
            "The server has nothing that you do not have, so nothing gets lost.".to_owned()
        } else {
            format!("{} on the server will be gone for everyone.", ui::count(behind as usize, "commit", "commits"))
        };
        let body = format!(
            "The branch \u{201c}{branch}\u{201d} on the server becomes exactly like yours. {gone}\n\nPerch stops by itself if someone has pushed since you last checked."
        );
        if !dialogs::confirm(&self, "Replace the server's version?", &body, "Replace it", Tone::Danger).await {
            return;
        }
        match self
            .act("Replacing the server's version", move |r, _, cancel, on_line| r.force_push(&seen, cancel, on_line))
            .await
        {
            Ok(()) => self.toast("The server has your version now"),
            Err(e) => dialogs::show_error(&self, &e).await,
        }
    }

    /// Offers a new repo on GitHub, or any other server by its address.
    async fn connect_server(self: Rc<Self>) {
        let Some(s) = self.session() else { return };
        if glib::find_program_in_path("gh").is_none() {
            return self.connect_address().await;
        }
        let f = Form::new("Put this repo on GitHub", "Create and send");
        f.body.append(&ui::text(
            "Perch creates an empty repo on GitHub with your login, then sends this branch there.",
            &["dim-label"],
        ));
        let name = dialogs::entry("Name", &tidy_repo_name(&s.repo.name()));
        let about = dialogs::entry("Description (optional)", "");
        let private = adw::SwitchRow::builder()
            .title("Private")
            .subtitle("Only you and people you invite can see it")
            .active(true)
            .build();
        f.body.append(&dialogs::group(&[name.upcast_ref(), about.upcast_ref(), private.upcast_ref()]));
        let other = gtk::Button::builder()
            .label("Use another server, or a repo that exists\u{2026}")
            .css_classes(["flat"])
            .halign(gtk::Align::Start)
            .build();
        f.body.append(&other);
        let yes = f.yes.clone();
        let test = move |r: &adw::EntryRow| yes.set_sensitive(!tidy_repo_name(&r.text()).is_empty());
        test(&name);
        name.connect_changed(test);
        other.connect_clicked(glib::clone!(
            #[weak(rename_to = app)]
            self,
            #[strong(rename_to = dialog)]
            f.dialog,
            move |_| {
                dialog.close();
                ui::spawn(async move { app.connect_address().await });
            }
        ));
        let first = name.clone();
        f.yes.connect_clicked(glib::clone!(
            #[weak(rename_to = app)]
            self,
            #[strong(rename_to = problem)]
            f.problem,
            #[strong(rename_to = dialog)]
            f.dialog,
            move |yes| {
                let new =
                    NewRepo { name: name.text().into(), about: about.text().into(), private: private.is_active() };
                let (problem, dialog, yes) = (problem.clone(), dialog.clone(), yes.clone());
                yes.set_sensitive(false);
                ui::spawn(async move {
                    let r = app
                        .act("Creating the repo on GitHub", move |r, _, cancel, _| create_repo(r, &new, None, cancel))
                        .await;
                    yes.set_sensitive(true);
                    match r {
                        Ok(_) => {
                            dialog.close();
                            app.push().await;
                        }
                        // The form stays, so nothing has to be typed again.
                        Err(e) if e.kind == Kind::Cancelled => {}
                        Err(e) => problem.error(&e),
                    }
                });
            }
        ));
        f.dialog.present(Some(&self.window));
        first.grab_focus();
    }

    /// Asks for a server address, then sends everything there.
    async fn connect_address(self: Rc<Self>) {
        let q = Question {
            title: "Put this repo on a server",
            hint: "Create an empty repo on GitHub, GitLab, Codeberg or your own server. Then paste its address here.",
            label: "Address",
            yes: "Send it there",
            ..Default::default()
        };
        let Some(url) = dialogs::ask_text(&self, q, |t| {
            perch_core::clone::check_url(&perch_core::clone::expand_url(t)).err().map(|e| e.message)
        })
        .await
        else {
            return;
        };
        let url = perch_core::clone::expand_url(&url);
        match self.act("Connecting", move |r, _, _, _| r.add_remote("origin", &url)).await {
            Ok(()) => self.push().await,
            Err(e) => dialogs::show_error(&self, &e).await,
        }
    }

    /// Something is in the way. Offers to put the changes aside and try again.
    pub async fn offer_stash(self: &Rc<Self>, e: &Error, then: &str) {
        let body =
            format!("{}\n\nPerch can put your changes aside first. You can bring them back afterwards.", e.message);
        if !dialogs::confirm(self, "Your changes are in the way", &body, "Put them aside and go on", Tone::Normal).await
        {
            return;
        }
        match self.act("Putting changes aside", |r, cache, cancel, _| r.stash("", cache, cancel)).await {
            Ok(_) if then == "pull" => Box::pin(self.clone().pull()).await,
            Ok(_) => {}
            Err(e) => dialogs::show_error(self, &e).await,
        }
    }

    /// "Checked 5 minutes ago" should not stay at "just now" forever.
    pub fn keep_times_fresh(self: &Rc<Self>) {
        glib::timeout_add_seconds_local(
            60,
            glib::clone!(
                #[weak(rename_to = app)]
                self,
                #[upgrade_or]
                glib::ControlFlow::Break,
                move || {
                    if app.window.is_active() {
                        app.show_sync();
                    }
                    glib::ControlFlow::Continue
                }
            ),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use perch_core::status::Upstream;

    fn say(up: Option<(u32, u32, bool)>, remote: bool, commit: bool) -> (Next, String) {
        let st = Status {
            head: Head::Branch("main".into()),
            commit: commit.then(|| "a".repeat(40)),
            upstream: up.map(|(ahead, behind, gone)| Upstream { name: "origin/main".into(), ahead, behind, gone }),
            stashes: 0,
            files: vec![],
            operation: None,
        };
        let f = Facts { remote: remote.then(|| "origin".into()), ..Default::default() };
        let (n, t, _) = next(&st, &f);
        (n, t)
    }

    #[test]
    fn the_button_offers_the_next_step() {
        assert_eq!(say(None, true, false).0, Next::Nothing);
        assert_eq!(say(None, false, true).0, Next::Connect);
        assert_eq!(say(None, true, true).0, Next::Publish);
        assert_eq!(say(Some((0, 0, true)), true, true).0, Next::Publish);
        assert_eq!(say(Some((2, 0, false)), true, true), (Next::Push, "Send 2 commits (push)".into()));
        assert_eq!(say(Some((2, 1, false)), true, true), (Next::Pull, "Get 1 commit (pull)".into()));
        assert_eq!(say(Some((0, 0, false)), true, true).0, Next::Fetch);
    }
}
