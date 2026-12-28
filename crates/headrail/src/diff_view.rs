//! The diff: a virtualised list with one row per line.
//!
//! Rows are drawn by [`Row`], which reads from one shared [`Shown`]. Only the
//! rows on the screen exist as widgets, and only they get syntax colours. When
//! the diff changes, only the part that differs is replaced, so the list keeps
//! its scroll position while an agent is writing.

use crate::highlight::{self, Class, Language, State};
use crate::theme;
use adw::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, gio, glib, graphene, pango};
use headrail_core::diff::{LineKind, TextDiff};
use std::cell::{Cell, OnceCell, RefCell};
use std::hash::{Hash, Hasher};
use std::rc::{Rc, Weak};
use std::sync::Arc;

/// One row on the screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowKind {
    /// The bar above a block.
    Block(u32),
    Line(u32),
    /// Old and new side by side. `NONE` leaves a side empty.
    Pair(u32, u32),
}
const NONE: u32 = u32::MAX;

/// What the bars and gutters are for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Purpose {
    /// Ticks choose what goes into the commit.
    Commit,
    /// Blocks can be marked as reviewed.
    Review,
    /// Each conflict can be settled.
    Conflict,
    /// Nothing can be changed.
    Read,
}

/// Everything that rows need to draw themselves.
pub struct Shown {
    pub diff: Arc<TextDiff>,
    pub rows: Vec<RowKind>,
    lang: Option<&'static Language>,
    /// For each block and line: what it starts inside of. Filled when needed.
    states: Vec<OnceCell<Vec<State>>>,
    /// In a run of changed lines, the line on the other side.
    partner: Vec<u32>,
    digits: usize,
    /// How much of a line is shown.
    longest: usize,
}

impl Shown {
    /// A line as it is shown.
    fn text(&self, i: usize) -> String {
        clipped(self.diff.bytes(i), self.longest)
    }

    fn new(diff: Arc<TextDiff>, name: &str, split: bool, slim: bool) -> Self {
        let mut rows = Vec::with_capacity(diff.lines.len() + diff.hunks.len());
        let mut partner = vec![NONE; diff.lines.len()];
        for (h, hunk) in diff.hunks.iter().enumerate() {
            // Where the numbers begin says the same.
            if !slim || h > 0 {
                rows.push(RowKind::Block(h as u32));
            }
            let mut i = hunk.lines.start;
            while i < hunk.lines.end {
                if diff.lines[i].kind == LineKind::Context {
                    rows.push(if split { RowKind::Pair(i as u32, i as u32) } else { RowKind::Line(i as u32) });
                    i += 1;
                    continue;
                }
                let run = |from: usize, k| (from..hunk.lines.end).take_while(|j| diff.lines[*j].kind == k).count();
                let gone = run(i, LineKind::Delete);
                let new = run(i + gone, LineKind::Add);
                let (a, b) = (i, i + gone);
                for k in 0..gone.min(new) {
                    partner[a + k] = (b + k) as u32;
                    partner[b + k] = (a + k) as u32;
                }
                if split {
                    let side = |from: usize, n: usize, k: usize| {
                        if k < n { (from + k) as u32 } else { NONE }
                    };
                    rows.extend((0..gone.max(new)).map(|k| RowKind::Pair(side(a, gone, k), side(b, new, k))));
                } else {
                    rows.extend((a..b + new).map(|k| RowKind::Line(k as u32)));
                }
                i = b + new;
            }
        }
        let last = diff.hunks.last().map_or(1, |h| (h.old_start + h.old_count).max(h.new_start + h.new_count));
        Self {
            lang: highlight::language(name),
            states: diff.hunks.iter().map(|_| OnceCell::new()).collect(),
            partner,
            digits: last.to_string().len().max(2),
            longest: longest_shown(&diff),
            rows,
            diff,
        }
    }

    fn state(&self, line: usize) -> State {
        let Some(lang) = self.lang else {
            return State::Code;
        };
        let h = self.diff.hunk_of(line);
        let range = self.diff.hunks[h].lines.clone();
        let states = self.states[h].get_or_init(|| {
            // Old and new text are read separately, as two versions of the file.
            let (mut old, mut new) = (State::Code, State::Code);
            let mut scratch = Vec::new();
            range
                .clone()
                .map(|i| {
                    let text = self.text(i);
                    scratch.clear();
                    match self.diff.lines[i].kind {
                        LineKind::Delete => {
                            let s = old;
                            old = highlight::line(lang, &text, old, &mut scratch);
                            s
                        }
                        LineKind::Add => {
                            let s = new;
                            new = highlight::line(lang, &text, new, &mut scratch);
                            s
                        }
                        LineKind::Context => {
                            let s = new;
                            new = highlight::line(lang, &text, new, &mut scratch);
                            old = new;
                            s
                        }
                    }
                })
                .collect()
        });
        states[line - range.start]
    }

    /// Two rows that look the same, apart from their line numbers.
    fn same_row(&self, a: usize, other: &Shown, b: usize) -> bool {
        let line = |i: u32, j: u32| match (i, j) {
            (NONE, NONE) => true,
            (NONE, _) | (_, NONE) => false,
            (i, j) => {
                let (x, y) = (&self.diff.lines[i as usize], &other.diff.lines[j as usize]);
                x.kind == y.kind && self.diff.bytes(i as usize) == other.diff.bytes(j as usize)
            }
        };
        match (self.rows[a], other.rows[b]) {
            (RowKind::Block(_), RowKind::Block(_)) => true,
            (RowKind::Line(i), RowKind::Line(j)) => line(i, j),
            (RowKind::Pair(a, b), RowKind::Pair(c, d)) => line(a, c) && line(b, d),
            _ => false,
        }
    }
}

/// Enough for a paragraph that somebody wrote on one line.
const LONGEST: usize = 4000;

/// With many long lines it is code made by a program. The list prepares 200
/// lines at a time, so 4000 letters in each would stop the window for seconds.
fn longest_shown(d: &TextDiff) -> usize {
    let long = (0..d.lines.len()).filter(|i| d.bytes(*i).len() > 500).take(41).count();
    if long > 40 { 300 } else { LONGEST }
}

/// The start of a line as text. Characters that nobody can see become visible.
fn clipped(b: &[u8], longest: usize) -> String {
    let mut end = b.len().min(longest);
    while end < b.len() && end > 0 && b[end] & 0xc0 == 0x80 {
        end -= 1;
    }
    let mut s: String = String::from_utf8_lossy(&b[..end])
        .chars()
        .map(|c| match c {
            '\t' => '\t',
            '\r' => '\u{240d}',
            '\0'..='\x1f' => char::from_u32(0x2400 + c as u32).unwrap_or('?'),
            '\x7f'..='\u{9f}' => '\u{fffd}',
            // Characters that reorder text could hide what code really does.
            '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{200b}' | '\u{2028}' | '\u{2029}' => '\u{fffd}',
            '\u{200e}' | '\u{200f}' | '\u{61c}' | '\u{2060}'..='\u{2064}' | '\u{feff}' => '\u{fffd}',
            // Could carry a message for an agent that people do not see.
            '\u{e0000}'..='\u{e007f}' => '\u{fffd}',
            c => c,
        })
        .collect();
    if end < b.len() {
        s.push_str(" \u{2026} (long line, the rest is not shown)");
    }
    s
}

// ---------------------------------------------------------------- list model

mod model {
    use super::*;

    #[derive(Default)]
    pub struct Lines {
        pub count: Cell<u32>,
    }
    #[glib::object_subclass]
    impl ObjectSubclass for Lines {
        const NAME: &'static str = "HeadrailDiffLines";
        type Type = super::Lines;
        type Interfaces = (gio::ListModel,);
    }
    impl ObjectImpl for Lines {}
    impl ListModelImpl for Lines {
        fn item_type(&self) -> glib::Type {
            glib::Object::static_type()
        }
        fn n_items(&self) -> u32 {
            self.count.get()
        }
        // Rows find their content by position, so the item itself is empty.
        fn item(&self, position: u32) -> Option<glib::Object> {
            (position < self.count.get()).then(glib::Object::new::<glib::Object>)
        }
    }
}
glib::wrapper! {
    pub struct Lines(ObjectSubclass<model::Lines>) @implements gio::ListModel;
}

// ----------------------------------------------------------------------- row

struct Palette {
    add: gdk::RGBA,
    del: gdk::RGBA,
    add_mark: gdk::RGBA,
    del_mark: gdk::RGBA,
    chosen: gdk::RGBA,
    empty: gdk::RGBA,
    line: gdk::RGBA,
    number: gdk::RGBA,
    add_strong: u32,
    del_strong: u32,
    classes: [u32; 6],
}

fn palette(other: bool) -> Palette {
    let dark = adw::StyleManager::default().is_dark();
    let (c, x) = (theme::now(), theme::changed(dark, other));
    Palette {
        add: theme::rgba(x.add_bg),
        del: theme::rgba(x.del_bg),
        add_mark: theme::rgba(x.add),
        del_mark: theme::rgba(x.del),
        chosen: theme::rgba(c.acc),
        empty: theme::rgba(c.panel),
        line: theme::rgba(c.line),
        number: theme::rgba(c.faint),
        add_strong: x.add_hi,
        del_strong: x.del_hi,
        // Comment, Text, Number, Keyword, Type, Name
        classes: [c.faint, c.string, c.ink, c.keyword, c.kind, c.function],
    }
}

mod row {
    use super::*;

    #[derive(Default)]
    pub struct Row {
        pub view: RefCell<Weak<Inner>>,
        pub position: Cell<u32>,
        /// Text for the left (or only) and the right side.
        pub layouts: RefCell<[Option<pango::Layout>; 2]>,
        pub hover_gutter: Cell<bool>,
    }
    #[glib::object_subclass]
    impl ObjectSubclass for Row {
        const NAME: &'static str = "HeadrailDiffRow";
        type Type = super::Row;
        type ParentType = gtk::Widget;
        fn class_init(k: &mut Self::Class) {
            k.set_css_name("diffrow");
        }
    }
    impl ObjectImpl for Row {}
    impl WidgetImpl for Row {
        fn request_mode(&self) -> gtk::SizeRequestMode {
            gtk::SizeRequestMode::HeightForWidth
        }
        fn measure(&self, o: gtk::Orientation, for_size: i32) -> (i32, i32, i32, i32) {
            let Some(v) = self.view.borrow().upgrade() else {
                return (0, 0, -1, -1);
            };
            if o == gtk::Orientation::Horizontal {
                return (160, 600, -1, -1);
            }
            let line = v.char_size().line;
            let width = if for_size > 0 { for_size } else { 600 };
            let split = self.obj().is_split(&v);
            let room = v.text_width(width, split);
            let mut h = line;
            for l in self.layouts.borrow().iter().flatten() {
                l.set_width(room * pango::SCALE);
                h = h.max(l.pixel_size().1);
            }
            (h, h, -1, -1)
        }
        fn snapshot(&self, s: &gtk::Snapshot) {
            let Some(v) = self.view.borrow().upgrade() else {
                return;
            };
            self.obj().draw(&v, s);
        }
    }
}
glib::wrapper! {
    pub struct Row(ObjectSubclass<row::Row>) @extends gtk::Widget, @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

/// How far down the letters stand in the first line of a row. On a whole pixel,
/// or else GTK redraws one line too few and leaves specks of old text behind.
fn top_of(l: &pango::Layout, base: f32, scale: f32) -> f32 {
    (base * scale).round() / scale - l.baseline() as f32 / pango::SCALE as f32
}

/// The bar at the left of a line that goes into the commit.
const BAR: f32 = 3.0;

impl Row {
    #[cfg(debug_assertions)]
    pub fn first_text(&self) -> String {
        let l = self.imp().layouts.borrow();
        l.iter().flatten().map(|l| l.text().to_string()).collect::<Vec<_>>().join(" | ")
    }

    /// How many pixels of the screen one unit has.
    fn scale(&self) -> f32 {
        self.native().and_then(|n| n.surface()).map_or(1.0, |s| s.scale() as f32)
    }

    fn kind(&self, v: &Inner) -> Option<RowKind> {
        v.shown.borrow().as_ref()?.rows.get(self.imp().position.get() as usize).copied()
    }

    fn is_split(&self, v: &Inner) -> bool {
        matches!(self.kind(v), Some(RowKind::Pair(..)))
    }

    /// Reads the row's content again.
    fn load(&self, v: &Rc<Inner>) {
        let (a, b) = match self.kind(v) {
            Some(RowKind::Line(i)) => (Some(i), None),
            Some(RowKind::Pair(a, b)) => ((a != NONE).then_some(a), (b != NONE).then_some(b)),
            _ => (None, None),
        };
        let make = |i: Option<u32>| i.map(|i| v.layout(self, i as usize));
        *self.imp().layouts.borrow_mut() = [make(a), make(b)];
        self.describe(v);
        self.queue_resize();
        self.queue_draw();
    }

    /// Tells screen readers what is in this row.
    fn describe(&self, v: &Inner) {
        let shown = v.shown.borrow();
        let Some(s) = shown.as_ref() else { return };
        let one = |i: u32| {
            let l = &s.diff.lines[i as usize];
            let what = match l.kind {
                LineKind::Add => format!("Added line {}", l.new),
                LineKind::Delete => format!("Deleted line {}", l.old),
                LineKind::Context => format!("Line {}", l.new),
            };
            let tick = match (v.purpose.get(), l.kind) {
                (Purpose::Commit, LineKind::Add | LineKind::Delete) => match (v.is_on(i as usize), v.splitting.get()) {
                    (true, false) => ", in the commit",
                    (false, false) => ", not in the commit",
                    (true, true) => ", in the first commit",
                    (false, true) => ", in the second commit",
                },
                _ => "",
            };
            format!("{what}{tick}: {}", s.text(i as usize))
        };
        let text = match self.kind(v) {
            Some(RowKind::Line(i)) => one(i),
            Some(RowKind::Pair(a, b)) if a == b => one(a),
            Some(RowKind::Pair(a, b)) => {
                [a, b].into_iter().filter(|i| *i != NONE).map(one).collect::<Vec<_>>().join(". ")
            }
            _ => return,
        };
        self.update_property(&[gtk::accessible::Property::Label(&text)]);
    }

    fn draw(&self, v: &Rc<Inner>, s: &gtk::Snapshot) {
        let shown = v.shown.borrow();
        let (Some(sh), Some(kind)) = (shown.as_ref(), self.kind(v)) else {
            return;
        };
        let (w, h) = (self.width() as f32, self.height() as f32);
        let p = palette(v.other_colors.get());
        let layouts = self.imp().layouts.borrow();
        let g = v.gutter();
        // Letters can reach a little out of the box that GTK redraws for them,
        // and what was there before would stay as specks. So there is something
        // invisible in the whole row that is another colour for another text.
        let mut other = std::hash::DefaultHasher::new();
        layouts.iter().flatten().for_each(|l| l.text().hash(&mut other));
        let [a, b, c, ..] = other.finish().to_le_bytes().map(|x| f32::from(x) / 255.0);
        s.append_color(&gdk::RGBA::new(a, b, c, 0.0), &graphene::Rect::new(0.0, 0.0, w, h));
        let one = |s: &gtk::Snapshot, i: u32, x: f32, w: f32, layout: &Option<pango::Layout>, both: bool| {
            if i == NONE {
                s.append_color(&p.empty, &graphene::Rect::new(x, 0.0, w, h));
                return;
            }
            let l = &sh.diff.lines[i as usize];
            let on = v.is_on(i as usize);
            let (back, mark, sign) = match l.kind {
                LineKind::Add => (Some(&p.add), Some(&p.add_mark), "+"),
                LineKind::Delete => (Some(&p.del), Some(&p.del_mark), "-"),
                LineKind::Context => (None, None, ""),
            };
            if let Some(b) = back {
                s.append_color(b, &graphene::Rect::new(x, 0.0, w, h));
            }
            // A blue bar when the line is in the commit. Green never means that.
            if back.is_some() && v.purpose.get() == Purpose::Commit {
                let r = graphene::Rect::new(x, 0.0, BAR, h);
                if on {
                    s.append_color(&p.chosen, &r);
                } else if self.imp().hover_gutter.get() {
                    let mut faint = p.chosen;
                    faint.set_alpha(0.4);
                    s.append_color(&faint, &r);
                }
            }
            let mut at = x + BAR;
            let number = |n: u32| if n == 0 { String::new() } else { n.to_string() };
            if both && !v.slim.get() {
                v.text(s, self, &number(l.old), at, g.number, 2, &p.number);
                at += g.number;
                v.text(s, self, &number(l.new), at, g.number, 2, &p.number);
            } else {
                let new = l.kind == LineKind::Add || (l.kind == LineKind::Context && (both || x > 0.0));
                let n = if new { l.new } else { l.old };
                // With one column, old and new numbers would look mixed up.
                let n = if v.slim.get() && l.kind == LineKind::Delete { 0 } else { n };
                v.text(s, self, &number(n), at, g.number, 2, &p.number);
            }
            at += g.number;
            if let Some(m) = mark {
                v.text(s, self, sign, at, g.sign, 1, m);
            }
            at += g.sign;
            if let Some(t) = layout {
                s.save();
                s.translate(&graphene::Point::new(at.round(), top_of(t, v.char_size().base, self.scale())));
                s.append_layout(t, &self.color());
                s.restore();
            }
        };
        match kind {
            RowKind::Line(i) => one(s, i, 0.0, w, &layouts[0], true),
            RowKind::Pair(a, b) => {
                let half = (w / 2.0).floor();
                one(s, a, 0.0, half, &layouts[0], false);
                one(s, b, half, w - half, &layouts[1], false);
                s.append_color(&p.line, &graphene::Rect::new(half, 0.0, 1.0, h));
            }
            RowKind::Block(_) => {}
        }
    }

    /// The changed line whose tick is at this place.
    fn tick_at(&self, v: &Inner, x: f64) -> Option<usize> {
        let g = v.gutter();
        let half = f64::from(self.width() / 2);
        let (i, x) = match self.kind(v)? {
            RowKind::Line(i) => (i, x),
            RowKind::Pair(a, _) if x < half => (a, x),
            RowKind::Pair(_, b) => (b, x - half),
            RowKind::Block(_) => return None,
        };
        let numbers = if self.is_split(v) || v.slim.get() { 1.0 } else { 2.0 };
        let hit = x <= f64::from(BAR + g.number * numbers + g.sign);
        let shown = v.shown.borrow();
        let changed = i != NONE && shown.as_ref()?.diff.lines[i as usize].kind != LineKind::Context;
        (hit && changed).then_some(i as usize)
    }
}

// --------------------------------------------------------------------- block

/// The bar above a block, with its buttons.
struct Bar {
    root: gtk::Box,
    check: gtk::CheckButton,
    place: gtk::Label,
    label: gtk::Label,
    /// Stash and Discard, or for a conflict "Use ours" and "Use theirs".
    first: gtk::Button,
    second: gtk::Button,
    edit: gtk::Button,
    reviewed: gtk::ToggleButton,
    index: Cell<u32>,
    updating: Cell<bool>,
}

// ---------------------------------------------------------------------- view

/// The size of the letters.
#[derive(Clone, Copy, Default)]
struct Size {
    width: i32,
    /// From one line to the next.
    line: i32,
    base: f32,
}

struct Gutter {
    number: f32,
    sign: f32,
}

type BlockAction = Box<dyn Fn(BlockDo, usize)>;

/// What a button in the bar above a block asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockDo {
    Stash,
    Discard,
    Ours,
    Theirs,
    Edit,
    Reviewed,
}

pub struct Inner {
    pub root: gtk::ScrolledWindow,
    pub list: gtk::ListView,
    lines: Lines,
    selection: gtk::MultiSelection,
    shown: RefCell<Option<Shown>>,
    name: RefCell<String>,
    purpose: Cell<Purpose>,
    /// The ticks choose between two commits.
    splitting: Cell<bool>,
    split: Cell<bool>,
    other_colors: Cell<bool>,
    /// Which changed lines are in the commit. Empty means all of them.
    on: RefCell<Vec<bool>>,
    reviewed: RefCell<Vec<bool>>,
    rows: RefCell<Vec<glib::WeakRef<Row>>>,
    bars: RefCell<Vec<Weak<Bar>>>,
    size: Cell<Size>,
    /// Only one column of numbers, for two diffs next to each other.
    slim: Cell<bool>,
    changed: RefCell<Option<Box<dyn Fn()>>>,
    on_block: RefCell<Option<BlockAction>>,
}

#[derive(Clone)]
pub struct DiffView(Rc<Inner>);

impl std::ops::Deref for DiffView {
    type Target = Inner;
    fn deref(&self) -> &Inner {
        &self.0
    }
}

impl Inner {
    fn is_on(&self, line: usize) -> bool {
        self.on.borrow().get(line).copied().unwrap_or(true)
    }

    fn char_size(&self) -> Size {
        let known = self.size.get();
        if known.line > 0 {
            return known;
        }
        let font = self.list.pango_context().font_description().map_or(0, |f| f.size());
        // 20 pixels for letters of 12.5, and more when the desktop has large text.
        let line = if font > 0 { (font as f32 / pango::SCALE as f32 * 1.6).round() as i32 } else { 20 };
        let l = self.list.create_pango_layout(Some("0000000000"));
        l.set_attributes(Some(&plain(line)));
        let width = (l.pixel_size().0 + 9) / 10;
        let size = Size { width, line, base: l.baseline() as f32 / pango::SCALE as f32 };
        if self.list.is_mapped() {
            self.size.set(size);
        }
        size
    }

    fn gutter(&self) -> Gutter {
        let c = self.char_size().width as f32;
        let digits = self.shown.borrow().as_ref().map_or(3, |s| s.digits) as f32;
        let (number, sign) = if self.slim.get() { (36.0, 20.0) } else { (40.0, 22.0) };
        Gutter { number: (c * digits + 6.0).max(number), sign }
    }

    fn text_width(&self, width: i32, split: bool) -> i32 {
        let g = self.gutter();
        let numbers = if split || self.slim.get() { 1.0 } else { 2.0 };
        let w = if split { width / 2 } else { width };
        (w - (BAR + g.number * numbers + g.sign) as i32 - 8).max(40)
    }

    /// Draws a short text. `align` is 1 for the middle and 2 for the right.
    #[allow(clippy::too_many_arguments)]
    fn text(&self, s: &gtk::Snapshot, row: &Row, text: &str, x: f32, w: f32, align: u8, color: &gdk::RGBA) {
        if text.is_empty() {
            return;
        }
        let l = row.create_pango_layout(Some(text));
        let attrs = plain(self.char_size().line);
        if align == 2 {
            attrs.insert(pango::AttrFloat::new_scale(0.92));
        }
        l.set_attributes(Some(&attrs));
        let tw = l.pixel_size().0 as f32;
        let x = if align == 1 { x + (w - tw) / 2.0 } else { x + w - tw };
        s.save();
        s.translate(&graphene::Point::new(x.round(), top_of(&l, self.char_size().base, row.scale())));
        s.append_layout(&l, color);
        s.restore();
    }

    fn layout(&self, row: &Row, i: usize) -> pango::Layout {
        let shown = self.shown.borrow();
        let s = shown.as_ref().expect("rows exist only while a diff is shown");
        let text = s.text(i);
        let p = palette(self.other_colors.get());
        let attrs = plain(self.char_size().line);
        if let Some(lang) = s.lang {
            let mut spans = Vec::new();
            highlight::line(lang, &text, s.state(i), &mut spans);
            for (r, class) in spans {
                let (red, green, blue) = theme::wide(
                    p.classes[match class {
                        Class::Comment => 0,
                        Class::Text => 1,
                        Class::Number => 2,
                        Class::Keyword => 3,
                        Class::Type => 4,
                        Class::Name => 5,
                    }],
                );
                let mut a = pango::AttrColor::new_foreground(red, green, blue);
                a.set_start_index(r.start as u32);
                a.set_end_index(r.end as u32);
                attrs.insert(a);
            }
        }
        // Mark the part of a changed line that is really different.
        if s.partner[i] != NONE
            && let Some(r) = different(&text, &s.text(s.partner[i] as usize))
        {
            let c = if s.diff.lines[i].kind == LineKind::Add { p.add_strong } else { p.del_strong };
            let (red, green, blue) = theme::wide(c);
            let mut a = pango::AttrColor::new_background(red, green, blue);
            a.set_start_index(r.start as u32);
            a.set_end_index(r.end as u32);
            attrs.insert(a);
        }
        let l = row.create_pango_layout(Some(&text));
        l.set_attributes(Some(&attrs));
        l.set_wrap(pango::WrapMode::WordChar);
        let mut tabs = pango::TabArray::new(1, true);
        tabs.set_tab(0, pango::TabAlign::Left, self.char_size().width * 4);
        l.set_tabs(Some(&tabs));
        if s.diff.lines[i].no_eol && s.diff.lines[i].kind != LineKind::Context {
            row.set_tooltip_text(Some("There is no line break at the end of this file"));
        } else {
            row.set_tooltip_text(None);
        }
        l
    }

    fn each_row(&self, f: impl Fn(&Row)) {
        self.rows.borrow_mut().retain(|r| r.upgrade().is_some());
        let rows: Vec<Row> = self.rows.borrow().iter().filter_map(glib::WeakRef::upgrade).collect();
        rows.iter().for_each(f);
    }

    fn each_bar(&self) {
        self.bars.borrow_mut().retain(|b| b.strong_count() > 0);
        let bars: Vec<_> = self.bars.borrow().iter().filter_map(Weak::upgrade).collect();
        bars.iter().for_each(|b| self.load_bar(b));
    }

    fn load_bar(&self, b: &Bar) {
        let shown = self.shown.borrow();
        let Some(s) = shown.as_ref() else { return };
        let i = b.index.get() as usize;
        let Some(h) = s.diff.hunks.get(i) else { return };
        b.updating.set(true);
        b.place.set_text(&h.place());
        let last = (h.new_start + h.new_count.saturating_sub(1)).max(h.new_start);
        b.place.set_tooltip_text(Some(&format!("Lines {} to {last}", h.new_start)));
        let heading = clipped(s.diff.heading(i), LONGEST);
        b.label.set_text(&place_name(&heading));
        if i == 0 {
            b.root.add_css_class("first");
        } else {
            b.root.remove_css_class("first");
        }
        let purpose = self.purpose.get();
        let commit = purpose == Purpose::Commit;
        let asks = purpose == Purpose::Conflict
            && h.lines.clone().any(|i| {
                let l = s.diff.bytes(i);
                s.diff.lines[i].kind == LineKind::Add
                    && (l.starts_with(b"<<<<<<<") || l.starts_with(b"=======") || l.starts_with(b">>>>>>>"))
            });
        b.check.set_visible(commit);
        let able = self.on_block.borrow().is_some() && !self.splitting.get();
        for x in [&b.first, &b.second] {
            x.set_visible(able && (commit || asks));
        }
        b.edit.set_visible(able && asks);
        let (one, two) = if asks { ("Use ours", "Use theirs") } else { ("Stash", "Discard") };
        b.first.set_label(one);
        b.second.set_label(two);
        let (one, two) = if asks {
            ("Keep only the version of the current side here", "Keep only the version that comes in here")
        } else {
            ("Stash these lines", "Put these lines back to the last commit")
        };
        b.first.set_tooltip_text(Some(one));
        b.second.set_tooltip_text(Some(two));
        b.reviewed.set_visible(purpose == Purpose::Review);
        if commit {
            let mut changed =
                h.lines.clone().filter(|i| s.diff.lines[*i].kind != LineKind::Context).map(|i| self.is_on(i));
            let first = changed.next().unwrap_or(true);
            let mixed = changed.any(|x| x != first);
            b.check.set_inconsistent(mixed);
            b.check.set_active(first && !mixed);
        }
        let done = self.reviewed.borrow().get(i).copied().unwrap_or(false);
        b.reviewed.set_active(done);
        b.reviewed.set_label(if done { "Reviewed" } else { "Mark reviewed" });
        b.updating.set(false);
    }

    fn refresh_ticks(&self) {
        self.each_row(|r| {
            r.describe(self);
            r.queue_draw();
        });
        self.each_bar();
    }

    fn set_lines(&self, lines: impl Iterator<Item = usize>, on: bool) {
        {
            let shown = self.shown.borrow();
            let Some(s) = shown.as_ref() else { return };
            let mut v = self.on.borrow_mut();
            if v.is_empty() {
                *v = vec![true; s.diff.lines.len()];
            }
            for i in lines {
                if let Some(x) = v.get_mut(i) {
                    *x = on;
                }
            }
        }
        self.refresh_ticks();
        if let Some(f) = self.changed.borrow().as_ref() {
            f();
        }
    }

    fn block_lines(&self, block: usize) -> std::ops::Range<usize> {
        self.shown.borrow().as_ref().and_then(|s| s.diff.hunks.get(block).map(|h| h.lines.clone())).unwrap_or(0..0)
    }

    fn selected_lines(&self) -> Vec<usize> {
        let shown = self.shown.borrow();
        let Some(s) = shown.as_ref() else {
            return Vec::new();
        };
        let bits = self.selection.selection();
        let mut v = Vec::new();
        for k in 0..bits.size() {
            match s.rows.get(bits.nth(k as u32) as usize) {
                Some(RowKind::Line(i)) => v.push(*i as usize),
                Some(RowKind::Pair(a, b)) => v.extend([a, b].into_iter().filter(|i| **i != NONE).map(|i| *i as usize)),
                _ => {}
            }
        }
        v.dedup();
        v
    }

    fn copy(&self) {
        let lines = self.selected_lines();
        let shown = self.shown.borrow();
        let Some(s) = shown.as_ref() else { return };
        let mut text: Vec<String> =
            lines.iter().map(|i| String::from_utf8_lossy(s.diff.bytes(*i)).into_owned()).collect();
        if !text.is_empty() {
            text.push(String::new());
            self.list.clipboard().set_text(&text.join("\n"));
        }
    }
}

/// The part between the common start and the common end of two lines.
/// `None` when most of the line is different, as colour would not help then.
fn different(a: &str, b: &str) -> Option<std::ops::Range<usize>> {
    let start: usize = a.chars().zip(b.chars()).take_while(|(x, y)| x == y).map(|(x, _)| x.len_utf8()).sum();
    let end: usize = a[start..]
        .chars()
        .rev()
        .zip(b[start..].chars().rev())
        .take_while(|(x, y)| x == y)
        .map(|(x, _)| x.len_utf8())
        .sum();
    let r = start..a.len() - end;
    let shared = a[..start].trim().len() + a[a.len() - end..].trim().len();
    (!r.is_empty() && shared * 3 >= a.trim().len()).then(|| whole_words(a, from_word_start(a, r)))
}

/// "a simple" to "a small and simple" is "small and " and not "mall and s".
/// Both say the same, so take the one that begins with a word.
fn from_word_start(a: &str, r: std::ops::Range<usize>) -> std::ops::Range<usize> {
    let in_word = |c: char| c.is_alphanumeric() || c == '_';
    let mut at = r.clone();
    loop {
        let before = a[..at.start].chars().next_back();
        if !before.is_some_and(in_word) || !a[at.start..].starts_with(in_word) {
            return at;
        }
        match (before, a[..at.end].chars().next_back()) {
            (Some(x), Some(y)) if x == y => at = at.start - x.len_utf8()..at.end - x.len_utf8(),
            _ => return r,
        }
    }
}

/// "const" to "let" is all of "const", though both end with a "t". A word that
/// is mostly the same keeps its small mark.
fn whole_words(a: &str, r: std::ops::Range<usize>) -> std::ops::Range<usize> {
    let word = |c: &char| c.is_alphanumeric() || *c == '_';
    let size = |i: &mut dyn Iterator<Item = char>| {
        i.take_while(word).fold((0, 0), |(n, bytes), c| (n + 1, bytes + c.len_utf8()))
    };
    let (mut start, mut end) = (r.start, r.end);
    let (before, first) = (size(&mut a[..r.start].chars().rev()), size(&mut a[r.clone()].chars()));
    if first.0 > before.0 {
        start -= before.1;
    }
    let (after, last) = (size(&mut a[r.end..].chars()), size(&mut a[r.clone()].chars().rev()));
    if last.0 > after.0 {
        end += after.1;
    }
    start..end
}

/// The line that git found above a hunk, if it names a place. Without a rule
/// for the language git takes the first line that starts with a letter.
fn place_name(heading: &str) -> String {
    let h = heading.trim();
    let noise = ["import ", "from ", "use ", "using ", "package ", "#include", "require", "@import"];
    if noise.iter().any(|n| h.starts_with(n)) {
        return String::new();
    }
    let h = h.trim_end_matches('{').trim_end();
    // describe("Cart", () => {
    h.strip_suffix(", () =>").map_or_else(|| h.to_owned(), |h| format!("{h})"))
}

/// Looks at a view without keeping it.
pub struct WeakView(Weak<Inner>);

impl WeakView {
    pub fn is_split(&self) -> Option<bool> {
        self.0.upgrade().map(|v| v.split.get())
    }
}

impl DiffView {
    pub fn downgrade(&self) -> WeakView {
        WeakView(Rc::downgrade(&self.0))
    }

    pub fn new() -> Self {
        let lines: Lines = glib::Object::new();
        let selection = gtk::MultiSelection::new(Some(lines.clone()));
        let list = gtk::ListView::builder().model(&selection).css_classes(["diff"]).build();
        list.update_property(&[gtk::accessible::Property::Label("Changes in this file")]);
        let root = gtk::ScrolledWindow::builder()
            .child(&list)
            .hexpand(true)
            .vexpand(true)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .build();
        let v = Self(Rc::new(Inner {
            root,
            list,
            lines,
            selection,
            shown: RefCell::new(None),
            name: RefCell::default(),
            purpose: Cell::new(Purpose::Read),
            splitting: Cell::new(false),
            split: Cell::new(false),
            other_colors: Cell::new(false),
            on: RefCell::default(),
            reviewed: RefCell::default(),
            rows: RefCell::default(),
            bars: RefCell::default(),
            size: Cell::default(),
            slim: Cell::new(false),
            changed: RefCell::default(),
            on_block: RefCell::default(),
        }));
        v.list.set_factory(Some(&v.factory()));

        let keys = gtk::EventControllerKey::new();
        let w = Rc::downgrade(&v.0);
        keys.connect_key_pressed(move |_, key, _, mods| {
            let Some(v) = w.upgrade() else {
                return glib::Propagation::Proceed;
            };
            let ctrl = mods.contains(gdk::ModifierType::CONTROL_MASK);
            match key {
                gdk::Key::c if ctrl => v.copy(),
                gdk::Key::space if v.purpose.get() == Purpose::Commit => {
                    let lines = v.selected_lines();
                    let on = lines.iter().any(|i| !v.is_on(*i));
                    v.set_lines(lines.into_iter(), on);
                }
                _ => return glib::Propagation::Proceed,
            }
            glib::Propagation::Stop
        });
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        v.list.add_controller(keys);

        let w = Rc::downgrade(&v.0);
        let restyle = move || {
            if let Some(v) = w.upgrade() {
                v.size.take();
                v.each_row(|r| r.load(&v));
            }
        };
        let again = restyle.clone();
        adw::StyleManager::default().connect_dark_notify(move |_| again());
        let again = restyle.clone();
        gtk::Settings::for_display(&v.list.display()).connect_gtk_xft_hinting_notify(move |_| again());
        v.list.connect_map(move |_| restyle());
        v
    }

    fn factory(&self) -> gtk::SignalListItemFactory {
        let f = gtk::SignalListItemFactory::new();
        let w = Rc::downgrade(&self.0);
        f.connect_setup(move |_, item| {
            let (Some(v), Some(item)) = (w.upgrade(), item.downcast_ref::<gtk::ListItem>()) else {
                return;
            };
            item.set_child(Some(&crate::ui::cell(gtk::Orientation::Vertical, 0)));
            let w = Rc::downgrade(&v);
            // Lines above came or went: same row, other place.
            item.connect_position_notify(move |item| {
                if let Some(v) = w.upgrade() {
                    bind(&v, item);
                }
            });
        });
        let w = Rc::downgrade(&self.0);
        f.connect_bind(move |_, item| {
            if let (Some(v), Some(item)) = (w.upgrade(), item.downcast_ref::<gtk::ListItem>()) {
                bind(&v, item);
            }
        });
        f
    }

    pub fn set_purpose(&self, p: Purpose) {
        self.purpose.set(p);
    }
    pub fn purpose(&self) -> Purpose {
        self.purpose.get()
    }
    pub fn set_splitting(&self) {
        self.splitting.set(true);
    }
    pub fn set_other_colors(&self, on: bool) {
        self.other_colors.set(on);
        self.each_row(|r| r.load(&self.0));
    }
    pub fn connect_changed(&self, f: impl Fn() + 'static) {
        *self.changed.borrow_mut() = Some(Box::new(f));
    }
    /// A button above a block was clicked.
    pub fn connect_block(&self, f: impl Fn(BlockDo, usize) + 'static) {
        *self.on_block.borrow_mut() = Some(Box::new(f));
    }
    /// One column of line numbers, for two diffs next to each other.
    pub fn set_slim(&self) {
        self.slim.set(true);
    }

    pub fn set_split(&self, split: bool) {
        if self.split.replace(split) == split {
            return;
        }
        let Some(diff) = self.diff() else { return };
        let name = self.name.borrow().clone();
        self.replace(Some(Shown::new(diff, &name, split, self.slim.get())), false);
    }

    pub fn diff(&self) -> Option<Arc<TextDiff>> {
        self.shown.borrow().as_ref().map(|s| s.diff.clone())
    }

    /// Shows a diff. With `same_file` the view stays where it is.
    pub fn show(&self, name: &str, diff: Arc<TextDiff>, same_file: bool) {
        name.clone_into(&mut self.name.borrow_mut());
        self.on.borrow_mut().clear();
        self.reviewed.borrow_mut().clear();
        self.replace(Some(Shown::new(diff, name, self.split.get(), self.slim.get())), same_file);
    }

    pub fn clear(&self) {
        self.on.borrow_mut().clear();
        self.replace(None, false);
    }

    fn replace(&self, new: Option<Shown>, keep_place: bool) {
        let count = |s: &Option<Shown>| s.as_ref().map_or(0, |s| s.rows.len());
        let (start, gone, added) = {
            let old = self.shown.borrow();
            let (a, b) = (count(&old), count(&new));
            match (&*old, &new) {
                (Some(o), Some(n)) if keep_place => {
                    let most = a.min(b);
                    let start = (0..most).take_while(|i| o.same_row(*i, n, *i)).count();
                    let end = (0..most - start).take_while(|i| o.same_row(a - 1 - i, n, b - 1 - i)).count();
                    (start, a - start - end, b - start - end)
                }
                _ => (0, a, b),
            }
        };
        let total = count(&new) as u32;
        let digits = |s: &Option<Shown>| s.as_ref().map_or(0, |s| s.digits);
        let wider = digits(&self.shown.borrow()) != digits(&new);
        *self.shown.borrow_mut() = new;
        self.lines.imp().count.set(total);
        if gone > 0 || added > 0 {
            self.lines.items_changed(start as u32, gone as u32, added as u32);
        }
        // Rows that stayed may have new line numbers or colours.
        self.each_row(|r| r.load(&self.0));
        self.each_bar();
        if wider {
            self.list.queue_resize();
        }
        if !keep_place && total > 0 {
            self.root.vadjustment().set_value(0.0);
            self.list.scroll_to(0, gtk::ListScrollFlags::NONE, None);
        }
    }

    /// For each line of the diff: is it in the commit?
    pub fn chosen(&self) -> Vec<bool> {
        let shown = self.shown.borrow();
        let Some(s) = shown.as_ref() else {
            return Vec::new();
        };
        s.diff.lines.iter().enumerate().map(|(i, l)| l.kind != LineKind::Context && self.is_on(i)).collect()
    }

    pub fn set_chosen(&self, on: Vec<bool>) {
        *self.on.borrow_mut() = on;
        self.refresh_ticks();
    }

    pub fn set_reviewed(&self, blocks: Vec<bool>) {
        *self.reviewed.borrow_mut() = blocks;
        self.each_bar();
    }

    pub fn block_range(&self, block: usize) -> std::ops::Range<usize> {
        self.block_lines(block)
    }

    pub fn scroll_to_line(&self, line: usize) {
        let at = self.shown.borrow().as_ref().and_then(|s| {
            s.rows.iter().position(|r| {
                matches!(r, RowKind::Line(i) if *i as usize == line)
                    || matches!(r, RowKind::Pair(a, b) if *a as usize == line || *b as usize == line)
            })
        });
        if let Some(at) = at {
            self.list.scroll_to(at as u32, gtk::ListScrollFlags::FOCUS | gtk::ListScrollFlags::SELECT, None);
        }
    }

    /// The first row that was added or removed.
    pub fn first_change(&self) -> Option<usize> {
        let shown = self.shown.borrow();
        let s = shown.as_ref()?;
        let changed = |i: &u32| s.diff.lines.get(*i as usize).is_some_and(|l| l.kind != LineKind::Context);
        s.rows.iter().position(|r| match r {
            RowKind::Block(_) => false,
            RowKind::Line(i) => changed(i),
            RowKind::Pair(a, b) => changed(a) || changed(b),
        })
    }

    /// Goes to a row, with a few lines above it. A new list knows its height
    /// only after it was laid out, so this happens a moment later.
    pub fn open_at(&self, row: usize) {
        let (view, frames) = (self.downgrade(), Cell::new(0));
        self.root.add_tick_callback(move |_, _| {
            let Some(v) = view.0.upgrade() else { return glib::ControlFlow::Break };
            let total = v.shown.borrow().as_ref().map_or(0, |s| s.rows.len());
            if row >= total {
                return glib::ControlFlow::Break;
            }
            frames.set(frames.get() + 1);
            match frames.get() {
                1 => glib::ControlFlow::Continue,
                2 => {
                    let a = v.root.vadjustment();
                    // Long lines take more room, so this is only nearly right.
                    a.set_value(a.upper() * row.saturating_sub(4) as f64 / total as f64);
                    glib::ControlFlow::Continue
                }
                3 => {
                    v.list.scroll_to(row as u32, gtk::ListScrollFlags::NONE, None);
                    glib::ControlFlow::Continue
                }
                _ => {
                    v.list.scroll_to(row.saturating_sub(4) as u32, gtk::ListScrollFlags::NONE, None);
                    glib::ControlFlow::Break
                }
            }
        });
    }

    /// Puts several views at the same height. Like `open_at`, a moment later.
    /// `moving` is set while it does that.
    pub fn put_at(views: [Self; 2], place: f64, moving: &Rc<Cell<bool>>) {
        let (weak, moving, frames) = (views.each_ref().map(Self::downgrade), moving.clone(), Cell::new(0));
        views[1].root.add_tick_callback(move |_, _| {
            let before = moving.replace(true);
            for v in weak.iter().filter_map(|w| w.0.upgrade()) {
                v.root.vadjustment().set_value(place);
            }
            moving.set(before);
            frames.set(frames.get() + 1);
            if frames.get() < 4 { glib::ControlFlow::Continue } else { glib::ControlFlow::Break }
        });
    }

    /// How far down the list is.
    pub fn scroll(&self) -> gtk::Adjustment {
        self.root.vadjustment()
    }

    pub fn list(&self) -> &gtk::ListView {
        &self.list
    }
}

fn bind(v: &Rc<Inner>, item: &gtk::ListItem) {
    let Some(holder) = item.child().and_downcast::<gtk::Box>() else {
        return;
    };
    let at = item.position();
    let kind = v.shown.borrow().as_ref().and_then(|s| s.rows.get(at as usize).copied());
    let is_block = matches!(kind, Some(RowKind::Block(_)));
    item.set_selectable(!is_block);
    if let Some(RowKind::Block(i)) = kind {
        // SAFETY: only this function stores "bar", always as this type.
        let bar = unsafe { holder.data::<Rc<Bar>>("bar").map(|b| b.as_ref().clone()) };
        let bar = bar.unwrap_or_else(|| {
            let b = new_bar(v);
            holder.append(&b.root);
            v.bars.borrow_mut().push(Rc::downgrade(&b));
            // SAFETY: see above.
            unsafe { holder.set_data("bar", b.clone()) };
            b
        });
        bar.index.set(i);
        bar.root.set_visible(true);
        v.load_bar(&bar);
        if let Some(r) = row_of(&holder) {
            r.set_visible(false);
        }
        return;
    }
    // SAFETY: see above.
    if let Some(b) = unsafe { holder.data::<Rc<Bar>>("bar").map(|b| b.as_ref().clone()) } {
        b.root.set_visible(false);
    }
    let row = row_of(&holder).unwrap_or_else(|| {
        let r = new_row(v);
        holder.append(&r);
        r
    });
    row.imp().position.set(at);
    row.set_visible(true);
    row.load(v);
}

fn row_of(holder: &gtk::Box) -> Option<Row> {
    let mut c = holder.first_child();
    while let Some(w) = c {
        if let Some(r) = w.downcast_ref::<Row>() {
            return Some(r.clone());
        }
        c = w.next_sibling();
    }
    None
}

fn new_row(v: &Rc<Inner>) -> Row {
    let r: Row = glib::Object::builder().property("accessible-role", gtk::AccessibleRole::Label).build();
    *r.imp().view.borrow_mut() = Rc::downgrade(v);
    v.rows.borrow_mut().push(r.downgrade());

    let click = gtk::GestureClick::new();
    let (w, row) = (Rc::downgrade(v), r.downgrade());
    click.connect_pressed(move |g, _, x, _| {
        let (Some(v), Some(row)) = (w.upgrade(), row.upgrade()) else {
            return;
        };
        if v.purpose.get() == Purpose::Commit
            && let Some(i) = row.tick_at(&v, x)
        {
            g.set_state(gtk::EventSequenceState::Claimed);
            let on = !v.is_on(i);
            v.set_lines(std::iter::once(i), on);
        }
    });
    r.add_controller(click);

    let motion = gtk::EventControllerMotion::new();
    let (w, row) = (Rc::downgrade(v), r.downgrade());
    motion.connect_motion(move |_, x, _| {
        let (Some(v), Some(row)) = (w.upgrade(), row.upgrade()) else {
            return;
        };
        let over = v.purpose.get() == Purpose::Commit && row.tick_at(&v, x).is_some();
        if row.imp().hover_gutter.replace(over) != over {
            row.set_cursor_from_name(over.then_some("pointer"));
            row.queue_draw();
        }
    });
    let row = r.downgrade();
    motion.connect_leave(move |_| {
        if let Some(row) = row.upgrade()
            && row.imp().hover_gutter.replace(false)
        {
            row.queue_draw();
        }
    });
    r.add_controller(motion);
    r
}

fn new_bar(v: &Rc<Inner>) -> Rc<Bar> {
    let root = crate::ui::cell(gtk::Orientation::Horizontal, 8);
    root.add_css_class("hunk");
    let check = gtk::CheckButton::builder().tooltip_text("Commit this hunk").valign(gtk::Align::Center).build();
    check.update_property(&[gtk::accessible::Property::Label("Commit this hunk")]);
    let place = crate::ui::label("", &["m", "faint"]);
    let label = crate::ui::label("", &["m", "dim"]);
    label.set_hexpand(true);
    let button = || gtk::Button::builder().css_classes(["txt", "low"]).valign(gtk::Align::Center).build();
    let (first, second, edit) = (button(), button(), button());
    edit.set_label("Open in editor");
    let reviewed = gtk::ToggleButton::builder().css_classes(["txt", "low"]).valign(gtk::Align::Center).build();
    let buttons = crate::ui::cell(gtk::Orientation::Horizontal, 0);
    for x in [&first, &second, &edit] {
        buttons.append(x);
    }
    buttons.append(&reviewed);
    root.append(&check);
    root.append(&place);
    root.append(&label);
    root.append(&buttons);
    let b = Rc::new(Bar {
        root,
        check,
        place,
        label,
        first,
        second,
        edit,
        reviewed,
        index: Cell::new(0),
        updating: Cell::new(false),
    });

    let (w, bar) = (Rc::downgrade(v), Rc::downgrade(&b));
    b.check.connect_toggled(move |c| {
        let (Some(v), Some(b)) = (w.upgrade(), bar.upgrade()) else {
            return;
        };
        if !b.updating.get() {
            let lines = v.block_lines(b.index.get() as usize);
            v.set_lines(lines, c.is_active());
        }
    });
    for (button, commit, conflict) in [
        (&b.first, BlockDo::Stash, BlockDo::Ours),
        (&b.second, BlockDo::Discard, BlockDo::Theirs),
        (&b.edit, BlockDo::Edit, BlockDo::Edit),
    ] {
        let (w, bar) = (Rc::downgrade(v), Rc::downgrade(&b));
        button.connect_clicked(move |_| {
            if let (Some(v), Some(b)) = (w.upgrade(), bar.upgrade())
                && let Some(f) = v.on_block.borrow().as_ref()
            {
                let what = if v.purpose.get() == Purpose::Conflict { conflict } else { commit };
                f(what, b.index.get() as usize);
            }
        });
    }
    let (w, bar) = (Rc::downgrade(v), Rc::downgrade(&b));
    b.reviewed.connect_toggled(move |_| {
        if let (Some(v), Some(b)) = (w.upgrade(), bar.upgrade())
            && !b.updating.get()
            && let Some(f) = v.on_block.borrow().as_ref()
        {
            f(BlockDo::Reviewed, b.index.get() as usize);
        }
    });
    b
}

/// Long lines break without a hyphen, because it would look like a part of the code.
/// Signs such as `=>` stay two letters, as they are in the file.
fn plain(line: i32) -> pango::AttrList {
    let attrs = pango::AttrList::new();
    attrs.insert(pango::AttrInt::new_line_height_absolute(line * pango::SCALE));
    attrs.insert(pango::AttrFontFeatures::new("liga 0, calt 0, tnum 1"));
    attrs.insert(pango::AttrInt::new_insert_hyphens(false));
    attrs
}

#[cfg(test)]
mod tests {
    use super::*;
    use headrail_core::diff::{Content, compare};

    fn text(a: &str, b: &str) -> Arc<TextDiff> {
        match compare(a.as_bytes(), b.as_bytes()) {
            Content::Text(t) => Arc::new(t),
            c => panic!("{c:?}"),
        }
    }

    #[test]
    fn a_hunk_names_its_place() {
        assert_eq!(place_name("export class Cart {"), "export class Cart");
        assert_eq!(place_name("describe(\"Cart\", () => {"), "describe(\"Cart\")");
        assert_eq!(place_name("import { Money } from \"./money\";"), "");
        assert_eq!(place_name("fn used(a: u8) -> u8 {"), "fn used(a: u8) -> u8");
    }

    #[test]
    fn long_lines_get_no_hyphens() {
        assert!(plain(20).to_str().contains("insert-hyphens false"), "{}", plain(20).to_str());
    }

    #[test]
    fn rows_for_both_layouts() {
        let d = text("a\nb\nc\n", "a\nX\nY\nc\n");
        let one = Shown::new(d.clone(), "x.rs", false, false);
        assert_eq!(one.rows.len(), 6);
        let two = Shown::new(d, "x.rs", true, false);
        assert_eq!(
            two.rows,
            [RowKind::Block(0), RowKind::Pair(0, 0), RowKind::Pair(1, 2), RowKind::Pair(NONE, 3), RowKind::Pair(4, 4)]
        );
        assert_eq!(two.partner[1], 2);
    }

    #[test]
    fn only_the_changed_part_of_a_line_is_marked() {
        assert_eq!(different("let a = 1;", "let a = 22;"), Some(8..9));
        assert_eq!(different("completely", "other text"), None);
        assert_eq!(different("é1é", "é2é"), Some(2..3));
        assert_eq!(different("aa", "aaa"), None);
        let long = "a small and simple app";
        assert_eq!(&long[different(long, "a simple app").unwrap()], "small and ");
        assert_eq!(different("a simple app", long), None);
        assert_eq!(different("let ab = é;", "let ac = é;"), Some(5..6));
        assert_eq!(different("const due = total();", "let due = total();"), Some(0..5));
        assert_eq!(different("let due = total();", "const due = total();"), Some(0..3));
        assert_eq!(different("let due_date = 1;", "let due_time = 1;"), Some(8..12));
    }

    #[test]
    fn many_long_lines_are_shown_shorter_than_a_few() {
        let diff = |lines: usize| {
            let new = format!("{}\n", "x".repeat(4000)).repeat(lines);
            let headrail_core::diff::Content::Text(d) = headrail_core::diff::compare(b"", new.as_bytes()) else {
                panic!()
            };
            longest_shown(&d)
        };
        assert_eq!((diff(3), diff(500)), (LONGEST, 300));
    }

    #[test]
    fn hidden_characters_become_visible() {
        assert_eq!(clipped(b"a\rb\x00", LONGEST), "a\u{240d}b\u{2400}");
        assert_eq!(clipped("x\u{202e}y".as_bytes(), LONGEST), "x\u{fffd}y");
        assert_eq!(clipped("x\u{e0041}\u{feff}y".as_bytes(), LONGEST), "x\u{fffd}\u{fffd}y");
        let long = "é".repeat(LONGEST);
        assert!(clipped(long.as_bytes(), LONGEST).starts_with("éé"));
        assert!(!clipped(long.as_bytes(), LONGEST).contains('\u{fffd}'));
    }
}
