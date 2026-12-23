//! The right side: a file header, optional notes, and the diff or a message.

use crate::diff_view::{DiffView, Purpose};
use crate::ui;
use adw::prelude::*;
use gtk::{gdk, glib};
use perch_core::RepoPath;
use perch_core::diff::{Content, Diff};
use perch_core::pictures::{Pictures, is_picture};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

#[derive(Clone)]
pub struct DiffPane {
    pub root: gtk::Box,
    pub view: DiffView,
    pub header: gtk::Box,
    /// Buttons for the file, at the end of the header.
    pub tools: gtk::Box,
    /// Space between the header and the diff.
    pub notes: gtk::Box,
    pub load_anyway: gtk::Button,
    name: gtk::Label,
    folder: gtk::Label,
    counts: gtk::Label,
    split: gtk::Button,
    stack: gtk::Stack,
    message: adw::StatusPage,
    images: gtk::Box,
    shown: Rc<RefCell<Option<RepoPath>>>,
}

impl DiffPane {
    pub fn new(purpose: Purpose) -> Self {
        let view = DiffView::new();
        view.set_purpose(purpose);
        let name = ui::label("", &["heading"]);
        name.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        let folder = ui::label("", &["dim-label"]);
        folder.set_ellipsize(gtk::pango::EllipsizeMode::Start);
        let counts = ui::label("", &["dim-label", "numeric"]);
        let tools = ui::row(4);
        let header = ui::row(8);
        header.add_css_class("file-header");
        header.append(&name);
        header.append(&folder);
        header.append(&counts);
        let space = ui::row(0);
        space.set_hexpand(true);
        header.append(&space);
        header.append(&tools);
        let split = ui::icon_button("view-dual-symbolic", "Side by side");
        split.set_action_name(Some("win.side-by-side"));
        header.append(&split);
        let notes = ui::column(0);
        let load_anyway = gtk::Button::builder()
            .label("Show it anyway")
            .halign(gtk::Align::Center)
            .css_classes(["pill"])
            .visible(false)
            .build();
        let message = adw::StatusPage::builder().vexpand(true).child(&load_anyway).build();
        let images = ui::row(12);
        images.set_homogeneous(true);
        images.add_css_class("images");
        let stack = gtk::Stack::builder().vexpand(true).build();
        stack.add_named(&view.root, Some("diff"));
        stack.add_named(&message, Some("message"));
        stack.add_named(&gtk::ScrolledWindow::builder().child(&images).build(), Some("images"));
        let root = ui::column(0);
        root.append(&header);
        root.append(&notes);
        root.append(&stack);
        let p = Self {
            root,
            view,
            header,
            tools,
            notes,
            load_anyway,
            name,
            folder,
            counts,
            split,
            stack,
            message,
            images,
            shown: Rc::default(),
        };
        p.say("", "", "");
        p
    }

    /// Leaves out what is nice to have, so that the file name stays readable.
    pub fn make_narrow(&self, b: &adw::Breakpoint) {
        b.add_setter(&self.folder, "visible", Some(&false.to_value()));
        b.add_setter(&self.counts, "visible", Some(&false.to_value()));
        b.add_setter(&self.split, "visible", Some(&false.to_value()));
    }

    pub fn shown(&self) -> Option<RepoPath> {
        self.shown.borrow().clone()
    }

    pub fn clear_notes(&self) {
        while let Some(c) = self.notes.first_child() {
            self.notes.remove(&c);
        }
    }

    /// Shows a message instead of a file.
    pub fn say(&self, icon: &str, title: &str, text: &str) {
        self.shown.replace(None);
        self.header.set_visible(false);
        self.clear_notes();
        self.view.clear();
        self.tell(icon, title, text);
    }

    fn tell(&self, icon: &str, title: &str, text: &str) {
        self.load_anyway.set_visible(false);
        self.message.set_icon_name((!icon.is_empty()).then_some(icon));
        self.message.set_title(&glib::markup_escape_text(title));
        self.message.set_description(Some(&glib::markup_escape_text(text)));
        self.stack.set_visible_child_name("message");
    }

    /// For a conflict where one side has no lines to show, such as a deleted file.
    pub fn nothing_to_compare(&self) {
        self.tell(
            "dialog-question-symbolic",
            "Keep this file or not?",
            "The file in your folder is your own version, unchanged.",
        );
    }

    pub fn show(&self, path: &RepoPath, d: Diff) {
        let (mode_changed, old_mode, new_mode) = (d.mode_changed(), d.old_mode, d.new_mode);
        let same = self.shown.borrow().as_ref() == Some(path);
        self.header.set_visible(true);
        self.name.set_text(&path.file_name());
        self.name.set_tooltip_text(Some(&path.to_string()));
        let folder = path.folder();
        self.folder.set_text(&folder);
        self.folder.set_tooltip_text(Some(&path.to_string()));
        self.shown.replace(Some(path.clone()));
        self.counts.set_text("");
        match d.content {
            Content::Text(t) => {
                self.counts.set_text(&format!("+{} \u{2212}{}", t.added(), t.deleted()));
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
            Content::Binary => self.tell(
                "text-x-generic-symbolic",
                "This is not a text file",
                "Perch cannot show what changed inside it.",
            ),
            Content::TooLarge => {
                self.tell(
                    "text-x-generic-symbolic",
                    "This change is very large",
                    "Showing it may take a moment and use a lot of memory.",
                );
                self.load_anyway.set_visible(true);
            }
            Content::Submodule { old, new } => {
                let short = |s: &str| {
                    if s.is_empty() { "nothing".to_owned() } else { s[..s.len().min(7)].to_owned() }
                };
                self.tell(
                    "folder-symbolic",
                    "A submodule points to another commit",
                    &format!(
                        "From {} to {}. Open the submodule on its own to see its changes.",
                        short(&old),
                        short(&new)
                    ),
                );
            }
            Content::Same if mode_changed => {
                let run = new_mode & 0o111 != 0;
                self.tell(
                    "system-run-symbolic",
                    if run {
                        "This file can now be run as a program"
                    } else {
                        "This file can no longer be run as a program"
                    },
                    "Its content is the same.",
                );
            }
            Content::Same if old_mode == 0 => self.tell("text-x-generic-symbolic", "This new file is empty", ""),
            Content::Same => {
                self.tell("object-select-symbolic", "No visible difference", "The content is the same as before.")
            }
        }
        self.view.clear();
    }

    pub fn show_error(&self, path: &RepoPath, e: &perch_core::Error) {
        self.header.set_visible(true);
        self.name.set_text(&path.file_name());
        self.folder.set_text(&path.folder());
        self.counts.set_text("");
        self.shown.replace(Some(path.clone()));
        self.view.clear();
        self.tell("dialog-information-symbolic", "This file cannot be shown", &e.message);
    }

    /// Shows the old and the new picture next to each other.
    pub fn show_images(&self, (old, new): Images) {
        while let Some(c) = self.images.first_child() {
            self.images.remove(&c);
        }
        for (title, t) in [("Before", old), ("After", new)] {
            let Some(t) = t else { continue };
            let b = ui::column(6);
            let head = ui::label(&format!("{title}, {} \u{00d7} {}", t.width(), t.height()), &["caption", "dim-label"]);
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
pub fn images(p: &RepoPath, d: &Diff, read: impl FnOnce() -> perch_core::Result<Pictures>) -> Option<Images> {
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
