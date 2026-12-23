//! Pull requests: look at them, switch to one, open a new one.

use crate::dialogs::{self, Form, Tone};
use crate::picker::{Item, Picker};
use crate::ui;
use crate::window::App;
use adw::prelude::*;
use gtk::glib;
use perch_core::github::{Check, CheckState, GitHub, NewPullRequest, PullRequest, is_web};
use perch_core::{Cancel, Error, Kind, Repo, Result};
use std::cell::RefCell;
use std::rc::Rc;

fn with<T>(repo: &Repo, f: impl FnOnce(GitHub<'_>) -> Result<T>) -> Result<T> {
    match GitHub::of(repo)? {
        Some(g) => f(g),
        None => Err(Error::unsupported("This repo is not connected to GitHub.")),
    }
}

fn icon(s: Option<CheckState>) -> &'static str {
    match s {
        Some(CheckState::Passed) => "check-passed-symbolic",
        Some(CheckState::Failed) => "check-failed-symbolic",
        Some(CheckState::Running) => "check-running-symbolic",
        Some(CheckState::Skipped) | None => "branch-symbolic",
    }
}

/// Colour comes on top of a different shape and a word, never alone.
fn tone(s: Option<CheckState>) -> &'static str {
    match s {
        Some(CheckState::Passed) => "check-passed",
        Some(CheckState::Failed) => "check-failed",
        Some(CheckState::Running) => "check-running",
        Some(CheckState::Skipped) | None => "",
    }
}

/// How the checks went, in a few words.
fn summary(pr: &PullRequest) -> String {
    let failed = pr.count(CheckState::Failed);
    match pr.state() {
        Some(CheckState::Failed) => format!("{} failed", ui::count(failed, "check", "checks")),
        Some(CheckState::Running) => "Checks are running".into(),
        Some(CheckState::Passed) => "Checks passed".into(),
        _ => String::new(),
    }
}

fn updated(pr: &PullRequest) -> String {
    glib::DateTime::from_iso8601(&pr.updated, None).map_or_else(|_| String::new(), |d| ui::ago(d.to_unix()))
}

fn page(title: &str, child: &impl IsA<gtk::Widget>) -> adw::NavigationPage {
    let view = adw::ToolbarView::new();
    view.add_top_bar(&adw::HeaderBar::new());
    view.set_content(Some(child));
    adw::NavigationPage::new(&view, title)
}

impl App {
    /// Opens a web page. Anything else that a server names is left alone.
    pub fn open_web(self: &Rc<Self>, url: &str) {
        if !is_web(url) {
            return self.toast("This is not a web address, so Perch did not open it");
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
            return self.toast("This repo has no page on the web that Perch knows of");
        };
        if let Some(u) = &s.status.borrow().upstream
            && let Some((_, branch)) = u.name.split_once('/').filter(|_| s.facts.borrow().github && !u.gone)
        {
            url = format!("{url}/tree/{}", glib::Uri::escape_string(branch, Some("/"), false));
        }
        self.open_web(&url);
    }

    pub async fn pull_requests(self: Rc<Self>) {
        let Some(s) = self.session() else { return };
        let picker = Picker::new("Find a pull request", "Pull requests");
        picker.set_empty("Nothing found", "Try other words.");
        let wait = ui::column(12);
        wait.set_valign(gtk::Align::Center);
        wait.append(&adw::Spinner::builder().width_request(32).height_request(32).build());
        let l = ui::label("Asking GitHub\u{2026}", &["dim-label"]);
        l.set_halign(gtk::Align::Center);
        wait.append(&l);
        let none = adw::StatusPage::builder().css_classes(["compact"]).build();
        let stack = gtk::Stack::builder().vhomogeneous(false).vexpand(true).build();
        let list = ui::column(0);
        list.add_css_class("form");
        list.set_margin_bottom(18);
        list.append(&picker.root);
        stack.add_named(&wait, Some("wait"));
        stack.add_named(&none, Some("none"));
        stack.add_named(&list, Some("list"));
        let nav = adw::NavigationView::new();
        nav.push(&page("Pull requests", &stack));
        let d =
            adw::Dialog::builder().title("Pull requests").content_width(560).content_height(560).child(&nav).build();
        let cancel = Cancel::new();
        let c = cancel.clone();
        d.connect_closed(move |_| c.cancel());
        d.present(Some(&self.window));

        let all: Rc<RefCell<Vec<PullRequest>>> = Rc::default();
        picker.connect_chosen(glib::clone!(
            #[weak(rename_to = app)]
            self,
            #[weak]
            nav,
            #[weak]
            d,
            #[strong]
            all,
            move |i| {
                if let Some(p) = all.borrow().get(i) {
                    nav.push(&app.pull_request_page(p, &d));
                }
            }
        ));
        let repo = s.repo.clone();
        let stop = cancel.clone();
        let r = ui::blocking(move || with(&repo, |g| g.pull_requests(&stop))).await;
        if cancel.is_cancelled() {
            return;
        }
        match r {
            Ok(v) if v.is_empty() => {
                none.set_icon_name(Some("object-select-symbolic"));
                none.set_title("No open pull requests");
                none.set_description(Some("A pull request asks others to look at a branch and take it over."));
                let b = gtk::Button::builder()
                    .label("Open one\u{2026}")
                    .css_classes(["pill"])
                    .halign(gtk::Align::Center)
                    .build();
                b.connect_clicked(glib::clone!(
                    #[weak(rename_to = app)]
                    self,
                    #[weak]
                    d,
                    move |_| {
                        d.close();
                        ui::spawn(app.new_pull_request());
                    }
                ));
                none.set_child(Some(&b));
                stack.set_visible_child_name("none");
            }
            Ok(v) => {
                picker.set_items(
                    v.iter()
                        .map(|p| Item {
                            title: p.title.clone(),
                            detail: format!(
                                "#{} by {} \u{b7} {}{}",
                                p.number,
                                p.author,
                                updated(p),
                                if p.draft { " \u{b7} draft" } else { "" }
                            ),
                            icon: icon(p.state()),
                            note: summary(p),
                            tone: tone(p.state()),
                            ..Default::default()
                        })
                        .collect(),
                );
                all.replace(v);
                stack.set_visible_child_name("list");
                picker.reset();
            }
            Err(e) => {
                none.set_icon_name(Some("dialog-information-symbolic"));
                none.set_title(if e.kind == Kind::Auth { "Log in to GitHub first" } else { "No answer from GitHub" });
                none.set_description(Some(&glib::markup_escape_text(&e.message)));
                if e.kind == Kind::Auth {
                    let b = gtk::Button::builder()
                        .label("Copy \u{201c}gh auth login\u{201d}")
                        .css_classes(["pill"])
                        .halign(gtk::Align::Center)
                        .build();
                    b.connect_clicked(glib::clone!(
                        #[weak(rename_to = app)]
                        self,
                        move |_| {
                            app.window.clipboard().set_text("gh auth login");
                            app.toast("Copied");
                        }
                    ));
                    none.set_child(Some(&b));
                } else if !e.details.is_empty() {
                    let x = gtk::Expander::builder()
                        .label("The exact message")
                        .child(&dialogs::git_output(&e.details))
                        .build();
                    none.set_child(Some(&x));
                }
                stack.set_visible_child_name("none");
            }
        }
    }

    fn pull_request_page(self: &Rc<Self>, p: &PullRequest, d: &adw::Dialog) -> adw::NavigationPage {
        let b = ui::column(14);
        b.add_css_class("form");
        b.set_margin_bottom(18);
        let title = ui::text(&p.title, &["title-3"]);
        b.append(&title);
        // Only a branch in someone's fork needs its owner.
        let fork = p.from.as_ref().filter(|(o, n)| !p.url.contains(&format!("/{o}/{n}/")));
        let from = fork.map_or_else(String::new, |(o, _)| format!("{o}:"));
        let line = format!(
            "#{} by {} \u{b7} {from}{} into {} \u{b7} {}{}",
            p.number,
            p.author,
            p.branch,
            p.base,
            updated(p),
            if p.draft { " \u{b7} draft" } else { "" }
        );
        b.append(&ui::text(&line, &["dim-label"]));
        let buttons = ui::row(8);
        let go = gtk::Button::builder().label("Switch to it").css_classes(["suggested-action"]).build();
        let web = gtk::Button::with_label("Open in the browser");
        buttons.append(&go);
        buttons.append(&web);
        b.append(&buttons);
        go.connect_clicked(glib::clone!(
            #[weak(rename_to = app)]
            self,
            #[weak]
            d,
            #[strong]
            p,
            move |_| {
                d.close();
                ui::spawn(app.switch_to_pull_request(p.clone()));
            }
        ));
        let url = p.url.clone();
        web.connect_clicked(glib::clone!(
            #[weak(rename_to = app)]
            self,
            move |_| app.open_web(&url)
        ));
        if !p.checks.is_empty() {
            b.append(&self.checks(&p.checks));
        }
        if !p.body.trim().is_empty() {
            let text = self.markdown(&p.body);
            b.append(&ui::label("Description", &["heading"]));
            b.append(&text);
        }
        let scroll = gtk::ScrolledWindow::builder().child(&b).hscrollbar_policy(gtk::PolicyType::Never).build();
        page(&format!("Pull request #{}", p.number), &scroll)
    }

    /// Text that someone else wrote on GitHub, with links that open in the browser.
    fn markdown(self: &Rc<Self>, body: &str) -> gtk::Label {
        let text = ui::text("", &[]);
        // Always well formed, which its tests check with random text.
        text.set_markup(&perch_core::markdown::to_markup(body));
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

    fn checks(self: &Rc<Self>, all: &[Check]) -> adw::PreferencesGroup {
        let g = adw::PreferencesGroup::builder().title("Checks").build();
        let mut all: Vec<&Check> = all.iter().collect();
        let rank = |s| match s {
            CheckState::Failed => 0,
            CheckState::Running => 1,
            CheckState::Passed => 2,
            CheckState::Skipped => 3,
        };
        all.sort_by_key(|c| rank(c.state));
        let more = all.len().saturating_sub(40);
        for c in all.into_iter().take(40) {
            let word = match c.state {
                CheckState::Failed => "Failed",
                CheckState::Running => "Still running",
                CheckState::Passed => "Passed",
                CheckState::Skipped => "Skipped",
            };
            let r = adw::ActionRow::builder().use_markup(false).title(&c.name).subtitle(word).build();
            let sign = gtk::Image::from_icon_name(match c.state {
                CheckState::Skipped => "action-unavailable-symbolic",
                s => icon(Some(s)),
            });
            let class = tone(Some(c.state));
            if !class.is_empty() {
                sign.add_css_class(class);
                r.add_css_class(&format!("{class}-row"));
            }
            r.add_prefix(&sign);
            if is_web(&c.url) {
                r.set_activatable(true);
                r.add_suffix(&gtk::Image::from_icon_name("adw-external-link-symbolic"));
                let url = c.url.clone();
                r.connect_activated(glib::clone!(
                    #[weak(rename_to = app)]
                    self,
                    move |_| app.open_web(&url)
                ));
            }
            g.add(&r);
        }
        if more > 0 {
            g.set_description(Some(&format!("{more} more are on GitHub.")));
        }
        g
    }

    async fn switch_to_pull_request(self: Rc<Self>, p: PullRequest) {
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
                "Send your main branch first. Then make a new branch for the pull request.",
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
            "Perch sends \u{201c}{branch}\u{201d} to GitHub if needed, then asks to bring it into the branch below."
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
        text.update_property(&[gtk::accessible::Property::Label("Description")]);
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
