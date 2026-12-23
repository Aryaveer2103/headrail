//! Draws the lines of the commit graph next to a row of the history.

use adw::prelude::*;
use adw::subclass::prelude::*;
use gtk::{gdk, glib, graphene, gsk};
use perch_core::graph::{End, Row};
use std::cell::{Cell, RefCell};

const LANE: f32 = 12.0;
/// The sidebar has no room for more. Lanes further right share a grey one.
const MOST: u16 = 8;
const DOT: f32 = 4.0;

/// Chosen to stay apart for people who see red and green alike, and dark or
/// light enough for lines. The test below checks both.
const LIGHT: [u32; 6] = [0x0675c2, 0xcc6b07, 0x079173, 0x8b2d84, 0x675b00, 0x484845];
const DARK: [u32; 6] = [0x59aeba, 0xff9a4d, 0x3ad59d, 0xe298fe, 0xf0e441, 0xcfd6ec];
const REST: u32 = 0x8a8a8a;

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct GraphCell {
        pub row: RefCell<Option<Row>>,
        /// The commit that is checked out.
        pub here: Cell<bool>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for GraphCell {
        const NAME: &'static str = "PerchGraphCell";
        type Type = super::GraphCell;
        type ParentType = gtk::Widget;

        fn class_init(c: &mut Self::Class) {
            c.set_css_name("graph");
            c.set_accessible_role(gtk::AccessibleRole::Presentation);
        }
    }

    impl ObjectImpl for GraphCell {}

    impl WidgetImpl for GraphCell {
        fn measure(&self, o: gtk::Orientation, _: i32) -> (i32, i32, i32, i32) {
            let lanes = self.row.borrow().as_ref().map_or(1, |r| r.width().min(MOST));
            let n = if o == gtk::Orientation::Horizontal { (f32::from(lanes) * LANE) as i32 + 4 } else { 0 };
            (n, n, -1, -1)
        }

        fn snapshot(&self, s: &gtk::Snapshot) {
            if let Some(r) = &*self.row.borrow() {
                self.draw(s, r);
            }
        }
    }

    impl GraphCell {
        fn draw(&self, s: &gtk::Snapshot, r: &Row) {
            let dark = adw::StyleManager::default().is_dark();
            let h = self.obj().height() as f32;
            let mid = (h / 2.0).round();
            let x = |lane: u16| f32::from(lane.min(MOST - 1)) * LANE + LANE / 2.0 + 1.0;
            let color = |e: &End| {
                if e.lane >= MOST - 1 {
                    rgb(REST)
                } else {
                    rgb((if dark { DARK } else { LIGHT })[usize::from(e.color)])
                }
            };
            let stroke = gsk::Stroke::new(2.0);
            let line = |e: &End, from: f32, to: f32, y1: f32, y2: f32| {
                let c = color(e);
                if from == to {
                    s.append_color(&c, &graphene::Rect::new(from - 1.0, y1, 2.0, y2 - y1));
                    return;
                }
                let p = gsk::PathBuilder::new();
                p.move_to(from, y1);
                let m = (y1 + y2) / 2.0;
                p.cubic_to(from, m, to, m, to, y2);
                s.append_stroke(&p.to_path(), &stroke, &c);
            };
            let dot = x(r.dot.lane);
            let mut rest = false;
            for e in &r.past {
                // Lanes that share the last place are drawn once.
                if e.lane >= MOST - 1 && std::mem::replace(&mut rest, true) {
                    continue;
                }
                line(e, x(e.lane), x(e.lane), 0.0, h);
            }
            r.above.iter().for_each(|e| line(e, x(e.lane), dot, 0.0, mid));
            r.below.iter().for_each(|e| line(e, dot, x(e.lane), mid, h));

            // A ring for merges and a bigger dot for where the user is, so
            // that neither needs a colour.
            let circle = |radius: f32, c: &gdk::RGBA| {
                let p = gsk::PathBuilder::new();
                p.add_circle(&graphene::Point::new(dot, mid), radius);
                s.append_fill(&p.to_path(), gsk::FillRule::Winding, c);
            };
            let back = rgb(if dark { 0x2a2a2d } else { 0xffffff });
            let c = color(&r.dot);
            if self.here.get() {
                circle(DOT + 3.0, &c);
                circle(DOT + 1.0, &back);
                circle(DOT - 1.0, &c);
            } else if r.is_merge {
                circle(DOT + 0.5, &c);
                circle(DOT - 1.5, &back);
            } else {
                circle(DOT, &c);
            }
        }
    }
}

glib::wrapper! {
    pub struct GraphCell(ObjectSubclass<imp::GraphCell>) @extends gtk::Widget, @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl GraphCell {
    pub fn new() -> Self {
        glib::Object::new()
    }

    pub fn show(&self, row: Option<&Row>, here: bool) {
        let i = self.imp();
        let wide = |r: Option<&Row>| r.map(|r| r.width().min(MOST));
        let same = wide(i.row.borrow().as_ref()) == wide(row);
        i.row.replace(row.cloned());
        i.here.set(here);
        self.set_visible(row.is_some());
        if same { self.queue_draw() } else { self.queue_resize() }
    }
}

fn rgb(c: u32) -> gdk::RGBA {
    let part = |s: u32| ((c >> s) & 255) as f32 / 255.0;
    gdk::RGBA::new(part(16), part(8), part(0), 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn linear(c: u32) -> [f64; 3] {
        [16, 8, 0].map(|s| {
            let v = f64::from((c >> s) & 255) / 255.0;
            if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
        })
    }

    fn brightness([r, g, b]: [f64; 3]) -> f64 {
        0.2126 * r + 0.7152 * g + 0.0722 * b
    }

    /// How the colour looks to people without red or without green cones
    /// (Viénot, Brettel and Mollon, 1999).
    fn seen(c: u32, kind: usize) -> [f64; 3] {
        let [r, g, b] = linear(c);
        match kind {
            0 => [r, g, b],
            1 => {
                let y = 0.11238 * r + 0.88762 * g;
                [y, y, 0.00401 * r - 0.00401 * g + b]
            }
            _ => {
                let y = 0.29275 * r + 0.70725 * g;
                [y, y, -0.02234 * r + 0.02234 * g + b]
            }
        }
    }

    /// Distance in Oklab, times 100.
    fn apart(a: [f64; 3], b: [f64; 3]) -> f64 {
        let lab = |[r, g, b]: [f64; 3]| {
            let l = (0.41222 * r + 0.53633 * g + 0.05145 * b).max(0.0).cbrt();
            let m = (0.21190 * r + 0.68070 * g + 0.10740 * b).max(0.0).cbrt();
            let s = (0.08830 * r + 0.28172 * g + 0.62998 * b).max(0.0).cbrt();
            [
                0.21045 * l + 0.79362 * m - 0.00407 * s,
                1.97800 * l - 2.42859 * m + 0.45059 * s,
                0.02590 * l + 0.78277 * m - 0.80868 * s,
            ]
        };
        let (a, b) = (lab(a), lab(b));
        (0..3).map(|i| (a[i] - b[i]).powi(2)).sum::<f64>().sqrt() * 100.0
    }

    #[test]
    fn colours_can_be_told_apart_and_seen() {
        for (set, back) in [(LIGHT, 0xffffff), (DARK, 0x2a2a2d)] {
            let paper = brightness(linear(back));
            for (i, a) in set.iter().enumerate() {
                let own = brightness(linear(*a));
                let contrast = (own.max(paper) + 0.05) / (own.min(paper) + 0.05);
                assert!(contrast >= 3.0, "{a:06x} has contrast {contrast:.1}");
                for b in &set[i + 1..] {
                    for kind in 0..3 {
                        let d = apart(seen(*a, kind), seen(*b, kind));
                        assert!(d >= 10.0, "{a:06x} and {b:06x} are {d:.1} apart for kind {kind}");
                    }
                }
            }
        }
    }
}
