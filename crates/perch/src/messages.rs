//! Short messages at the foot of the window, such as "Changes discarded" with
//! an *Undo* button. The one from libadwaita cannot break into lines, so in a
//! narrow window its text ran over its edge and the button was cut off.

use crate::ui;
use gtk::glib;
use gtk::prelude::*;
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

pub type Then = Box<dyn Fn()>;

pub struct Messages {
    pub root: gtk::Overlay,
    shown: gtk::Revealer,
    line: gtk::Box,
    text: gtk::Label,
    button: gtk::Button,
    then: RefCell<Option<Then>>,
    timer: RefCell<Option<glib::SourceId>>,
}

impl Messages {
    pub fn around(child: &impl IsA<gtk::Widget>) -> Rc<Self> {
        let text = ui::text("", &["heading"]);
        text.set_hexpand(true);
        let button = gtk::Button::builder().css_classes(["perch-message-button"]).halign(gtk::Align::End).build();
        let close = ui::icon_button("window-close-symbolic", "Close this message");
        close.set_valign(gtk::Align::Start);
        let line = ui::row(12);
        line.set_hexpand(true);
        line.append(&text);
        line.append(&button);
        let all = ui::row(6);
        all.add_css_class("perch-message");
        all.append(&line);
        all.append(&close);
        let shown = gtk::Revealer::builder()
            .child(&all)
            .transition_type(gtk::RevealerTransitionType::Crossfade)
            .halign(gtk::Align::Center)
            .valign(gtk::Align::End)
            .visible(false)
            .build();
        let root = gtk::Overlay::builder().child(child).build();
        root.add_overlay(&shown);
        let m = Rc::new(Self { root, shown, line, text, button, then: RefCell::default(), timer: RefCell::default() });
        m.shown.connect_child_revealed_notify(|r| {
            if !r.reveals_child() {
                r.set_visible(false);
            }
        });
        close.connect_clicked(glib::clone!(
            #[weak]
            m,
            move |_| m.hide()
        ));
        m.button.connect_clicked(glib::clone!(
            #[weak]
            m,
            move |_| {
                // Only once, also when it is clicked again while it fades away.
                let then = m.then.take();
                m.hide();
                if let Some(then) = then {
                    then();
                }
            }
        ));
        // It stays while the pointer is on it.
        let pointer = gtk::EventControllerMotion::new();
        pointer.connect_enter(glib::clone!(
            #[weak]
            m,
            move |_, _, _| m.stop_timer()
        ));
        pointer.connect_leave(glib::clone!(
            #[weak]
            m,
            move |_| m.start_timer(4)
        ));
        m.shown.add_controller(pointer);
        m
    }

    /// Puts the button below the text.
    pub fn make_narrow(&self, b: &adw::Breakpoint) {
        b.add_setter(&self.line, "orientation", Some(&gtk::Orientation::Vertical.to_value()));
        b.add_setter(&self.line, "spacing", Some(&4.to_value()));
    }

    pub fn show(self: &Rc<Self>, text: &str, button: Option<(&str, Then)>) {
        self.text.set_text(text);
        self.button.set_visible(button.is_some());
        let seconds = if button.is_some() { 12 } else { 4 };
        if let Some((label, _)) = &button {
            self.button.set_label(label);
        }
        self.then.replace(button.map(|(_, then)| then));
        self.shown.set_visible(true);
        self.shown.set_reveal_child(true);
        self.shown.announce(text, gtk::AccessibleAnnouncementPriority::Medium);
        self.start_timer(seconds);
    }

    pub fn hide(&self) {
        self.stop_timer();
        self.then.take();
        self.shown.set_reveal_child(false);
        if !self.shown.is_child_revealed() {
            self.shown.set_visible(false);
        }
    }

    fn start_timer(self: &Rc<Self>, seconds: u64) {
        self.stop_timer();
        if !self.shown.reveals_child() {
            return;
        }
        let id = glib::timeout_add_local_once(
            Duration::from_secs(seconds),
            glib::clone!(
                #[weak(rename_to = m)]
                self,
                move || {
                    m.timer.take();
                    m.hide();
                }
            ),
        );
        self.timer.replace(Some(id));
    }

    fn stop_timer(&self) {
        if let Some(id) = self.timer.take() {
            id.remove();
        }
    }
}
