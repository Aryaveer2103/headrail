//! The right side: a file header, optional notes, and the diff or a message.

use crate::diff_view::{DiffView, Purpose};
use crate::file_list::{show_counts, show_path};
use crate::glyph;
use crate::ui;
use adw::prelude::*;
use gtk::{gdk, glib};
use headrail_core::RepoPath;
use headrail_core::diff::{Content, Diff};
use headrail_core::pictures::{Pictures, is_picture};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

#[derive(Clone)]
pub struct DiffPane {
    pub root: gtk::Box,
    pub view: DiffView,
    /// Back to the list, in a narrow window.
    pub back: gtk::Button,
    pub header: gtk::Box,
    /// Buttons for the file, at the end of the header.
    pub tools: gtk::Box,
    /// Space between the header and the diff.
    pub notes: gtk::Box,
    pub load_anyway: gtk::Button,
    /// Something about the file in a few words, after its name.
    pub about: gtk::Label,
    /// The lines of the first hunk, in the small header.
    place: gtk::Label,
    path: gtk::Label,
    counts: gtk::Label,
    split: [gtk::ToggleButton; 2],
    stack: gtk::Stack,
    message: gtk::Label,
    images: gtk::Box,
    shown: Rc<RefCell<Option<RepoPath>>>,
    /// Added and deleted lines, to draw them again in other colours.
    count: Rc<Cell<Option<(usize, usize)>>>,
    fixed: Rc<Cell<bool>>,
}

impl DiffPane {
    pub fn new(purpose: Purpose) -> Self {
        let view = DiffView::new();
        view.set_purpose(purpose);
        let path = ui::label("", &["m"]);
        path.set_ellipsize(gtk::pango::EllipsizeMode::Start);
        let counts = ui::label("", &["m"]);
        counts.set_ellipsize(gtk::pango::EllipsizeMode::None);
        let about = ui::label("", &["dim"]);
        about.set_hexpand(true);
        let tools = ui::row(8);
        let back = glyph::button("back", "Back to the list (Esc)");
        back.add_css_class("back");
        let header = ui::row(8);
        header.add_css_class("head");
        header.append(&back);
        let place = ui::label("", &["m", "faint"]);
        place.set_ellipsize(gtk::pango::EllipsizeMode::None);
        place.set_visible(false);
        header.append(&place);
        header.append(&path);
        header.append(&counts);
        header.append(&about);
        let split = [("Unified", "One column"), ("Split", "Old and new side by side")]
            .map(|(name, tip)| gtk::ToggleButton::builder().label(name).tooltip_text(tip).build());
        split[1].set_group(Some(&split[0]));
        split[0].set_active(true);
        let seg = ui::row(0);
        seg.add_css_class("seg");
        seg.set_valign(gtk::Align::Center);
        split.iter().for_each(|b| seg.append(b));
        header.append(&seg);
        header.append(&tools);
        let notes = ui::column(0);
        let load_anyway =
            gtk::Button::builder().label("Show it anyway").halign(gtk::Align::Center).visible(false).build();
        let message = ui::text("", &["dim"]);
        message.set_justify(gtk::Justification::Center);
        message.set_xalign(0.5);
        message.set_max_width_chars(70);
        let middle = ui::column(10);
        middle.set_valign(gtk::Align::Center);
        middle.set_vexpand(true);
        middle.set_margin_start(16);
        middle.set_margin_end(16);
        middle.append(&message);
        middle.append(&load_anyway);
        let images = ui::row(12);
        images.set_homogeneous(true);
        images.add_css_class("images");
        let stack = gtk::Stack::builder().vexpand(true).build();
        stack.add_named(&view.root, Some("diff"));
        stack.add_named(&middle, Some("message"));
        stack.add_named(&gtk::ScrolledWindow::builder().child(&images).build(), Some("images"));
        let root = ui::column(0);
        root.append(&header);
        root.append(&notes);
        root.append(&stack);
        let p = Self {
            root,
            view,
            back,
            header,
            tools,
            notes,
            load_anyway,
            about,
            place,
            path,
            counts,
            split,
            stack,
            message,
            images,
            shown: Rc::default(),
            count: Rc::default(),
            fixed: Rc::default(),
        };
        // Only weak references here, or a closed window would live on.
        let view = p.view.downgrade();
        p.split[1].connect_toggled(move |b| {
            if view.is_split().is_some_and(|now| now != b.is_active()) {
                let _ = b.activate_action("win.side-by-side", None);
            }
        });
        let (path, counts) = (p.path.downgrade(), p.counts.downgrade());
        let (shown, count) = (p.shown.clone(), p.count.clone());
        adw::StyleManager::default().connect_dark_notify(move |_| {
            let (Some(path), Some(counts)) = (path.upgrade(), counts.upgrade()) else { return };
            if let Some(p) = &*shown.borrow() {
                show_path(&path, p);
            }
            if let Some((a, d)) = count.get() {
                show_counts(&counts, a, d);
            }
        });
        p.say("");
        p
    }

    pub fn set_split(&self, on: bool) {
        self.view.set_split(on);
        self.split[usize::from(on)].set_active(true);
    }

    /// Leaves out the choice between one and two columns.
    pub fn hide_layout(&self) {
        if let Some(seg) = self.split[0].parent() {
            seg.set_visible(false);
        }
        self.fixed.set(true);
    }

    /// Leaves out what is nice to have, so that the file name stays readable.
    pub fn set_narrow(&self, narrow: bool) {
        self.about.set_opacity(if narrow { 0.0 } else { 1.0 });
        if let Some(seg) = self.split[0].parent() {
            seg.set_visible(!narrow && !self.fixed.get());
        }
    }

    fn name(&self, path: &RepoPath) {
        self.header.set_visible(true);
        show_path(&self.path, path);
        self.path.set_tooltip_text(Some(&path.to_string()));
        self.shown.replace(Some(path.clone()));
        self.count.set(None);
        self.counts.set_text("");
        self.about.set_text("");
        self.place.set_text("");
    }

    pub fn shown(&self) -> Option<RepoPath> {
        self.shown.borrow().clone()
    }

    pub fn clear_notes(&self) {
        while let Some(c) = self.notes.first_child() {
            self.notes.remove(&c);
        }
    }

    /// Shows one line of text instead of a file.
    pub fn say(&self, text: &str) {
        self.shown.replace(None);
        self.header.set_visible(false);
        self.clear_notes();
        self.view.clear();
        self.tell(text);
    }

    fn tell(&self, text: &str) {
        self.load_anyway.set_visible(false);
        self.message.set_text(text);
        self.stack.set_visible_child_name("message");
    }

    /// For two of these next to each other: a small header with the counts at its end.
    pub fn make_slim(&self) {
        self.view.set_slim();
        self.hide_layout();
        self.back.set_visible(false);
        self.header.set_css_classes(&["hunk", "first"]);
        self.header.reorder_child_after(&self.counts, Some(&self.about));
    }

    /// A small header that begins with the lines, for one diff below a list
    /// that has the counts.
    pub fn make_slim_with_place(&self) {
        self.make_slim();
        self.place.set_visible(true);
        self.counts.set_visible(false);
    }

    /// Shows a few words about a file.
    pub fn show_text(&self, path: &RepoPath, text: &str) {
        self.name(path);
        self.view.clear();
        self.tell(text);
    }

    /// For a conflict where one side has no lines to show, such as a deleted file.
    pub fn nothing_to_compare(&self) {
        self.tell("The file in your folder is your own version, unchanged.");
    }

    pub fn show(&self, path: &RepoPath, d: Diff) {
        let (mode_changed, old_mode, new_mode) = (d.mode_changed(), d.old_mode, d.new_mode);
        let same = self.shown.borrow().as_ref() == Some(path);
        self.name(path);
        match d.content {
            Content::Text(t) => {
                if let Some(h) = t.hunks.first() {
                    self.place.set_text(&h.place());
                }
                self.count.set(Some((t.added(), t.deleted())));
                show_counts(&self.counts, t.added(), t.deleted());
                self.counts.update_property(&[gtk::accessible::Property::Label(&format!(
                    "{} added, {} deleted",
                    ui::count(t.added(), "line", "lines"),
                    t.deleted()
                ))]);
                self.view.show(
                    &path.file_name(),
                    Arc::new(t),
                    same && self.stack.visible_child_name().as_deref() == Some("diff"),
                );
                self.stack.set_visible_child_name("diff");
                return;
            }
            Content::Binary => self.tell("This is not a text file, so there are no lines to compare."),
            Content::TooLarge => {
                self.tell("This change is very large. Showing it can take a moment and a lot of memory.");
                self.load_anyway.set_visible(true);
            }
            Content::Submodule { old, new } => {
                let short = |s: &str| {
                    if s.is_empty() { "nothing".to_owned() } else { s[..s.len().min(7)].to_owned() }
                };
                self.tell(&format!("This submodule moved from {} to {}.", short(&old), short(&new)));
            }
            Content::Same if mode_changed => self.tell(if new_mode & 0o111 != 0 {
                "This file can now be run as a program. Its content is the same."
            } else {
                "This file can no longer be run as a program. Its content is the same."
            }),
            Content::Same if old_mode == 0 => self.tell("This new file is empty."),
            Content::Same => self.tell("The content is the same as before."),
        }
        self.view.clear();
    }

    pub fn show_error(&self, path: &RepoPath, e: &headrail_core::Error) {
        self.name(path);
        self.view.clear();
        self.tell(&e.message);
    }

    /// Shows the old and the new picture next to each other.
    pub fn show_images(&self, (old, new): Images) {
        while let Some(c) = self.images.first_child() {
            self.images.remove(&c);
        }
        for (title, t) in [("Before", old), ("After", new)] {
            let Some(t) = t else { continue };
            let b = ui::column(6);
            let head = ui::label(&format!("{title}, {} \u{00d7} {}", t.width(), t.height()), &["small", "dim"]);
            head.set_halign(gtk::Align::Center);
            let p = gtk::Picture::builder()
                .paintable(&t)
                .can_shrink(true)
                .content_fit(gtk::ContentFit::ScaleDown)
                .vexpand(true)
                .css_classes(["checker"])
                .alternative_text(format!("{title} the change"))
                .build();
            b.append(&head);
            b.append(&p);
            self.images.append(&b);
        }
        self.stack.set_visible_child_name("images");
    }
}

/// The old and the new picture.
pub type Images = (Option<gdk::Texture>, Option<gdk::Texture>);

/// Reads the pictures for a diff that has no text to show. Slow, so call it
/// away from the interface thread. `None` if there is nothing to look at.
pub fn images(p: &RepoPath, d: &Diff, read: impl FnOnce() -> headrail_core::Result<Pictures>) -> Option<Images> {
    if !matches!(d.content, Content::Binary | Content::TooLarge) || !is_picture(p) {
        return None;
    }
    let pics = read().ok()?;
    let unpack = |b: Option<Vec<u8>>| match b {
        None => Some(None),
        Some(b) => gdk::Texture::from_bytes(&glib::Bytes::from_owned(b)).ok().map(Some),
    };
    let both = (unpack(pics.old)?, unpack(pics.new)?);
    (both.0.is_some() || both.1.is_some()).then_some(both)
}
