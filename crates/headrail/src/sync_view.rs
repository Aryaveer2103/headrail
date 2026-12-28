//! Fetch, pull, push and publish: the buttons in the top bar, and the words in
//! the status bar.

use crate::dialogs::{self, Form, Question, Tone};
use crate::shell::{StatusBar, TopBar};
use crate::ui;
use crate::window::{App, Facts};
use adw::prelude::*;
use gtk::glib;
use headrail_core::branch::Merged;
use headrail_core::github::{NewRepo, create_repo, tidy_repo_name};
use headrail_core::status::{Head, Status};
use headrail_core::{Error, Kind};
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

/// What comes next, how many commits that is about, and more in words.
pub fn next(st: &Status, facts: &Facts) -> (Next, u32, String) {
    let server = facts.remote.clone().unwrap_or_default();
    let commits = |n: u32| ui::count(n as usize, "commit", "commits");
    if st.commit.is_none() {
        return (Next::Nothing, 0, "Make a first commit".into());
    }
    if st.operation.is_some() {
        return (Next::Nothing, 0, "Finish the merge first".into());
    }
    if st.head == Head::Detached {
        return (Next::Nothing, 0, "Switch to a branch first".into());
    }
    if facts.remote.is_none() {
        return (Next::Connect, 0, "This repo is only on this computer. Put it on a server.".into());
    }
    match &st.upstream {
        None => (Next::Publish, 0, format!("This branch is not on {server} yet. Push it there.")),
        Some(u) if u.gone => (Next::Publish, 0, format!("This branch was deleted on {server}. Push it again.")),
        Some(u) if u.behind > 0 => {
            let more =
                if u.ahead > 0 { format!(" You also have {} to push.", commits(u.ahead)) } else { String::new() };
            (Next::Pull, u.behind, format!("Pull {} from {server}.{more}", commits(u.behind)))
        }
        Some(u) if u.ahead > 0 => (Next::Push, u.ahead, format!("Push {} to {server}", commits(u.ahead))),
        Some(_) => (Next::Fetch, 0, String::new()),
    }
}

impl TopBar {
    fn show_sync(&self, st: &Status, facts: &Facts, busy: bool) {
        let (what, count, tip) = next(st, facts);
        self.fetch.set_visible(facts.remote.is_some());
        self.fetch.set_sensitive(!busy);
        let ago = facts
            .last_fetch
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or_else(|| "never".to_owned(), |d| ui::ago_short(d.as_secs() as i64));
        self.fetch_when.set_text(&ago);
        self.fetch.set_tooltip_text(Some("Look for new commits on the server. Your files stay as they are."));
        ui::name(&self.fetch, &format!("Fetch, last {ago}"));
        let word = match what {
            Next::Pull => "Pull",
            Next::Push => "Push",
            Next::Publish | Next::Connect => "Publish",
            Next::Fetch | Next::Nothing => "",
        };
        self.next.set_visible(!word.is_empty());
        self.next.set_sensitive(!busy);
        self.next_word.set_text(word);
        self.next_count.set_text(&if count > 0 { count.to_string() } else { String::new() });
        self.next_count.set_visible(count > 0);
        self.next.set_tooltip_text(Some(&tip));
        ui::name(&self.next, &tip);
    }
}

impl StatusBar {
    fn show_sync(&self, st: &Status, facts: &Facts) {
        self.sync.set_text(&match &st.upstream {
            _ if st.commit.is_none() => "No commits yet".to_owned(),
            _ if st.head == Head::Detached => "Not on a branch".to_owned(),
            Some(u) if !u.gone => format!("{} to push, {} to pull", u.ahead, u.behind),
            _ if facts.remote.is_none() => "Only on this computer".to_owned(),
            _ => "Branch not published".to_owned(),
        });
    }
}

impl App {
    pub fn show_sync(&self) {
        if let Some(s) = self.session() {
            let (st, facts) = (s.status.borrow(), s.facts.borrow());
            self.bar.show_sync(&st, &facts, self.is_busy());
            self.stat.show_sync(&st, &facts);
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
        match self.act("Fetching", |r, _, cancel, on_line| r.fetch(cancel, on_line)).await {
            Ok(()) => {
                let Some(s) = self.session() else { return };
                // The counts arrive with the refresh, so look at them directly.
                let repo = s.repo.clone();
                let behind = ui::blocking(move || {
                    Ok(repo.status(&headrail_core::Cancel::new())?.upstream.map_or(0, |u| u.behind))
                })
                .await
                .unwrap_or(0);
                self.toast(&if behind == 0 {
                    "Nothing new on the server".to_owned()
                } else {
                    format!("{} to pull", ui::count(behind as usize, "new commit", "new commits"))
                });
            }
            Err(e) => dialogs::show_error(&self, &e).await,
        }
    }

    pub async fn pull(self: Rc<Self>) {
        match self.act("Pulling", |r, cache, cancel, on_line| r.pull(cache, cancel, on_line)).await {
            Ok((Merged::AlreadyUpToDate, _)) => self.toast("Nothing to pull"),
            Ok((Merged::Done, _)) => self.toast("Pulled the new commits"),
            Ok((Merged::Conflicts, _)) => self.tell_conflicts(),
            Err(e) if e.kind == Kind::WouldOverwrite => self.offer_stash(&e, "pull").await,
            Err(e) => dialogs::show_error(&self, &e).await,
        }
    }

    pub fn tell_conflicts(self: &Rc<Self>) {
        self.show_view("changes");
        self.toast("Some changes conflict. Choose what to keep.");
    }

    pub async fn push(self: Rc<Self>) {
        let r = self.act("Pushing", |r, _, cancel, on_line| r.push(cancel, on_line)).await;
        if let Some(s) = self.session() {
            let refused = |e: &Error| matches!(e.kind, Kind::Diverged | Kind::PushRejected);
            s.push_refused.set(r.as_ref().is_err_and(refused));
        }
        match r {
            Ok(()) => self.toast("Pushed"),
            Err(e) if e.kind == Kind::Diverged => {
                let body = "Someone pushed to this branch. Pull their commits first, then push yours.";
                if dialogs::confirm(&self, "The server has commits that you do not have", body, "Pull", Tone::Normal)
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
            "The branch \u{201c}{branch}\u{201d} on the server becomes exactly like yours. {gone}\n\nHeadrail stops by itself if someone has pushed since you last checked."
        );
        if !dialogs::confirm(&self, "Force push?", &body, "Force push", Tone::Danger).await {
            return;
        }
        match self.act("Force pushing", move |r, _, cancel, on_line| r.force_push(&seen, cancel, on_line)).await {
            Ok(()) => self.toast("Pushed. The server has your version now."),
            Err(e) => dialogs::show_error(&self, &e).await,
        }
    }

    /// Offers a new repo on GitHub, or any other server by its address.
    async fn connect_server(self: Rc<Self>) {
        let Some(s) = self.session() else { return };
        if glib::find_program_in_path("gh").is_none() {
            return self.connect_address().await;
        }
        let f = Form::new("Publish on GitHub", "Publish");
        f.body.append(&ui::text(
            "Headrail creates an empty repo on GitHub with your login, then pushes this branch there.",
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
            title: "Publish to a server",
            hint: "Create an empty repo on GitHub, GitLab, Codeberg or your own server. Then paste its address here.",
            label: "Address",
            yes: "Publish",
            ..Default::default()
        };
        let Some(url) = dialogs::ask_text(&self, q, |t| {
            headrail_core::clone::check_url(&headrail_core::clone::expand_url(t)).err().map(|e| e.message)
        })
        .await
        else {
            return;
        };
        let url = headrail_core::clone::expand_url(&url);
        match self.act("Connecting", move |r, _, _, _| r.add_remote("origin", &url)).await {
            Ok(()) => self.push().await,
            Err(e) => dialogs::show_error(&self, &e).await,
        }
    }

    /// Something is in the way. Offers to put the changes aside and try again.
    pub async fn offer_stash(self: &Rc<Self>, e: &Error, then: &str) {
        let body =
            format!("{}\n\nHeadrail can stash your changes first. You can bring them back afterwards.", e.message);
        if !dialogs::confirm(self, "Your changes are in the way", &body, "Stash and go on", Tone::Normal).await {
            return;
        }
        match self.act("Stashing", |r, cache, cancel, _| r.stash("", cache, cancel)).await {
            Ok(_) if then == "pull" => Box::pin(self.clone().pull()).await,
            Ok(_) => {}
            Err(e) => dialogs::show_error(self, &e).await,
        }
    }

    /// "5 min ago" should not stay at "just now" forever.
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
    use headrail_core::status::Upstream;

    fn say(up: Option<(u32, u32, bool)>, remote: bool, commit: bool) -> (Next, u32) {
        let st = Status {
            head: Head::Branch("main".into()),
            commit: commit.then(|| "a".repeat(40)),
            upstream: up.map(|(ahead, behind, gone)| Upstream { name: "origin/main".into(), ahead, behind, gone }),
            stashes: 0,
            files: vec![],
            operation: None,
        };
        let f = Facts { remote: remote.then(|| "origin".into()), ..Default::default() };
        let (what, n, _) = next(&st, &f);
        (what, n)
    }

    #[test]
    fn the_button_offers_the_next_step() {
        assert_eq!(say(None, true, false).0, Next::Nothing);
        assert_eq!(say(None, false, true).0, Next::Connect);
        assert_eq!(say(None, true, true).0, Next::Publish);
        assert_eq!(say(Some((0, 0, true)), true, true).0, Next::Publish);
        assert_eq!(say(Some((2, 0, false)), true, true), (Next::Push, 2));
        assert_eq!(say(Some((2, 1, false)), true, true), (Next::Pull, 1));
        assert_eq!(say(Some((0, 0, false)), true, true).0, Next::Fetch);
    }
}
