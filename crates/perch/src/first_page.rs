//! What a window without a repo shows: the repos from before, and three ways
//! to get to another one.

use crate::ui;
use crate::window::{App, COMMANDS, page};
use adw::prelude::*;
use gtk::glib;
use std::rc::Rc;

pub struct FirstPage {
    pub root: gtk::ScrolledWindow,
    title: gtk::Label,
    repos: gtk::Box,
}

/// One line that can be clicked: what it is, more about it, and its keys.
fn line(title: &str, detail: &str, code: bool, keys: &str) -> gtk::Button {
    let b = ui::row(12);
    let t = ui::label(title, &[]);
    t.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
    b.append(&t);
    let d = ui::label(detail, if code { &["m", "faint"] } else { &["faint"] });
    d.set_ellipsize(gtk::pango::EllipsizeMode::Start);
    d.set_hexpand(true);
    b.append(&d);
    if !keys.is_empty() {
        let k = ui::label(keys, &["m", "faint"]);
        k.set_ellipsize(gtk::pango::EllipsizeMode::None);
        b.append(&k);
    }
    let w = gtk::Button::builder().child(&b).css_classes(["line"]).build();
    ui::name(&w, &format!("{title}, {detail}"));
    w
}

/// Words are easier to read than GTK's own notation.
fn keys(command: &str) -> String {
    let first = COMMANDS.iter().find(|c| c.name == command).and_then(|c| c.keys.first());
    let parsed = first.and_then(|k| gtk::accelerator_parse(*k));
    parsed.map_or_else(String::new, |(k, m)| gtk::accelerator_get_label(k, m).replace('+', " "))
}

impl FirstPage {
    pub fn new() -> Self {
        let title = ui::label("Recent", &["lab"]);
        let repos = ui::column(0);
        let all = ui::column(0);
        all.append(&title);
        all.append(&repos);
        all.append(&ui::label("Start", &["lab"]));
        for (title, text, command) in [
            ("Open\u{2026}", "A folder on this computer", "add-repo"),
            ("Clone\u{2026}", "A link from GitHub or another server", "clone-repo"),
            ("Create\u{2026}", "A new repo", "new-repo"),
        ] {
            let b = line(title, text, false, &keys(command));
            b.set_action_name(Some(&format!("win.{command}")));
            all.append(&b);
        }
        all.add_css_class("first-page");
        Self { root: ui::scroll(&page(&all)), title, repos }
    }
}

impl App {
    pub fn fill_first_page(self: &Rc<Self>) {
        let p = &self.first;
        ui::clear(&p.repos);
        let repos = self.settings.borrow().repos.clone();
        p.title.set_visible(!repos.is_empty());
        for r in repos {
            let name = r.file_name().map_or_else(|| r.display().to_string(), |n| n.to_string_lossy().into_owned());
            let b = line(&name, &crate::dialogs::short(&r), true, "");
            b.set_tooltip_text(Some(&r.display().to_string()));
            b.connect_clicked(glib::clone!(
                #[weak(rename_to = app)]
                self,
                move |_| app.open(r.clone())
            ));
            p.repos.append(&b);
        }
    }
}
