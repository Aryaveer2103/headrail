mod add_repo;
mod agent_view;
mod agents_view;
mod app_dialogs;
mod branches;
mod changes;
mod clean_view;
mod command;
mod conflicts;
mod dialogs;
mod diff_pane;
mod diff_view;
mod file_list;
mod first_page;
mod github_view;
mod glyph;
mod graph_view;
mod highlight;
mod history_view;
mod messages;
mod picker;
mod pulls_view;
mod recover_view;
mod review_view;
mod settings;
mod shell;
mod stash_view;
mod stashes;
mod sync_view;
#[cfg(debug_assertions)]
mod testing;
mod theme;
mod timing;
mod tools;
mod ui;
mod watcher;
mod window;
mod windows;

use adw::prelude::*;
use gtk::{gdk, gio, glib};
use std::cell::OnceCell;
use std::rc::Rc;
use std::time::Instant;

/// Change this together with the files in data/ if the project moves.
pub const APP_ID: &str = "io.github.aryaveer2103.Headrail";

fn main() -> glib::ExitCode {
    let started = Instant::now();
    headrail_core::memory::use_few_heaps();
    // Before anything that needs a display.
    if std::env::args_os().nth(1).is_some_and(|a| a == "--version" || a == "-V") {
        println!("headrail {}", env!("CARGO_PKG_VERSION"));
        return glib::ExitCode::SUCCESS;
    }
    if command::run(&std::env::args_os().skip(1).collect::<Vec<_>>()) {
        return glib::ExitCode::SUCCESS;
    }
    let gtk_app = adw::Application::builder().application_id(APP_ID).flags(gio::ApplicationFlags::HANDLES_OPEN).build();
    gtk_app.connect_startup(|_| {
        // A text that can be copied would be marked as a whole as soon as the keyboard gets to it.
        if let Some(s) = gtk::Settings::default() {
            s.set_gtk_label_select_on_focus(false);
        }
        let icons = glib::Bytes::from_static(include_bytes!(concat!(env!("OUT_DIR"), "/icons.gresource")));
        match gio::Resource::from_data(&icons) {
            Ok(r) => gio::resources_register(&r),
            Err(e) => eprintln!("headrail: the icons could not be loaded: {e}"),
        }
        let css = gtk::CssProvider::new();
        css.load_from_string(include_str!("style.css"));
        if let Some(d) = gdk::Display::default() {
            theme::start(&d);
            gtk::style_context_add_provider_for_display(&d, &css, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
            let icons = gtk::IconTheme::for_display(&d);
            icons.add_resource_path("/headrail/icons");
        }
    });
    // Made at the first use, because a second Headrail only sends its folder to
    // the first one and ends.
    let all: Rc<OnceCell<Rc<windows::Windows>>> = Rc::default();
    let get = move |g: &adw::Application| all.get_or_init(|| windows::Windows::new(g, started)).clone();
    let g2 = get.clone();
    gtk_app.connect_activate(move |g| g2(g).activate());
    gtk_app.connect_open(move |g, files, _| {
        let all = get(g);
        for p in files.iter().filter_map(gio::prelude::FileExt::path) {
            all.open(p);
        }
    });
    gtk_app.run()
}
