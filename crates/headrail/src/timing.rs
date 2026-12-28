//! Numbers for `scripts/bench.py`. Silent unless `HEADRAIL_TIMING` is set.

use crate::window::App;
use adw::prelude::*;
use gtk::{gio, glib};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::OnceLock;
use std::time::Instant;

pub fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("HEADRAIL_TIMING").is_some())
}

static START: OnceLock<Instant> = OnceLock::new();

/// Remembers when the program started.
pub fn begin(at: Instant) {
    let _ = START.set(at);
}

/// Like [`after_frame`], from the start of the program, and only once.
pub fn usable(w: &impl IsA<gtk::Widget>) {
    static ONCE: std::sync::Once = std::sync::Once::new();
    if let Some(at) = START.get() {
        ONCE.call_once(|| after_frame(w, "usable", *at));
    }
}

pub fn note(what: &str, since: Instant) {
    if on() {
        eprintln!("timing: {what} {:.1}", since.elapsed().as_secs_f64() * 1000.0);
    }
}

/// Says when the next frame with the current content is on the screen.
pub fn after_frame(w: &impl IsA<gtk::Widget>, what: &'static str, since: Instant) {
    if !on() {
        return;
    }
    let n = Cell::new(0);
    w.add_tick_callback(move |w, _| {
        n.set(n.get() + 1);
        if n.get() < 2 {
            w.queue_draw();
            return glib::ControlFlow::Continue;
        }
        note(what, since);
        glib::ControlFlow::Break
    });
}

/// Measures how long the interface thread works on each frame. The action
/// `win.timing` prints the numbers and starts again.
pub fn watch_frames(app: &Rc<App>) {
    if !on() {
        return;
    }
    let all: Rc<RefCell<Vec<f64>>> = Rc::default();
    let a = all.clone();
    app.window.connect_realize(move |w| {
        let Some(clock) = w.frame_clock() else { return };
        let start = Rc::new(Cell::new(Instant::now()));
        let s = start.clone();
        clock.connect_before_paint(move |_| s.set(Instant::now()));
        let a = a.clone();
        clock.connect_after_paint(move |_| a.borrow_mut().push(start.get().elapsed().as_secs_f64() * 1000.0));
    });
    let act = gio::SimpleAction::new("timing", None);
    act.connect_activate(move |_, _| {
        let mut v = all.take();
        v.sort_by(f64::total_cmp);
        let at = |p: f64| v.get(((v.len() as f64 * p) as usize).min(v.len().saturating_sub(1))).copied().unwrap_or(0.0);
        eprintln!("timing: frames {} {:.2} {:.2} {:.2}", v.len(), at(0.5), at(0.95), at(1.0));
    });
    app.window.add_action(&act);
    // Switches the repo of this window, as the list of repos does.
    let open = gio::SimpleAction::new("timing-open", Some(glib::VariantTy::STRING));
    open.connect_activate(glib::clone!(
        #[weak]
        app,
        move |_, path| {
            if let Some(p) = path.and_then(|p| p.str()) {
                app.open(p.into());
            }
        }
    ));
    app.window.add_action(&open);
}
