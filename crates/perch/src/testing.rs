//! Only in debug builds: tells the click-through tests where widgets are.
//! GTK's own accessibility positions leave out padding, so clicks would miss.

use crate::diff_view::Row;
use adw::prelude::*;
use std::fmt::Write as _;

pub fn write_places(window: &adw::ApplicationWindow) {
    let Some(file) = std::env::var_os("PERCH_TEST_PLACES") else {
        return;
    };
    let mut out = String::new();
    walk(window.upcast_ref(), (0.0, 0.0), &mut out);
    let temp = std::path::Path::new(&file).with_extension("new");
    let _ = std::fs::write(&temp, out).and_then(|()| std::fs::rename(&temp, &file));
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
            let (px, py) = w
                .parent()
                .and_then(|p| p.native())
                .map_or((0.0, 0.0), |n| n.surface_transform());
            origin = (
                origin.0 + f64::from(p.position_x()) - px,
                origin.1 + f64::from(p.position_y()) - py,
            );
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
