//! Small helpers shared by all views.

use adw::prelude::*;
use gtk::{gio, glib, pango};
use perch_core::{Error, Kind, Result};

/// Runs slow work on another thread. The interface never waits for git.
pub async fn blocking<T: Send + 'static>(
    job: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    gio::spawn_blocking(job).await.unwrap_or_else(|_| {
        Err(Error::new(Kind::Io, "Something in Perch went wrong during this action. Your files were not changed after that point."))
    })
}

pub fn spawn(f: impl Future<Output = ()> + 'static) {
    glib::spawn_future_local(f);
}

pub fn label(text: &str, classes: &[&str]) -> gtk::Label {
    gtk::Label::builder()
        .label(text)
        .xalign(0.0)
        .ellipsize(pango::EllipsizeMode::End)
        .css_classes(classes)
        .build()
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

pub fn icon_button(icon: &str, tip: &str) -> gtk::Button {
    let b = gtk::Button::builder()
        .icon_name(icon)
        .tooltip_text(tip)
        .css_classes(["flat"])
        .valign(gtk::Align::Center)
        .build();
    b.update_property(&[gtk::accessible::Property::Label(tip)]);
    b
}

pub fn row(spacing: i32) -> gtk::Box {
    gtk::Box::new(gtk::Orientation::Horizontal, spacing)
}

pub fn column(spacing: i32) -> gtk::Box {
    gtk::Box::new(gtk::Orientation::Vertical, spacing)
}

pub fn count(n: usize, one: &str, many: &str) -> String {
    if n == 1 {
        format!("1 {one}")
    } else {
        format!("{n} {many}")
    }
}

/// "just now", "5 minutes ago", "yesterday", or a date.
pub fn ago(seconds: i64) -> String {
    let now = glib::DateTime::now_utc().map_or(0, |d| d.to_unix());
    ago_at(seconds, now)
}

fn ago_at(then: i64, now: i64) -> String {
    let d = now - then;
    let n = |n: i64, unit: &str| {
        if n == 1 {
            format!("1 {unit} ago")
        } else {
            format!("{n} {unit}s ago")
        }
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

pub fn clock(seconds: i64) -> String {
    let Ok(d) = glib::DateTime::from_unix_local(seconds) else {
        return String::new();
    };
    let today = glib::DateTime::now_local().is_ok_and(|n| n.ymd() == d.ymd());
    let f = if today { "%H:%M" } else { "%-d %b, %H:%M" };
    d.format(f)
        .map_or_else(|_| String::new(), |s| s.to_string())
}

#[cfg(test)]
mod tests {
    #[test]
    fn times_in_words() {
        let t = |d: i64| super::ago_at(1_000_000_000 - d, 1_000_000_000);
        assert_eq!(
            [
                t(-5),
                t(3),
                t(50),
                t(150),
                t(3599),
                t(7300),
                t(90_000),
                t(300_000)
            ],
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
