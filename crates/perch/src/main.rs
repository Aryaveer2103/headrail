mod add_repo;
mod app_dialogs;
mod branches;
mod changes;
mod conflicts;
mod dialogs;
mod diff_pane;
mod diff_view;
mod file_list;
mod github_view;
mod highlight;
mod history_view;
mod messages;
mod picker;
mod review_view;
mod settings;
mod stash_view;
mod sync_view;
#[cfg(debug_assertions)]
mod testing;
mod timing;
mod tools;
mod ui;
mod watcher;
mod window;

use adw::prelude::*;
use gtk::{gdk, gio, glib};
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;

/// Change this together with the files in data/ if the project moves.
pub const APP_ID: &str = "io.github.perch_git.Perch";

fn main() -> glib::ExitCode {
    let started = Instant::now();
    perch_core::memory::use_few_heaps();
    // Before anything that needs a display.
    if std::env::args_os().nth(1).is_some_and(|a| a == "--version" || a == "-V") {
        println!("perch {}", env!("CARGO_PKG_VERSION"));
        return glib::ExitCode::SUCCESS;
    }
    let gtk_app = adw::Application::builder().application_id(APP_ID).flags(gio::ApplicationFlags::HANDLES_OPEN).build();
    let app: Rc<RefCell<Option<Rc<window::App>>>> = Rc::default();
    gtk_app.connect_startup(|_| {
        let icons = glib::Bytes::from_static(include_bytes!(concat!(env!("OUT_DIR"), "/icons.gresource")));
        match gio::Resource::from_data(&icons) {
            Ok(r) => gio::resources_register(&r),
            Err(e) => eprintln!("perch: the icons could not be loaded: {e}"),
        }
        let css = gtk::CssProvider::new();
        css.load_from_string(include_str!("style.css"));
        if let Some(d) = gdk::Display::default() {
            gtk::style_context_add_provider_for_display(&d, &css, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
            let icons = gtk::IconTheme::for_display(&d);
            icons.add_resource_path("/perch/icons");
        }
    });
    let show = move |g: &adw::Application, path: Option<std::path::PathBuf>| {
        let existing = app.borrow().clone().filter(|a| a.window.application().is_some());
        let (a, new) = match existing {
            Some(a) => (a, false),
            None => {
                let a = window::App::new(g, started);
                app.replace(Some(a.clone()));
                (a, true)
            }
        };
        if new || path.is_some() {
            a.start(path);
        }
        a.window.present();
    };
    let s = show.clone();
    gtk_app.connect_activate(move |g| s(g, None));
    gtk_app.connect_open(move |g, files, _| show(g, files.first().and_then(gio::prelude::FileExt::path)));
    gtk_app.run()
}
