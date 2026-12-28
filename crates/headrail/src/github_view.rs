//! Pull requests: look at them, switch to one, open a new one.

use crate::dialogs::{self, Form, Tone};
use crate::ui;
use crate::window::App;
use adw::prelude::*;
use gtk::glib;
use headrail_core::github::{GitHub, NewPullRequest, PullRequest, is_web};
use headrail_core::{Cancel, Error, Kind, Repo, Result};
use std::rc::Rc;

pub fn with<T>(repo: &Repo, f: impl FnOnce(GitHub<'_>) -> Result<T>) -> Result<T> {
    match GitHub::of(repo)? {
        Some(g) => f(g),
        None => Err(Error::unsupported("This repo is not connected to GitHub.")),
    }
}

impl App {
    /// Opens a web page. Anything else that a server names is left alone.
    pub fn open_web(self: &Rc<Self>, url: &str) {
        if !is_web(url) {
            return self.toast("This is not a web address, so Headrail did not open it");
        }
        let l = gtk::UriLauncher::new(url);
        ui::spawn(glib::clone!(
            #[weak(rename_to = app)]
            self,
            async move {
                if let Err(e) = l.launch_future(Some(&app.window)).await
                    && !e.matches(gtk::DialogError::Dismissed)
                {
                    app.toast("No web browser is set up");
                }
            }
        ));
    }

    /// The page of this repo, at the current branch if the server has it.
    pub fn view_online(self: &Rc<Self>) {
        let Some(s) = self.session() else { return };
        let Some(mut url) = s.facts.borrow().web.clone() else {
            return self.toast("This repo has no page on the web that Headrail knows of");
        };
        if let Some(u) = &s.status.borrow().upstream
            && let Some((_, branch)) = u.name.split_once('/').filter(|_| s.facts.borrow().github && !u.gone)
        {
            url = format!("{url}/tree/{}", glib::Uri::escape_string(branch, Some("/"), false));
        }
        self.open_web(&url);
    }

    /// Text that someone else wrote on GitHub, with links that open in the browser.
    pub fn markdown(self: &Rc<Self>, body: &str) -> gtk::Label {
        let text = ui::text("", &[]);
        // Always well formed, which its tests check with random text.
        text.set_markup(&headrail_core::markdown::to_markup(body));
        text.set_selectable(true);
        text.connect_activate_link(glib::clone!(
            #[weak(rename_to = app)]
            self,
            #[upgrade_or]
            glib::Propagation::Stop,
            move |_, url| {
                app.open_web(url);
                glib::Propagation::Stop
            }
        ));
        text
    }

    pub async fn switch_to_pull_request(self: Rc<Self>, p: PullRequest) {
        let n = p.number;
        let r = self
            .act("Getting the pull request", move |r, _, cancel, on_line| with(r, |g| g.get(&p, cancel, on_line)))
            .await;
        match r {
            Ok(b) if b.current => self.toast("You are already on this branch"),
            Ok(b) => {
                self.clone().switch_to(b.clone()).await;
                let now = self.session().map(|s| s.repo.clone());
                let Some(repo) = now else { return };
                let on = ui::blocking(move || Ok(repo.status(&Cancel::new())?.branch().map(str::to_owned))).await;
                let short = b.remote.as_ref().and_then(|r| b.name.strip_prefix(&format!("{r}/"))).unwrap_or(&b.name);
                if on.ok().flatten().as_deref() == Some(short) {
                    self.toast(&format!("You are on pull request #{n} now"));
                }
            }
            Err(e) => dialogs::show_error(&self, &e).await,
        }
    }

    pub async fn new_pull_request(self: Rc<Self>) {
        let Some(s) = self.session() else { return };
        let (branch, title, commits) = {
            let st = s.status.borrow();
            let last = s.facts.borrow().last.as_ref().map(|c| c.subject.clone()).unwrap_or_default();
            (st.branch().map(str::to_owned), last, s.files().len())
        };
        let Some(branch) = branch else {
            return self.toast("You are not on a branch");
        };
        let repo = s.repo.clone();
        let bases = match ui::blocking(move || with(&repo, |g| g.bases())).await {
            Ok(b) => b,
            Err(e) => return dialogs::show_error(&self, &e).await,
        };
        if bases.is_empty() {
            return dialogs::tell(
                &self,
                "The server has no branches yet",
                "Push your main branch first. Then make a new branch for the pull request.",
            )
            .await;
        }
        if bases[0] == branch {
            if dialogs::confirm(
                &self,
                &format!("You are on \u{201c}{branch}\u{201d} itself"),
                "A pull request asks to bring one branch into another. Make a new branch, commit there, then open the pull request.",
                "New branch\u{2026}",
                Tone::Normal,
            )
            .await
            {
                self.new_branch(None).await;
            }
            return;
        }
        let f = Form::new("Open a pull request", "Open it");
        let mut hint = format!(
            "Headrail sends \u{201c}{branch}\u{201d} to GitHub if needed, then asks to bring it into the branch below."
        );
        if commits > 0 {
            hint.push_str(&format!(
                " Your changes in {} are not committed, so they are not part of it.",
                ui::count(commits, "file", "files")
            ));
        }
        f.body.append(&ui::text(&hint, &["dim-label"]));
        let name = dialogs::entry("Title", &title);
        let names: Vec<&str> = bases.iter().map(String::as_str).filter(|b| *b != branch).collect();
        let into = adw::ComboRow::builder().title("Into").model(&gtk::StringList::new(&names)).build();
        let draft = adw::SwitchRow::builder().title("Draft").subtitle("Not ready to be merged yet").build();
        f.body.append(&dialogs::group(&[name.upcast_ref(), into.upcast_ref(), draft.upcast_ref()]));
        let text = gtk::TextView::builder()
            .wrap_mode(gtk::WrapMode::WordChar)
            .accepts_tab(false)
            .top_margin(10)
            .bottom_margin(10)
            .left_margin(12)
            .right_margin(12)
            .build();
        ui::name(&text, "Description");
        let scroll = gtk::ScrolledWindow::builder().child(&text).min_content_height(120).css_classes(["card"]).build();
        f.body.append(&ui::label("Description (optional)", &["heading"]));
        f.body.append(&scroll);
        let yes = f.yes.clone();
        let test = move |r: &adw::EntryRow| yes.set_sensitive(!r.text().trim().is_empty());
        test(&name);
        name.connect_changed(test);
        let names: Vec<String> = names.into_iter().map(str::to_owned).collect();
        let first = name.clone();
        f.yes.connect_clicked(glib::clone!(
            #[weak(rename_to = app)]
            self,
            #[strong(rename_to = problem)]
            f.problem,
            #[strong(rename_to = dialog)]
            f.dialog,
            move |yes| {
                let b = text.buffer();
                let new = NewPullRequest {
                    title: name.text().trim().to_owned(),
                    body: b.text(&b.start_iter(), &b.end_iter(), false).into(),
                    base: names.get(into.selected() as usize).cloned().unwrap_or_default(),
                    draft: draft.is_active(),
                };
                let (problem, dialog, yes) = (problem.clone(), dialog.clone(), yes.clone());
                yes.set_sensitive(false);
                ui::spawn(async move {
                    let r = app
                        .act("Opening the pull request", move |r, _, cancel, on_line| {
                            with(r, |g| g.create(&new, cancel, on_line))
                        })
                        .await;
                    yes.set_sensitive(true);
                    match r {
                        Ok(url) => {
                            dialog.close();
                            app.pulls.forget();
                            app.refresh_pulls();
                            let a = app.clone();
                            app.toast_action("The pull request is open", "Show it", move || a.open_web(&url));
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
}
