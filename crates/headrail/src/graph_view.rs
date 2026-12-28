//! Draws the lines of the commit graph next to a row of the history.

use adw::prelude::*;
use adw::subclass::prelude::*;
use gtk::{gdk, glib, graphene, gsk};
use headrail_core::graph::{End, Row};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::{Arc, OnceLock};

const LANE: f32 = 12.0;
/// Before the first lane, and between the last one and the text.
const EDGE: f32 = 14.0;
/// More would take the room of the messages. Lanes further right share a grey one.
pub const MOST: u16 = 8;
const DOT: f32 = 3.5;
const LINE: f32 = 1.5;

/// Close to the colours of the design, but moved so far that they stay apart
/// for people who see red and green alike. The test below checks it.
const LIGHT: [u32; 6] = [0x1e67a0, 0x5c23bd, 0x904d0d, 0x12705f, 0x3f4450, 0xbf759a];
const DARK: [u32; 6] = [0x74afe0, 0x9678ba, 0xd4a673, 0x86ccbf, 0xb4909a, 0xdf6932];
const REST: u32 = 0x858a93;

/// What a row draws. Lines swing from dot to dot, so it needs its neighbours.
#[derive(Clone, Debug)]
pub struct Picture {
    pub row: Arc<Row>,
    pub above: Option<Arc<Row>>,
    /// Known when the next page was read.
    pub below: Arc<OnceLock<Arc<Row>>>,
    /// Not on a server yet.
    pub hollow: bool,
}

/// How many lanes all rows of a list leave room for.
#[derive(Clone, Default)]
pub struct Room(Rc<Shared>);

#[derive(Default)]
struct Shared {
    lanes: Cell<u16>,
    cells: RefCell<Vec<glib::WeakRef<GraphCell>>>,
}

impl Room {
    pub fn set(&self, lanes: u16) {
        if self.0.lanes.replace(lanes.min(MOST)) == lanes.min(MOST) {
            return;
        }
        self.0.cells.borrow_mut().retain(|c| {
            let c = c.upgrade();
            c.iter().for_each(WidgetExt::queue_resize);
            c.is_some()
        });
    }
    pub fn lanes(&self) -> u16 {
        self.0.lanes.get()
    }
}

#[derive(Default)]
enum What {
    #[default]
    Nothing,
    Commit(Picture),
    /// Between two rows: the lines that go on into the lower one.
    Pass(Arc<Row>),
}

fn x(lane: u16) -> f32 {
    f32::from(lane.min(MOST - 1)) * LANE + EDGE
}

struct Pen<'a> {
    s: &'a gtk::Snapshot,
    dark: bool,
    stroke: gsk::Stroke,
}

impl Pen<'_> {
    fn color(&self, e: End) -> gdk::RGBA {
        if e.lane >= MOST - 1 {
            return rgb(REST);
        }
        rgb((if self.dark { DARK } else { LIGHT })[usize::from(e.color)])
    }

    fn line(&self, e: End, from: (f32, f32), to: (f32, f32)) {
        let (c, h) = (self.color(e), to.1 - from.1);
        if from.0 == to.0 {
            self.s.append_color(&c, &graphene::Rect::new(from.0 - LINE / 2.0, from.1, LINE, h));
            return;
        }
        let p = gsk::PathBuilder::new();
        p.move_to(from.0, from.1);
        p.cubic_to(from.0, from.1 + 0.58 * h, to.0, from.1 + 0.5 * h, to.0, to.1);
        self.s.append_stroke(&p.to_path(), &self.stroke, &c);
    }

    /// Everything between the middle of one row and the middle of the next.
    fn between(&self, up: &Row, down: &Row, top: f32, bottom: f32) {
        let has = |v: &[End], e: End| v.iter().any(|x| x.lane == e.lane);
        let mut done = Vec::new();
        for e in up.below.iter().chain(&up.past).copied() {
            if done.contains(&e.lane.min(MOST - 1)) {
                continue;
            }
            done.push(e.lane.min(MOST - 1));
            let to = if has(&down.above, e) { down.dot.lane } else { e.lane };
            let mut starts = Vec::new();
            if has(&up.past, e) {
                starts.push(e.lane);
            }
            if has(&up.below, e) {
                starts.push(up.dot.lane);
            }
            for from in starts {
                if from == to && from != e.lane {
                    // Out into its lane and straight back.
                    let half = f32::midpoint(top, bottom);
                    self.line(e, (x(from), top), (x(e.lane), half));
                    self.line(e, (x(e.lane), half), (x(to), bottom));
                } else {
                    self.line(e, (x(from), top), (x(to), bottom));
                }
            }
        }
    }
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct GraphCell {
        pub(super) what: RefCell<What>,
        pub room: RefCell<Room>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for GraphCell {
        const NAME: &'static str = "HeadrailGraphCell";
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
            if o == gtk::Orientation::Vertical {
                return (0, 0, -1, -1);
            }
            // Fewer than two would put the text right at the line.
            let lanes = self.room.borrow().lanes().max(2);
            let n = (f32::from(lanes - 1) * LANE + 2.0 * EDGE) as i32;
            (n, n, -1, -1)
        }

        fn snapshot(&self, s: &gtk::Snapshot) {
            let (w, h) = (self.obj().width() as f32, self.obj().height() as f32);
            let pen = Pen { s, dark: adw::StyleManager::default().is_dark(), stroke: gsk::Stroke::new(LINE) };
            s.push_clip(&graphene::Rect::new(0.0, 0.0, w, h));
            match &*self.what.borrow() {
                What::Nothing => {}
                What::Commit(p) => self.commit(&pen, p, h),
                What::Pass(r) => {
                    let mut done = Vec::new();
                    for e in r.above.iter().chain(&r.past).copied() {
                        if !done.contains(&e.lane.min(MOST - 1)) {
                            done.push(e.lane.min(MOST - 1));
                            pen.line(e, (x(e.lane), 0.0), (x(e.lane), h));
                        }
                    }
                }
            }
            s.pop();
        }
    }

    impl GraphCell {
        fn commit(&self, pen: &Pen<'_>, p: &Picture, h: f32) {
            let mid = h / 2.0;
            let (r, dot) = (&p.row, x(p.row.dot.lane));
            match &p.above {
                Some(up) => pen.between(up, r, mid - h, mid),
                None => {
                    r.past.iter().for_each(|e| pen.line(*e, (x(e.lane), 0.0), (x(e.lane), mid)));
                    r.above.iter().for_each(|e| pen.line(*e, (x(e.lane), 0.0), (dot, mid)));
                }
            }
            match p.below.get() {
                Some(down) => pen.between(r, down, mid, mid + h),
                None => {
                    r.past.iter().for_each(|e| pen.line(*e, (x(e.lane), mid), (x(e.lane), h)));
                    r.below.iter().for_each(|e| pen.line(*e, (dot, mid), (x(e.lane), h)));
                }
            }
            let circle = |radius: f32, c: &gdk::RGBA| {
                let b = gsk::PathBuilder::new();
                b.add_circle(&graphene::Point::new(dot, mid), radius);
                pen.s.append_fill(&b.to_path(), gsk::FillRule::Winding, c);
            };
            circle(DOT + LINE / 2.0, &pen.color(r.dot));
            if p.hollow {
                circle(DOT - LINE / 2.0, &rgb(crate::theme::now().bg));
            }
        }
    }
}

glib::wrapper! {
    pub struct GraphCell(ObjectSubclass<imp::GraphCell>) @extends gtk::Widget, @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl GraphCell {
    pub fn new(room: &Room) -> Self {
        let c: Self = glib::Object::new();
        c.imp().room.replace(room.clone());
        room.0.cells.borrow_mut().push(c.downgrade());
        c
    }

    /// Without a picture there is no room for one either.
    pub fn show(&self, p: Option<&Picture>) {
        self.set_visible(p.is_some());
        self.imp().what.replace(p.cloned().map_or(What::Nothing, What::Commit));
        self.queue_draw();
    }

    pub fn pass(&self, r: Option<&Arc<Row>>) {
        self.set_visible(r.is_some());
        self.imp().what.replace(r.cloned().map_or(What::Nothing, What::Pass));
        self.queue_draw();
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
        for (set, back) in [(LIGHT, crate::theme::LIGHT.bg), (DARK, crate::theme::DARK.bg)] {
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
