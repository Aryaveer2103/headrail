//! Only in debug builds: tells the click-through tests where widgets are.
//! GTK's own accessibility positions leave out padding, so clicks would miss.

use crate::diff_view::Row;
use adw::prelude::*;
use std::fmt::Write as _;

/// Diffs take this long, so that a test can do something meanwhile.
pub fn slow_diff() {
    if let Some(ms) = std::env::var("HEADRAIL_TEST_SLOW_DIFF").ok().and_then(|v| v.parse().ok()) {
        std::thread::sleep(std::time::Duration::from_millis(ms));
    }
}

type Gone = Box<dyn Fn() -> bool>;

thread_local! {
    static MADE: std::cell::RefCell<Vec<(&'static str, Gone)>> = std::cell::RefCell::default();
}

fn note<T: IsA<gtk::glib::Object>>(name: &'static str, o: &T) {
    let w = o.downgrade();
    MADE.with_borrow_mut(|m| m.push((name, Box::new(move || w.upgrade().is_none()))));
}

/// Remembers a new window, to see later that closing it freed everything.
pub fn count(app: &std::rc::Rc<crate::window::App>) {
    let w = std::rc::Rc::downgrade(app);
    MADE.with_borrow_mut(|m| m.push(("App", Box::new(move || w.strong_count() == 0))));
    note("window", &app.window);
    note("changes list", &app.changes.pane.view.list);
    note("review list", &app.review.pane.view.list);
    note("history", &app.history.side);
    note("top bar", &app.bar.root);
    note("branch button", &app.bar.branch.button);
}

pub fn write_places(window: &adw::ApplicationWindow) {
    let Some(file) = std::env::var_os("HEADRAIL_TEST_PLACES") else {
        return;
    };
    let mut out = String::new();
    walk(window.upcast_ref(), (0.0, 0.0), &mut out);
    let fonts = gtk::Settings::for_display(&gtk::prelude::WidgetExt::display(window));
    let plain = fonts.gtk_font_rendering() == gtk::FontRendering::Manual && fonts.gtk_xft_hinting() == 0;
    let _ = writeln!(out, "Letters\t0\t0\t1\t1\t1\t{}", if plain { "not hinted" } else { "hinted" });
    // A name that no theme knows shows as a broken picture.
    let theme = gtk::IconTheme::for_display(&gtk::prelude::WidgetExt::display(window));
    icons(window.upcast_ref(), &theme, &mut out);
    let focus = gtk::prelude::RootExt::focus(window).map_or("nothing", |f| f.type_().name());
    let _ = writeln!(out, "Focus\t0\t0\t1\t1\t1\t{focus}");
    MADE.with_borrow_mut(|m| m.retain(|(_, gone)| !gone()));
    for name in MADE.with_borrow(|m| m.iter().map(|(n, _)| *n).collect::<Vec<_>>()) {
        let _ = writeln!(out, "Alive\t0\t0\t1\t1\t1\t{name}");
    }
    // How small the window can get before something is cut off.
    if let Some(c) = window.content() {
        let _ = writeln!(
            out,
            "Smallest\t0\t0\t{}\t{}\t1\tsmallest size",
            c.measure(gtk::Orientation::Horizontal, -1).0,
            c.measure(gtk::Orientation::Vertical, c.width()).0
        );
        if std::env::var_os("HEADRAIL_TEST_WIDTHS").is_some() {
            widths(&c, 0);
        }
    }
    let temp = std::path::Path::new(&file).with_extension("new");
    let _ = std::fs::write(&temp, out).and_then(|()| std::fs::rename(&temp, &file));
}

fn icons(w: &gtk::Widget, theme: &gtk::IconTheme, out: &mut String) {
    if let Some(name) = w.downcast_ref::<gtk::Image>().and_then(gtk::Image::icon_name).filter(|n| !theme.has_icon(n)) {
        let _ = writeln!(out, "Missing\t0\t0\t1\t1\t1\t{name}");
    }
    let mut c = w.first_child();
    while let Some(x) = c {
        icons(&x, theme, out);
        c = x.next_sibling();
    }
}

/// Shows who asks for the space.
fn widths(w: &gtk::Widget, depth: usize) {
    let min = w.measure(gtk::Orientation::Horizontal, -1).0;
    if min >= 100 {
        eprintln!("width {}{} {min} {:?}", "  ".repeat(depth), w.type_().name(), w.css_classes());
    }
    let mut c = w.first_child();
    while let Some(x) = c {
        widths(&x, depth + 1);
        c = x.next_sibling();
    }
}

fn walk(w: &gtk::Widget, origin: (f64, f64), out: &mut String) {
    if !w.is_mapped() {
        return;
    }
    let mut origin = origin;
    if let Some(n) = w.dynamic_cast_ref::<gtk::Native>() {
        let (x, y) = n.surface_transform();
        origin = (origin.0 + x, origin.1 + y);
        if let Some(p) = n.surface().and_downcast::<gtk::gdk::Popup>() {
            // The parent surface's own transform was added before.
            let (px, py) = w.parent().and_then(|p| p.native()).map_or((0.0, 0.0), |n| n.surface_transform());
            origin = (origin.0 + f64::from(p.position_x()) - px, origin.1 + f64::from(p.position_y()) - py);
        }
    }
    if let Some(b) = w.native().and_then(|n| w.compute_bounds(&n)) {
        let text = if let Some(l) = w.downcast_ref::<gtk::Label>() {
            l.text().to_string()
        } else if let Some(r) = w.downcast_ref::<Row>() {
            r.first_text()
        } else {
            w.tooltip_text().map(|t| t.to_string()).unwrap_or_default()
        };
        let kind = w.type_().name();
        let _ = writeln!(
            out,
            "{kind}\t{:.0}\t{:.0}\t{:.0}\t{:.0}\t{}\t{}",
            origin.0 + f64::from(b.x()),
            origin.1 + f64::from(b.y()),
            b.width(),
            b.height(),
            u8::from(w.is_sensitive()),
            text.replace(['\n', '\t'], " ")
        );
    }
    let mut c = w.first_child();
    while let Some(x) = c {
        walk(&x, origin, out);
        c = x.next_sibling();
    }
}

/// A click only starts a fix. What comes in between, such as a newer look at
/// the repo, must not change what the fix is checked against.
pub async fn wait_before_a_fix() {
    if let Some(ms) = std::env::var("HEADRAIL_TEST_SLOW_FIX").ok().and_then(|v| v.parse().ok()) {
        gtk::glib::timeout_future(std::time::Duration::from_millis(ms)).await;
    }
}
