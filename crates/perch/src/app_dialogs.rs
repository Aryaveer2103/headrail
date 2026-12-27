//! Settings, the command palette, the list of shortcuts, and About.

use crate::dialogs;
use crate::picker::{Item, Picker};
use crate::settings::Theme;
use crate::tools;
use crate::ui;
use crate::window::{App, COMMANDS, Command};
use adw::prelude::*;
use gtk::glib;
use perch_core::RepoPath;
use perch_core::branch::Branch;
use std::path::PathBuf;
use std::rc::Rc;

fn keys(c: &Command) -> Option<String> {
    let (key, mods) = gtk::accelerator_parse(*c.keys.first()?)?;
    Some(gtk::accelerator_get_label(key, mods).into())
}

fn combo(title: &str, names: &[&str], now: usize, then: impl Fn(usize) + 'static) -> adw::ComboRow {
    let r = adw::ComboRow::builder().title(title).model(&gtk::StringList::new(names)).selected(now as u32).build();
    r.connect_selected_notify(move |r| then(r.selected() as usize));
    r
}

fn switch(title: &str, text: &str, on: bool, then: impl Fn(bool) + 'static) -> adw::SwitchRow {
    let r = adw::SwitchRow::builder().title(title).subtitle(text).active(on).build();
    r.connect_active_notify(move |r| then(r.is_active()));
    r
}

/// Where "Go to anything" can go.
#[derive(Clone)]
pub enum Place {
    Run(&'static str),
    Branch(Branch),
    Repo(PathBuf),
    File(RepoPath),
}

impl App {
    /// Every place and every action, in one list that is searched by typing.
    pub fn fill_go_to(self: &Rc<Self>, picker: &Picker) {
        let mut places = Vec::new();
        let mut items = Vec::new();
        let mut add = |place, title: String, detail: &str, note: String| {
            places.push(place);
            items.push(Item { title, detail: detail.to_owned(), note, ..Default::default() });
        };
        let usable = |c: &&Command| {
            c.name != "palette"
                && self.window.lookup_action(c.name).is_some_and(|a| gtk::gio::prelude::ActionExt::is_enabled(&a))
        };
        for c in COMMANDS.iter().filter(usable) {
            add(Place::Run(c.name), c.title.into(), "", keys(c).unwrap_or_default());
        }
        let now = self.session().map(|s| s.repo.root().to_owned());
        for b in self.near_branches().into_iter().filter(|b| !b.current) {
            add(Place::Branch(b.clone()), b.name, "Branch", String::new());
        }
        for p in self.settings.borrow().repos.iter().filter(|p| Some(*p) != now.as_ref()) {
            let name = p.file_name().map_or_else(|| p.display().to_string(), |n| n.to_string_lossy().into_owned());
            add(Place::Repo(p.clone()), name, "Repo", dialogs::short(p));
        }
        if let Some(s) = self.session() {
            for f in s.files().iter().take(500) {
                add(Place::File(f.path.clone()), f.path.to_string(), "Changed file", String::new());
            }
        }
        self.places.replace(places);
        picker.set_items(items);
        picker.reset();
    }

    pub fn go_to_place(self: &Rc<Self>, i: usize) {
        let place = self.places.borrow().get(i).cloned();
        match place {
            Some(Place::Run(name)) => self.run(name),
            Some(Place::Branch(b)) => ui::spawn(self.clone().switch_to(b)),
            Some(Place::Repo(p)) => self.open(p),
            Some(Place::File(p)) => {
                self.show_view("changes");
                self.changes.search.set_text("");
                self.changes.list.select(&p);
                self.show_change(&p);
                self.changes.split.enter();
            }
            None => {}
        }
    }

    pub fn toggle_split(self: &Rc<Self>) {
        self.change(|s| s.side_by_side = !s.side_by_side);
    }

    fn change(self: &Rc<Self>, f: impl FnOnce(&mut crate::settings::Settings)) {
        f(&mut self.settings.borrow_mut());
        self.apply_look_everywhere();
        self.save_settings();
    }

    pub fn settings_dialog(self: &Rc<Self>) {
        let s = self.settings.borrow().clone();
        let page = adw::PreferencesPage::new();
        let with = |f: fn(&Rc<App>, usize)| {
            let app = Rc::downgrade(self);
            move |i| {
                if let Some(a) = app.upgrade() {
                    f(&a, i);
                }
            }
        };
        let flag = |f: fn(&mut crate::settings::Settings, bool)| {
            let app = Rc::downgrade(self);
            move |on| {
                if let Some(a) = app.upgrade() {
                    a.change(|s| f(s, on));
                }
            }
        };
        let look = adw::PreferencesGroup::builder().title("Look").build();
        look.add(&combo(
            "Light or dark",
            &["Like the system", "Light", "Dark"],
            s.theme as usize,
            with(|a, i| a.change(|s| s.theme = [Theme::System, Theme::Light, Theme::Dark][i.min(2)])),
        ));
        look.add(&switch(
            "Side by side",
            "Shows the old and the new version next to each other",
            s.side_by_side,
            flag(|s, on| s.side_by_side = on),
        ));
        look.add(&switch(
            "Blue and orange",
            "For added and deleted lines, instead of green and red",
            s.other_colors,
            flag(|s, on| s.other_colors = on),
        ));
        page.add(&look);

        let programs = adw::PreferencesGroup::builder()
            .title("Programs")
            .description("Perch lists the ones that it finds on this computer.")
            .build();
        let (names, ids) = tools::editor_choices();
        let now = ids.iter().position(|i| *i == s.editor).unwrap_or(0);
        programs.add(&combo(
            "Editor",
            &names,
            now,
            with(|a, i| {
                let id = tools::editor_choices().1.get(i).copied().unwrap_or_default();
                a.change(|s| s.editor = id.into());
            }),
        ));
        let (names, ids) = tools::terminal_choices();
        if !names.is_empty() {
            let now = ids.iter().position(|i| *i == s.terminal).unwrap_or(0);
            programs.add(&combo(
                "Terminal",
                &names,
                now,
                with(|a, i| {
                    let id = tools::terminal_choices().1.get(i).copied().unwrap_or_default();
                    a.change(|s| s.terminal = id.into());
                }),
            ));
        }
        page.add(&programs);

        if self.session().is_some() {
            let you = adw::PreferencesGroup::builder().title("This repo").build();
            let r = adw::ActionRow::builder()
                .title("Name and email")
                .subtitle("Git writes them into every commit")
                .activatable(true)
                .build();
            r.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
            r.connect_activated(glib::clone!(
                #[weak(rename_to = app)]
                self,
                move |_| ui::spawn(async move {
                    if dialogs::identity(&app).await {
                        app.refresh();
                    }
                })
            ));
            you.add(&r);
            let r = adw::ActionRow::builder()
                .title("Checkpoints for your agent")
                .subtitle("Save one by itself whenever Claude Code or Codex starts working in this repo")
                .activatable(true)
                .build();
            r.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
            r.connect_activated(glib::clone!(
                #[weak(rename_to = app)]
                self,
                move |_| ui::spawn(app.agent_checkpoints())
            ));
            you.add(&r);
            page.add(&you);
        }
        let d = adw::PreferencesDialog::builder().title("Settings").build();
        d.add(&page);
        d.present(Some(&self.window));
    }

    pub fn shortcuts_dialog(&self) {
        let list = gtk::ListBox::builder()
            .css_classes(["boxed-list"])
            .selection_mode(gtk::SelectionMode::None)
            .valign(gtk::Align::Start)
            .build();
        let row = |title: &str, keys: String| {
            let r = adw::ActionRow::builder().title(title).build();
            r.add_suffix(&ui::label(&keys, &["dim-label", "numeric"]));
            list.append(&r);
        };
        row("Commit, while writing the message", "Ctrl+Enter".into());
        for c in COMMANDS {
            if let Some(k) = keys(c) {
                row(c.title, k);
            }
        }
        let b = ui::column(0);
        b.add_css_class("form");
        b.set_margin_bottom(18);
        b.append(&list);
        let view = adw::ToolbarView::new();
        view.add_top_bar(&adw::HeaderBar::new());
        view.set_content(Some(
            &gtk::ScrolledWindow::builder().child(&b).hscrollbar_policy(gtk::PolicyType::Never).build(),
        ));
        adw::Dialog::builder()
            .title("Keyboard shortcuts")
            .content_width(520)
            .content_height(620)
            .child(&view)
            .build()
            .present(Some(&self.window));
    }

    pub fn about(&self) {
        adw::AboutDialog::builder()
            .application_name("Perch")
            .application_icon("perch")
            .version(env!("CARGO_PKG_VERSION"))
            .developer_name("The Perch contributors")
            .license_type(gtk::License::Gpl30)
            .comments("A simple git app for Linux, with a review mode for changes made by coding agents.\n\nBuilt with Claude Code. Not made by or connected with GitHub.")
            .build()
            .present(Some(&self.window));
    }
}
