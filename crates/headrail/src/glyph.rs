//! The small line icons of Headrail. They are drawn from paths and not loaded as
//! pictures, so they are sharp at any scale and take the colour of the text
//! around them.

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{glib, graphene, gsk};
use std::cell::{Cell, RefCell};

/// Each one is drawn on a field of 16 by 16.
static PATHS: &[(&str, &str)] = &[
    ("changes", "M3.5 2.5h6l3 3v8h-9z M8 6.5v4 M6 8.5h4"),
    ("review", "M2.5 4.5h6 M2.5 8h4 M2.5 11.5h4 M9 10.5l1.8 1.8L14 8.5"),
    ("agents", "M2.5 3h4.5v10H2.5z M9 3h4.5v10H9z"),
    ("history", "M5.7 8a2.3 2.3 0 1 0 4.6 0a2.3 2.3 0 1 0 -4.6 0 M8 2v3.7 M8 10.3V14"),
    (
        "pulls",
        "M2.4 4a1.6 1.6 0 1 0 3.2 0a1.6 1.6 0 1 0 -3.2 0 M2.4 12a1.6 1.6 0 1 0 3.2 0a1.6 1.6 0 1 0 -3.2 0 \
         M10.4 12a1.6 1.6 0 1 0 3.2 0a1.6 1.6 0 1 0 -3.2 0 M4 5.7v4.6 M12 10.3V6.5A2.5 2.5 0 0 0 9.5 4H8 \
         M9.5 2.2L7.8 4l1.7 1.8",
    ),
    ("stashes", "M2.5 6h11v7h-11z M4 3.5h8 M6.5 9h3"),
    ("recover", "M3 3v3.5h3.5 M3.3 6.3A5.3 5.3 0 1 1 2.8 9"),
    (
        "branch",
        "M2.9 3.5a1.6 1.6 0 1 0 3.2 0a1.6 1.6 0 1 0 -3.2 0 M2.9 12.5a1.6 1.6 0 1 0 3.2 0a1.6 1.6 0 1 0 -3.2 0 \
         M9.9 5.5a1.6 1.6 0 1 0 3.2 0a1.6 1.6 0 1 0 -3.2 0 M4.5 5.2v5.6 M11.5 7.2c0 2 -2 2.6 -7 2.8",
    ),
    ("down", "M4.5 6.5l3.5 3.5l3.5 -3.5"),
    ("back", "M9.5 4.5L6 8l3.5 3.5"),
    ("search", "M2.8 7a4.2 4.2 0 1 0 8.4 0a4.2 4.2 0 1 0 -8.4 0 M10.2 10.2l3.3 3.3"),
    ("menu", "M3 4.5h10 M3 8h10 M3 11.5h10"),
    ("more", "M3.5 8h0.01 M8 8h0.01 M12.5 8h0.01"),
];

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Glyph {
        pub path: RefCell<Option<gsk::Path>>,
        pub size: Cell<i32>,
        pub width: Cell<f32>,
    }
    #[glib::object_subclass]
    impl ObjectSubclass for Glyph {
        const NAME: &'static str = "HeadrailGlyph";
        type Type = super::Glyph;
        type ParentType = gtk::Widget;
        fn class_init(k: &mut Self::Class) {
            k.set_css_name("glyph");
            k.set_accessible_role(gtk::AccessibleRole::Presentation);
        }
    }
    impl ObjectImpl for Glyph {}
    impl WidgetImpl for Glyph {
        fn measure(&self, _: gtk::Orientation, _: i32) -> (i32, i32, i32, i32) {
            (self.size.get(), self.size.get(), -1, -1)
        }
        fn snapshot(&self, s: &gtk::Snapshot) {
            let w = self.obj();
            let Some(path) = &*self.path.borrow() else { return };
            let k = self.size.get() as f32 / 16.0;
            let stroke = gsk::Stroke::new(self.width.get());
            stroke.set_line_cap(gsk::LineCap::Round);
            stroke.set_line_join(gsk::LineJoin::Round);
            s.save();
            let size = self.size.get() as f32;
            s.translate(&graphene::Point::new((w.width() as f32 - size) / 2.0, (w.height() as f32 - size) / 2.0));
            s.scale(k, k);
            s.append_stroke(path, &stroke, &w.color());
            s.restore();
        }
    }
}
glib::wrapper! {
    pub struct Glyph(ObjectSubclass<imp::Glyph>) @extends gtk::Widget, @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

pub fn new(name: &str, size: i32) -> Glyph {
    let g: Glyph = glib::Object::new();
    let path = PATHS.iter().find(|p| p.0 == name).map(|p| p.1);
    debug_assert!(path.is_some(), "no glyph is called {name}");
    g.imp().path.replace(path.and_then(|p| gsk::Path::parse(p).ok()));
    g.imp().size.set(size);
    g.imp().width.set(if name == "more" { 2.0 } else { 1.4 });
    g.set_valign(gtk::Align::Center);
    g
}

/// A square button with only a glyph. Its tip says what it does.
pub fn button(name: &str, tip: &str) -> gtk::Button {
    let b = gtk::Button::builder()
        .child(&new(name, 14))
        .tooltip_text(tip)
        .css_classes(["sq"])
        .valign(gtk::Align::Center)
        .build();
    crate::ui::name(&b, tip);
    b
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_glyph_can_be_drawn() {
        for (name, path) in super::PATHS {
            assert!(gtk::gsk::Path::parse(path).is_ok(), "{name}");
        }
    }
}
