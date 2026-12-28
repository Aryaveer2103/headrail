//! Short messages in a corner of the window, such as "Changes discarded" with
//! an *Undo* button. The one from libadwaita cannot break into lines, so in a
//! narrow window its text ran over its edge and the button was cut off.

use crate::ui;
use gtk::glib;
use gtk::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

pub type Then = Box<dyn Fn()>;

/// How long the button of a message does nothing when the message is the answer
/// to the button before it. The second click of a double click on *Undo* would
/// hit the next *Undo*, and what came back would be gone again.
const STILL: Duration = Duration::from_millis(700);

pub struct Messages {
    pub root: gtk::Box,
    over: gtk::Overlay,
    shown: gtk::Revealer,
    text: gtk::Label,
    button: gtk::Button,
    then: RefCell<Option<Then>>,
    timer: RefCell<Option<glib::SourceId>>,
    pressed: Cell<Option<Instant>>,
    still_until: Cell<Option<Instant>>,
}

impl Messages {
    pub fn around(child: &impl IsA<gtk::Widget>) -> Rc<Self> {
        let text = ui::text("", &[]);
        text.set_hexpand(true);
        text.set_max_width_chars(60);
        let button = gtk::Button::builder().valign(gtk::Align::Center).build();
        let close = gtk::Button::builder()
            .icon_name("window-close-symbolic")
            .tooltip_text("Close this message")
            .css_classes(["sq"])
            .valign(gtk::Align::Center)
            .build();
        ui::name(&close, "Close this message");
        let line = ui::row(10);
        line.set_hexpand(true);
        line.append(&text);
        line.append(&button);
        let all = ui::row(4);
        all.add_css_class("headrail-message");
        all.append(&line);
        all.append(&close);
        let shown = gtk::Revealer::builder()
            .child(&all)
            .transition_type(gtk::RevealerTransitionType::Crossfade)
            .transition_duration(120)
            .halign(gtk::Align::End)
            .valign(gtk::Align::End)
            .visible(false)
            .build();
        let over = gtk::Overlay::builder().child(child).vexpand(true).hexpand(true).build();
        over.add_overlay(&shown);
        let root = ui::column(0);
        root.append(&over);
        let m = Rc::new(Self {
            root,
            over,
            shown,
            text,
            button,
            then: RefCell::default(),
            timer: RefCell::default(),
            pressed: Cell::default(),
            still_until: Cell::default(),
        });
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
                // Asked here and not with `can-target`: GTK 4.18 and 4.22 still give
                // a click to a button that the pointer was already on.
                if m.still_until.get().is_some_and(|t| Instant::now() < t) {
                    return;
                }
                // Only once, also when it is clicked again while it fades away.
                let then = m.then.take();
                m.pressed.set(Some(Instant::now()));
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

    /// In a narrow window every corner has buttons that a message would cover,
    /// so there it gets a line of its own at the foot.
    pub fn set_narrow(&self, narrow: bool) {
        let below = self.shown.parent().is_some_and(|p| p == self.root);
        if narrow == below {
            return;
        }
        if narrow {
            self.over.remove_overlay(&self.shown);
            self.root.append(&self.shown);
            self.shown.set_halign(gtk::Align::Fill);
        } else {
            self.root.remove(&self.shown);
            self.over.add_overlay(&self.shown);
            self.shown.set_halign(gtk::Align::End);
        }
    }

    pub fn show(self: &Rc<Self>, text: &str, button: Option<(&str, Then)>) {
        self.text.set_text(text);
        self.button.set_visible(button.is_some());
        let seconds = if button.is_some() { 12 } else { 4 };
        if let Some((label, _)) = &button {
            self.button.set_label(label);
        }
        self.then.replace(button.map(|(_, then)| then));
        let answer = self.pressed.take().is_some_and(|at| at.elapsed() < Duration::from_secs(5));
        self.still_until.set(answer.then(|| Instant::now() + STILL));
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
