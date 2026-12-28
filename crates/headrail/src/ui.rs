//! Small helpers shared by all views.

use adw::prelude::*;
use gtk::{gio, glib, pango};
use headrail_core::{Error, Kind, Result};

/// Runs slow work on another thread. The interface never waits for git.
pub async fn blocking<T: Send + 'static>(job: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
    let job = move || {
        let start = std::time::Instant::now();
        let r = job();
        if start.elapsed().as_millis() > 100 {
            headrail_core::memory::give_back();
        }
        r
    };
    gio::spawn_blocking(job).await.unwrap_or_else(|_| {
        Err(Error::new(
            Kind::Io,
            "Something in Headrail went wrong during this action. Your files were not changed after that point.",
        ))
    })
}

pub fn spawn(f: impl Future<Output = ()> + 'static) {
    glib::spawn_future_local(f);
}

pub fn label(text: &str, classes: &[&str]) -> gtk::Label {
    gtk::Label::builder().label(text).xalign(0.0).ellipsize(pango::EllipsizeMode::End).css_classes(classes).build()
}

/// A label that breaks into lines instead of being cut off.
pub fn text(text: &str, classes: &[&str]) -> gtk::Label {
    gtk::Label::builder()
        .label(text)
        .xalign(0.0)
        .wrap(true)
        .wrap_mode(pango::WrapMode::WordChar)
        .css_classes(classes)
        .build()
}

/// On a scaled screen GTK draws hinted letters without their top row of pixels
/// (seen with GTK 4.24 at 1.5, not when it draws with cairo). Hinting has no use
/// there, so turn it off. In its automatic mode GTK does not ask for our wish.
pub fn keep_letters_whole(window: &adw::ApplicationWindow) {
    window.connect_realize(|w| {
        let Some(surface) = w.surface() else { return };
        let set = |s: &gtk::gdk::Surface| {
            let settings = gtk::Settings::for_display(&s.display());
            if s.scale() == 1.0 {
                settings.reset_property("gtk-font-rendering");
                settings.reset_property("gtk-xft-hinting");
            } else {
                settings.set_gtk_font_rendering(gtk::FontRendering::Manual);
                settings.set_gtk_xft_hinting(0);
            }
        };
        set(&surface);
        surface.connect_scale_notify(set);
    });
}

/// What a screen reader says for a widget. GTK would rather take the text in
/// a button, even if there is a better name.
pub fn name(w: &impl IsA<gtk::Widget>, text: &str) {
    let w = w.as_ref();
    w.reset_relation(gtk::AccessibleRelation::LabelledBy);
    w.update_property(&[gtk::accessible::Property::Label(text)]);
}

pub fn row(spacing: i32) -> gtk::Box {
    gtk::Box::new(gtk::Orientation::Horizontal, spacing)
}

pub fn column(spacing: i32) -> gtk::Box {
    gtk::Box::new(gtk::Orientation::Vertical, spacing)
}

/// A small title above something.
pub fn titled(title: &str, inside: &impl IsA<gtk::Widget>) -> gtk::Box {
    let b = column(5);
    b.append(&label(title, &["dim"]));
    b.append(inside);
    b
}

pub fn clear(b: &gtk::Box) {
    while let Some(c) = b.first_child() {
        b.remove(&c);
    }
}

pub fn scroll(w: &impl IsA<gtk::Widget>) -> gtk::ScrolledWindow {
    gtk::ScrolledWindow::builder().child(w).vexpand(true).hscrollbar_policy(gtk::PolicyType::Never).build()
}

/// What a row of a list shows: a title, and a smaller line if there is one.
pub fn item(title: &str, short: &str) -> gtk::Box {
    if short.is_empty() {
        let b = column(0);
        b.add_css_class("problem");
        let l = label(title, &[]);
        l.set_vexpand(true);
        b.append(&l);
        return b;
    }
    two_lines(&label(title, &[]), &label(short, &["dim", "small"]))
}

pub fn two_lines(one: &impl IsA<gtk::Widget>, two: &impl IsA<gtk::Widget>) -> gtk::Box {
    let b = column(0);
    b.add_css_class("problem");
    b.add_css_class("two");
    for (w, at) in [(one.as_ref(), gtk::Align::End), (two.as_ref(), gtk::Align::Start)] {
        w.set_vexpand(true);
        w.set_valign(at);
        b.append(w);
    }
    b
}

/// A line of text in a list that nobody can choose.
pub fn note_row(text_: &str) -> gtk::ListBoxRow {
    let l = text(text_, &["dim", "problem"]);
    gtk::ListBoxRow::builder().child(&l).selectable(false).activatable(false).focusable(false).build()
}

/// A box for the rows of long lists. The theme has rules like
/// `scrolledwindow + actionbar > revealer > box`. Because of them GTK works
/// out the style of every single `box` again, and that was more than half of
/// the time while scrolling. With another name the rows share one style.
pub fn cell(o: gtk::Orientation, spacing: i32) -> gtk::Box {
    gtk::Box::builder().css_name("cell").orientation(o).spacing(spacing).build()
}

pub fn count(n: usize, one: &str, many: &str) -> String {
    if n == 1 { format!("1 {one}") } else { format!("{n} {many}") }
}

/// A shortcut in words, with Ctrl in front as everybody else writes it.
pub fn keys(accelerator: &str) -> Option<String> {
    let (key, mods) = gtk::accelerator_parse(accelerator)?;
    let s = gtk::accelerator_get_label(key, mods);
    Some(s.strip_prefix("Shift+Ctrl+").map_or_else(|| s.to_string(), |rest| format!("Ctrl+Shift+{rest}")))
}

/// "just now", "5 minutes ago", "yesterday", or a date.
pub fn ago(seconds: i64) -> String {
    let now = glib::DateTime::now_utc().map_or(0, |d| d.to_unix());
    ago_at(seconds, now)
}

/// The same for places with little room: "2 min ago".
pub fn ago_short(seconds: i64) -> String {
    let now = glib::DateTime::now_utc().map_or(0, |d| d.to_unix());
    if now - seconds < 604_800 {
        let when = ago_at(seconds, now);
        return when
            .replace(" minutes", " min")
            .replace(" minute", " min")
            .replace(" hours", " h")
            .replace(" hour", " h");
    }
    // A year is only worth its room when it is not this one.
    let year = |t| glib::DateTime::from_unix_local(t).map(|d| d.year()).ok();
    glib::DateTime::from_unix_local(seconds)
        .and_then(|d| d.format(if year(seconds) == year(now) { "%-d %b" } else { "%-d %b %Y" }))
        .map_or_else(|_| "long ago".into(), |s| s.to_string())
}

fn ago_at(then: i64, now: i64) -> String {
    let d = now - then;
    let n = |n: i64, unit: &str| {
        if n == 1 { format!("1 {unit} ago") } else { format!("{n} {unit}s ago") }
    };
    match d {
        i64::MIN..45 => "just now".into(),
        45..3600 => n(((d + 30) / 60).clamp(1, 59), "minute"),
        3600..86_400 => n(d / 3600, "hour"),
        86_400..172_800 => "yesterday".into(),
        172_800..1_209_600 => n(d / 86_400, "day"),
        _ => glib::DateTime::from_unix_local(then)
            .and_then(|d| d.format("%-d %b %Y"))
            .map_or_else(|_| "long ago".into(), |s| s.to_string()),
    }
}

mod low {
    use adw::prelude::*;
    use adw::subclass::prelude::*;
    use gtk::glib;
    use std::cell::{Cell, RefCell};

    /// As high as the text needs at its width, up to a limit.
    #[derive(Default)]
    pub struct LowLayout {
        pub text: RefCell<glib::WeakRef<gtk::Label>>,
        pub most: Cell<i32>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for LowLayout {
        const NAME: &'static str = "HeadrailLowLayout";
        type Type = super::LowLayout;
        type ParentType = gtk::LayoutManager;
    }
    impl ObjectImpl for LowLayout {}
    impl LayoutManagerImpl for LowLayout {
        fn request_mode(&self, _: &gtk::Widget) -> gtk::SizeRequestMode {
            gtk::SizeRequestMode::HeightForWidth
        }
        fn measure(&self, _: &gtk::Widget, o: gtk::Orientation, wide: i32) -> (i32, i32, i32, i32) {
            let Some(l) = self.text.borrow().upgrade() else { return (0, 0, -1, -1) };
            let (least, all, ..) = l.measure(o, wide);
            if o == gtk::Orientation::Horizontal {
                return (least, all, -1, -1);
            }
            let high = all.min(self.most.get());
            (high, high, -1, -1)
        }
        fn allocate(&self, w: &gtk::Widget, wide: i32, high: i32, base: i32) {
            if let Some(c) = w.first_child() {
                c.allocate(wide, high, base, None);
            }
        }
    }
}
glib::wrapper! {
    pub struct LowLayout(ObjectSubclass<low::LowLayout>) @extends gtk::LayoutManager;
}

/// A text that scrolls if it is higher than `most`. A `GtkScrolledWindow` alone
/// would ask for the height that the text has at its smallest width.
pub fn up_to(text: &gtk::Label, most: i32) -> gtk::Box {
    let scroll = gtk::ScrolledWindow::builder().child(text).hscrollbar_policy(gtk::PolicyType::Never).build();
    let layout: LowLayout = glib::Object::new();
    let inner = adw::subclass::prelude::ObjectSubclassIsExt::imp(&layout);
    inner.text.replace(text.downgrade());
    inner.most.set(most);
    let b = gtk::Box::new(gtk::Orientation::Vertical, 0);
    b.append(&scroll);
    b.set_layout_manager(Some(layout));
    b
}

mod left {
    use adw::prelude::*;
    use adw::subclass::prelude::*;
    use gtk::glib;
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    type Told = Rc<dyn Fn(bool)>;

    /// Gives its child the whole width up to a limit, from the left.
    #[derive(Default)]
    pub struct LeftLayout {
        pub most: Cell<i32>,
        pub tight: Cell<bool>,
        /// Hears when it gets too tight for things next to each other.
        pub told: RefCell<Option<Told>>,
    }

    /// Two columns with commits need this much.
    const TIGHT: i32 = 640;

    #[glib::object_subclass]
    impl ObjectSubclass for LeftLayout {
        const NAME: &'static str = "HeadrailLeftLayout";
        type Type = super::LeftLayout;
        type ParentType = gtk::LayoutManager;
    }
    impl ObjectImpl for LeftLayout {}
    impl LayoutManagerImpl for LeftLayout {
        fn request_mode(&self, _: &gtk::Widget) -> gtk::SizeRequestMode {
            gtk::SizeRequestMode::HeightForWidth
        }
        fn measure(&self, w: &gtk::Widget, o: gtk::Orientation, wide: i32) -> (i32, i32, i32, i32) {
            let wide = if wide < 0 { wide } else { wide.min(self.most.get()) };
            let (least, all, ..) = w.first_child().map_or((0, 0, -1, -1), |c| c.measure(o, wide));
            (least, all, -1, -1)
        }
        fn allocate(&self, w: &gtk::Widget, wide: i32, high: i32, _: i32) {
            if let Some(c) = w.first_child() {
                c.allocate(wide.min(self.most.get()), high, -1, None);
            }
            let tight = wide < TIGHT;
            if self.tight.replace(tight) != tight
                && let Some(f) = self.told.borrow().clone()
            {
                // Not now, as the widgets are just being laid out.
                glib::idle_add_local_once(move || f(tight));
            }
        }
    }
}
glib::wrapper! {
    pub struct LeftLayout(ObjectSubclass<left::LeftLayout>) @extends gtk::LayoutManager;
}

/// Not wider than `most`, and at the left edge. `tight` says how it is now, and
/// `told` hears of every change.
pub fn at_left(w: &impl IsA<gtk::Widget>, most: i32, tight: bool, told: impl Fn(bool) + 'static) -> gtk::Box {
    let layout: LeftLayout = glib::Object::new();
    let inner = adw::subclass::prelude::ObjectSubclassIsExt::imp(&layout);
    inner.most.set(most);
    inner.tight.set(tight);
    inner.told.replace(Some(std::rc::Rc::new(told)));
    let b = gtk::Box::new(gtk::Orientation::Vertical, 0);
    b.append(w);
    b.set_layout_manager(Some(layout));
    b
}

pub fn clock(seconds: i64) -> String {
    let Ok(d) = glib::DateTime::from_unix_local(seconds) else {
        return String::new();
    };
    let today = glib::DateTime::now_local().is_ok_and(|n| n.ymd() == d.ymd());
    let f = if today { "%H:%M" } else { "%-d %b, %H:%M" };
    d.format(f).map_or_else(|_| String::new(), |s| s.to_string())
}

#[cfg(test)]
mod tests {
    /// The content of the window covers a shadow, but not an outline.
    #[test]
    fn the_mark_for_dropping_a_folder_is_on_top() {
        let rule = include_str!("style.css").split(".drop-here").nth(1).unwrap();
        assert!(rule.split('}').next().unwrap().contains("outline:"));
    }

    /// A path in the build script made the build fail after the folder was moved.
    #[test]
    fn the_build_script_knows_no_fixed_path() {
        assert!(!include_str!("../build.rs").contains("env!(\"CARGO_MANIFEST_DIR"));
    }

    /// GTK puts these on parts of its own widgets. A rule for them once laid an
    /// empty bar over the first lines of every scrolled list.
    #[test]
    fn styles_leave_the_classes_of_gtk_alone() {
        let css = include_str!("style.css");
        for theirs in
            ["top", "bottom", "left", "right", "start", "end", "horizontal", "vertical", "top-bar", "bottom-bar"]
        {
            for rule in css.split('}').filter_map(|r| r.split('{').next()) {
                let rule = rule.rsplit("*/").next().unwrap_or(rule);
                let used = rule
                    .split([' ', ',', '>', ':', '\n'])
                    .any(|part| part.split('.').skip(1).any(|class| class == theirs));
                assert!(!used, "a rule uses .{theirs}: {rule}");
            }
        }
    }

    #[test]
    fn times_in_words() {
        let t = |d: i64| super::ago_at(1_000_000_000 - d, 1_000_000_000);
        assert_eq!(
            [t(-5), t(3), t(50), t(150), t(3599), t(7300), t(90_000), t(300_000)],
            [
                "just now",
                "just now",
                "1 minute ago",
                "3 minutes ago",
                "59 minutes ago",
                "2 hours ago",
                "yesterday",
                "3 days ago"
            ]
        );
        assert!(t(90_000_000).ends_with("1998"));
    }
}
