//! The branch switcher and everything that can be done with branches.

use crate::dialogs::{self, Question, Tone};
use crate::picker::{Item, Picker};
use crate::ui;
use crate::window::{App, menu_button};
use adw::prelude::*;
use gtk::glib;
use perch_core::Kind;
use perch_core::branch::{Branch, Changes, Merged, tidy_branch_name};
use std::cell::RefCell;
use std::rc::Rc;

pub struct BranchPicker {
    pub popover: gtk::Popover,
    pub picker: Picker,
    list: Rc<RefCell<Vec<Branch>>>,
}

impl BranchPicker {
    pub fn new() -> Self {
        let picker = Picker::new("Find a branch", "Branches");
        picker.set_empty("No branch has this name", "Create it below.");
        let popover = gtk::Popover::builder().child(&picker.root).has_arrow(false).build();
        for (label, action) in [
            ("New branch\u{2026}", "win.new-branch"),
            ("Merge a branch into this one\u{2026}", "win.merge"),
            ("Rename this branch\u{2026}", "win.rename-branch"),
            ("Delete a branch\u{2026}", "win.delete-branch"),
            ("Deleted branches\u{2026}", "win.deleted-branches"),
            ("Pull requests\u{2026}", "win.pull-requests"),
            ("Open a pull request\u{2026}", "win.new-pull-request"),
        ] {
            let b = menu_button(label, action, &popover);
            if action.ends_with("pull-request") || action.ends_with("pull-requests") {
                // These are only for repos on GitHub.
                b.bind_property("sensitive", &b, "visible").sync_create().build();
            }
            picker.footer.append(&b);
        }
        Self { popover, picker, list: Rc::default() }
    }
}

fn items(list: &[Branch]) -> Vec<Item> {
    list.iter()
        .map(|b| Item {
            title: b.name.clone(),
            detail: match (&b.remote, b.elsewhere) {
                (Some(_), _) => "Only on the server".into(),
                (None, true) => "Open in another worktree".into(),
                _ => b.subject.clone(),
            },
            icon: "branch-symbolic",
            note: ui::ago(b.when),
            current: b.current,
            ..Default::default()
        })
        .collect()
}

/// Own branches first, then server branches that have no local copy.
fn useful(all: Vec<Branch>) -> Vec<Branch> {
    let own: Vec<String> = all.iter().filter(|b| b.remote.is_none()).map(|b| b.name.clone()).collect();
    let (mut a, b): (Vec<_>, Vec<_>) = all.into_iter().partition(|b| b.remote.is_none());
    a.extend(b.into_iter().filter(|b| {
        let short =
            b.remote.as_ref().and_then(|r| b.name.strip_prefix(r.as_str())?.strip_prefix('/')).unwrap_or(&b.name);
        short != "HEAD" && !own.iter().any(|o| o == short)
    }));
    a
}

impl App {
    pub fn connect_branches(self: &Rc<Self>) {
        let b = &self.branches;
        self.branch_button.button.set_popover(Some(&b.popover));
        b.popover.connect_show(glib::clone!(
            #[weak(rename_to = app)]
            self,
            move |_| {
                app.branches.picker.reset();
                ui::spawn(async move {
                    match app.load_branches().await {
                        Ok(v) => {
                            app.branches.picker.set_items(items(&v));
                            app.branches.list.replace(v);
                        }
                        Err(e) => app.toast(&e.message),
                    }
                });
            }
        ));
        let list = b.list.clone();
        b.picker.connect_chosen(glib::clone!(
            #[weak(rename_to = app)]
            self,
            move |i| {
                app.branches.popover.popdown();
                let b = list.borrow().get(i).cloned();
                if let Some(b) = b.filter(|b| !b.current) {
                    ui::spawn(app.switch_to(b));
                }
            }
        ));
    }

    async fn load_branches(&self) -> perch_core::Result<Vec<Branch>> {
        let Some(s) = self.session() else {
            return Ok(Vec::new());
        };
        let repo = s.repo.clone();
        ui::blocking(move || Ok(useful(repo.branches()?))).await
    }

    /// Asks what to do with changes, then switches.
    pub async fn switch_to(self: Rc<Self>, b: Branch) {
        if b.elsewhere {
            self.toast("This branch is open in another folder (a worktree)");
            return;
        }
        let Some(s) = self.session() else { return };
        let n = s.files().len();
        let mut how = Changes::Bring;
        if n > 0 {
            let here = s.status.borrow().branch().unwrap_or("this commit").to_owned();
            let to = b.name.clone();
            let title = format!("You have changes in {}", ui::count(n, "file", "files"));
            match dialogs::choose(&self, &title, &format!("They are not committed yet. Should they come along to \u{201c}{to}\u{201d}, or wait on \u{201c}{here}\u{201d} until you are back?"), &[("bring", "Bring them along"), ("stash", "Leave them here (stash)")]).await {
                Some(0) => {}
                Some(_) => how = Changes::Stash,
                None => return,
            }
        }
        self.switch_with(b, how).await;
    }

    async fn switch_with(self: Rc<Self>, b: Branch, how: Changes) {
        let to = b.clone();
        let r = self
            .act(&format!("Switching to {}", b.name), move |r, cache, cancel, on_line| {
                r.switch(&to, how, cache, cancel, on_line)
            })
            .await;
        match r {
            Ok(_) if how == Changes::Stash => self.toast("Switched. Your changes wait on the other branch."),
            Ok(_) => {}
            Err(e) if e.kind == Kind::WouldOverwrite && how == Changes::Bring => {
                let body = format!("{}\n\nPerch can leave them on this branch until you come back.", e.message);
                if dialogs::confirm(
                    &self,
                    "Your changes do not fit on that branch",
                    &body,
                    "Leave them here (stash)",
                    Tone::Normal,
                )
                .await
                {
                    Box::pin(self.switch_with(b, Changes::Stash)).await;
                }
            }
            Err(e) => dialogs::show_error(&self, &e).await,
        }
    }

    /// `from` is a commit to start at. Without it the branch starts here.
    pub async fn new_branch(self: Rc<Self>, from: Option<String>) {
        let Some(s) = self.session() else { return };
        let typed = self.branches.picker.search.text().trim().to_owned();
        self.branches.picker.search.set_text("");
        let here = s.status.borrow().branch().unwrap_or("this commit").to_owned();
        let changes = s.files().len();
        let hint = match (&from, changes) {
            (Some(c), _) => format!("It starts at commit {}. You switch to it right away.", &c[..7]),
            (None, 0) => {
                format!("It starts at \u{201c}{here}\u{201d}. You switch to it right away.")
            }
            (None, _) => {
                format!("It starts at \u{201c}{here}\u{201d}, and your changes come along.")
            }
        };
        let repo = s.repo.clone();
        let check = move |t: &str| repo.check_branch_name(&tidy_branch_name(t)).err().map(|e| e.message);
        let q = Question {
            title: "New branch",
            hint: &hint,
            label: "Name",
            start: &typed,
            yes: "Create",
            ..Default::default()
        };
        let Some(name) = dialogs::ask_text(&self, q, check).await else {
            return;
        };
        let name = tidy_branch_name(&name);
        let n = name.clone();
        match self
            .act("Creating the branch", move |r, cache, cancel, _| r.create_branch(&n, from.as_deref(), cache, cancel))
            .await
        {
            Ok(_) => self.toast(&format!("You are on \u{201c}{name}\u{201d} now")),
            Err(e) => dialogs::show_error(&self, &e).await,
        }
    }

    pub async fn rename_branch(self: Rc<Self>) {
        let Some(s) = self.session() else { return };
        let Some(old) = s.status.borrow().branch().map(str::to_owned) else {
            self.toast("You are not on a branch");
            return;
        };
        let hint = if s.status.borrow().upstream.is_some() {
            "Only the name on this computer changes. On the server it keeps the old name."
        } else {
            ""
        };
        let (repo, o) = (s.repo.clone(), old.clone());
        let check = move |t: &str| {
            let t = tidy_branch_name(t);
            if t == o { Some(String::new()) } else { repo.check_branch_name(&t).err().map(|e| e.message) }
        };
        let q = Question {
            title: "Rename the branch",
            hint,
            label: "Name",
            start: &old,
            yes: "Rename",
            ..Default::default()
        };
        let Some(new) = dialogs::ask_text(&self, q, check).await else {
            return;
        };
        if let Err(e) = self.act("Renaming", move |r, _, _, _| r.rename_branch(&old, &tidy_branch_name(&new))).await {
            dialogs::show_error(&self, &e).await;
        }
    }

    /// Lets the user pick one branch from a searchable list.
    pub async fn pick_branch(&self, title: &str, hint: &str, want: impl Fn(&Branch) -> bool) -> Option<Branch> {
        let mut list = match self.load_branches().await {
            Ok(l) => l,
            Err(e) => {
                self.toast(&e.message);
                return None;
            }
        };
        list.retain(want);
        let picker = Picker::new("Find a branch", "Branches");
        picker.set_empty("No branch to choose", "");
        picker.set_items(items(&list));
        self.pick_from(title, hint, &picker).await.and_then(|i| list.into_iter().nth(i))
    }

    pub async fn pick_from(&self, title: &str, hint: &str, picker: &Picker) -> Option<usize> {
        let body = ui::column(10);
        body.add_css_class("form");
        body.set_margin_bottom(18);
        if !hint.is_empty() {
            body.append(&ui::text(hint, &["dim-label"]));
        }
        body.append(&picker.root);
        let view = adw::ToolbarView::new();
        view.add_top_bar(&adw::HeaderBar::new());
        view.set_content(Some(&body));
        let d = adw::Dialog::builder().title(title).content_width(460).child(&view).build();
        let (tx, rx) = async_channel::bounded(1);
        let t = tx.clone();
        d.connect_closed(move |_| {
            let _ = t.try_send(None);
        });
        picker.connect_chosen(move |i| {
            let _ = tx.try_send(Some(i));
        });
        d.present(Some(&self.window));
        picker.reset();
        let r = rx.recv().await.ok().flatten();
        d.force_close();
        r
    }

    pub async fn delete_branch(self: Rc<Self>) {
        let hint = "The branch goes away on this computer only. You cannot delete the branch that you are on.";
        let Some(b) =
            self.pick_branch("Delete a branch", hint, |b| b.remote.is_none() && !b.current && !b.elsewhere).await
        else {
            return;
        };
        let Some(s) = self.session() else { return };
        let (repo, name) = (s.repo.clone(), b.name.clone());
        let safe = ui::blocking(move || repo.is_merged(&name)).await.unwrap_or(false);
        let body = if safe {
            "All its commits are also on another branch."
        } else {
            "It has commits that are on no other branch. Perch remembers where they are, so you can bring the branch back from \u{201c}Deleted branches\u{201d}."
        };
        if !dialogs::confirm(&self, &format!("Delete \u{201c}{}\u{201d}?", b.name), body, "Delete", Tone::Danger).await
        {
            return;
        }
        let gone = b.clone();
        match self.act("Deleting the branch", move |r, _, _, _| r.delete_branch(&gone)).await {
            Ok(()) => {
                let app = self.clone();
                self.toast_action(&format!("Deleted \u{201c}{}\u{201d}", b.name), "Undo", move || {
                    let (app, b) = (app.clone(), b.clone());
                    ui::spawn(async move {
                        let r = app
                            .act("Bringing the branch back", move |r, _, _, _| {
                                let d = r
                                    .deleted_branches()?
                                    .into_iter()
                                    .find(|d| d.name == b.name && d.commit == b.commit);
                                d.map_or(Ok(()), |d| r.bring_back_branch(&d))
                            })
                            .await;
                        match r {
                            Ok(()) => app.toast("The branch is back"),
                            Err(e) => dialogs::show_error(&app, &e).await,
                        }
                    });
                });
            }
            Err(e) => dialogs::show_error(&self, &e).await,
        }
    }

    pub async fn deleted_branches(self: Rc<Self>) {
        let Some(s) = self.session() else { return };
        let repo = s.repo.clone();
        let list = match ui::blocking(move || repo.deleted_branches()).await {
            Ok(l) => l,
            Err(e) => return dialogs::show_error(&self, &e).await,
        };
        let picker = Picker::new("Find a branch", "Deleted branches");
        picker.set_empty("Nothing here", "Branches that you delete in Perch show up here.");
        picker.set_items(
            list.iter()
                .map(|d| Item {
                    title: d.name.clone(),
                    detail: format!("Last commit {}", &d.commit[..7]),
                    icon: "edit-undo-symbolic",
                    note: ui::ago((d.when / 1000) as i64),
                    current: false,
                    ..Default::default()
                })
                .collect(),
        );
        let Some(d) = self
            .pick_from("Deleted branches", "Choose one to bring it back.", &picker)
            .await
            .and_then(|i| list.into_iter().nth(i))
        else {
            return;
        };
        match self.act("Bringing the branch back", move |r, _, _, _| r.bring_back_branch(&d)).await {
            Ok(()) => self.toast("The branch is back"),
            Err(e) => dialogs::show_error(&self, &e).await,
        }
    }

    pub async fn merge_branch(self: Rc<Self>) {
        let Some(s) = self.session() else { return };
        let Some(here) = s.status.borrow().branch().map(str::to_owned) else {
            self.toast("Switch to a branch first");
            return;
        };
        let hint = format!("Its commits are added to \u{201c}{here}\u{201d}. The other branch stays as it is.");
        let Some(b) = self.pick_branch(&format!("Merge into {here}"), &hint, |b| !b.current).await else {
            return;
        };
        let name = b.name.clone();
        match self
            .act(&format!("Merging {name}"), move |r, cache, cancel, on_line| r.merge(&b, cache, cancel, on_line))
            .await
        {
            Ok((Merged::AlreadyUpToDate, _)) => {
                self.toast(&format!("\u{201c}{here}\u{201d} already has everything from \u{201c}{name}\u{201d}"))
            }
            Ok((Merged::Done, _)) => self.toast(&format!("Merged \u{201c}{name}\u{201d} into \u{201c}{here}\u{201d}")),
            Ok((Merged::Conflicts, _)) => self.tell_conflicts(),
            Err(e) if e.kind == Kind::WouldOverwrite => self.offer_stash(&e, "").await,
            Err(e) => dialogs::show_error(&self, &e).await,
        }
    }

    // ------------------------------------------------------------ put aside

    pub async fn stash_all(self: Rc<Self>) {
        match self.act("Putting changes aside", |r, cache, cancel, _| r.stash(cache, cancel)).await {
            Ok(None) => self.toast("There are no changes to put aside"),
            Ok(Some(_)) => self.toast("Your changes are put aside. Bring them back below the file list."),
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
            picker.set_empty("Nothing is put aside", "");
            picker.set_items(
                list.iter()
                    .map(|s| Item {
                        title: s.title.clone(),
                        detail: String::new(),
                        icon: "folder-download-symbolic",
                        note: ui::ago(s.when),
                        current: false,
                        ..Default::default()
                    })
                    .collect(),
            );
            self.pick_from("Changes put aside (stash)", "Choose what to bring back.", &picker).await
        };
        let Some(st) = one.and_then(|i| list.into_iter().nth(i)) else {
            return;
        };
        let body = format!("\u{201c}{}\u{201d}, put aside {}.", st.title, ui::ago(st.when));
        match dialogs::choose(
            &self,
            "Bring these changes back?",
            &body,
            &[("pop", "Bring them back"), ("drop", "Delete them")],
        )
        .await
        {
            Some(0) => match self
                .act("Bringing changes back", move |r, cache, cancel, _| r.pop_stash(&st, cache, cancel))
                .await
            {
                Ok(_) => self.toast("Your changes are back"),
                Err(e) => dialogs::show_error(&self, &e).await,
            },
            Some(_) => match self.act("Deleting", move |r, _, _, _| r.drop_stash(&st)).await {
                Ok(()) => self.toast("Deleted. It is still listed under \u{201c}Deleted branches\u{201d}."),
                Err(e) => dialogs::show_error(&self, &e).await,
            },
            None => {}
        }
    }
}
