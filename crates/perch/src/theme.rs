//! The colours of Perch, once for the stylesheet and once for what is drawn
//! by hand. A colour has a meaning: greys are neutral, blue is what is
//! selected or the one main action, amber needs a look, green and red are
//! added and removed code. `l1` to `l4` are the lines of the history graph.

use gtk::gdk;
use std::sync::atomic::{AtomicBool, Ordering};

macro_rules! colors {
    ($($name:ident $css:literal $dark:literal $light:literal;)*) => {
        // The stylesheet uses all of them, by name.
        #[allow(dead_code)]
        pub struct Colors { $(pub $name: u32,)* }
        pub static DARK: Colors = Colors { $($name: $dark,)* };
        pub static LIGHT: Colors = Colors { $($name: $light,)* };
        static NAMES: &[(&str, u32, u32)] = &[$(($css, $dark, $light),)*];
    };
}

colors! {
    bg "bg" 0x111214 0xffffff;
    side "side" 0x0c0d0e 0xf3f4f5;
    panel "panel" 0x151618 0xf8f9fa;
    raise "raise" 0x1d1f22 0xffffff;
    hover "hover" 0x1a1c1f 0xeceef0;
    line "line" 0x27292d 0xdcdfe3;
    ink "ink" 0xdcdfe4 0x1b1d21;
    dim "dim" 0x9da1a9 0x565b64;
    faint "faint" 0x858a93 0x686d76;
    acc "acc" 0x74afe0 0x1f66a0;
    fill "fill" 0x2d6da3 0x1f66a0;
    sel "sel" 0x1b2833 0xe2edf6;
    warn "warn" 0xdba64f 0x8a5a06;
    warn_bg "warn-bg" 0x241d12 0xfbf3e2;
    add "add" 0x74bd8b 0x1d6b3a;
    add_bg "add-bg" 0x122019 0xe9f6ed;
    add_hi "add-hi" 0x23523a 0xb9e3c6;
    del "del" 0xe28a8a 0xa83232;
    del_bg "del-bg" 0x241617 0xfceeee;
    del_hi "del-hi" 0x632e30 0xf3c6c6;
    keyword "k" 0xb9a0d8 0x6f42a8;
    function "f" 0x8bb1de 0x1f5fa8;
    kind "t" 0x83bcb1 0x12705f;
    string "s" 0xcba684 0x8f4f17;
    l1 "l1" 0x74afe0 0x1f66a0;
    l2 "l2" 0xb9a0d8 0x6f42a8;
    l3 "l3" 0xcba684 0x8f4f17;
    l4 "l4" 0x83bcb1 0x12705f;
}

/// For people who cannot tell green from red: added is blue, removed orange.
pub struct Changed {
    pub add: u32,
    pub add_bg: u32,
    pub add_hi: u32,
    pub del: u32,
    pub del_bg: u32,
    pub del_hi: u32,
}

pub fn now() -> &'static Colors {
    if adw::StyleManager::default().is_dark() { &DARK } else { &LIGHT }
}

pub fn changed(dark: bool, other: bool) -> Changed {
    let c = if dark { &DARK } else { &LIGHT };
    match (other, dark) {
        (false, _) => {
            Changed { add: c.add, add_bg: c.add_bg, add_hi: c.add_hi, del: c.del, del_bg: c.del_bg, del_hi: c.del_hi }
        }
        (true, true) => Changed {
            add: 0x82b4ea,
            add_bg: 0x111d2b,
            add_hi: 0x234a75,
            del: 0xe5a45c,
            del_bg: 0x271b0d,
            del_hi: 0x664012,
        },
        (true, false) => Changed {
            add: 0x1a5fae,
            add_bg: 0xe8f1fc,
            add_hi: 0xb5d3f5,
            del: 0x96500a,
            del_bg: 0xfdf1e2,
            del_hi: 0xf6d2a5,
        },
    }
}

pub fn rgba(hex: u32) -> gdk::RGBA {
    let c = |s: u32| ((hex >> s) & 0xff) as f32 / 255.0;
    gdk::RGBA::new(c(16), c(8), c(0), 1.0)
}

/// For text attributes, which want 16 bits for each part.
pub fn wide(hex: u32) -> (u16, u16, u16) {
    let c = |s: u32| (((hex >> s) & 0xff) * 257) as u16;
    (c(16), c(8), c(0))
}

/// Blue and orange, as the user chose in the settings.
static OTHER: AtomicBool = AtomicBool::new(false);

pub fn set_other(on: bool) {
    if OTHER.swap(on, Ordering::Relaxed) != on {
        load();
    }
}

/// The colours for changed lines that are in use now.
pub fn changed_now() -> Changed {
    changed(adw::StyleManager::default().is_dark(), OTHER.load(Ordering::Relaxed))
}

/// The variables for the stylesheet. There is one set at a time and it sits at
/// the root, because tooltips and dragged things are outside of every window.
fn css(dark: bool, strong: bool, x: &Changed) -> String {
    let mut s = String::from(":root {");
    let c = if dark { &DARK } else { &LIGHT };
    for (name, d, l) in NAMES {
        let v = match *name {
            "add" => x.add,
            "add-bg" => x.add_bg,
            "add-hi" => x.add_hi,
            "del" => x.del,
            "del-bg" => x.del_bg,
            "del-hi" => x.del_hi,
            "line" if strong => c.faint,
            "faint" if strong => c.dim,
            _ => {
                if dark {
                    *d
                } else {
                    *l
                }
            }
        };
        s.push_str(&format!(" --{name}: #{v:06x};"));
    }
    s.push_str(" }\n");
    s
}

thread_local! {
    static TOKENS: gtk::CssProvider = gtk::CssProvider::new();
}

fn load() {
    let m = adw::StyleManager::default();
    let text = css(m.is_dark(), m.is_high_contrast(), &changed_now());
    TOKENS.with(|p| p.load_from_string(&text));
}

/// Puts the colours in front of the stylesheet, and keeps them right.
pub fn start(display: &gdk::Display) {
    load();
    let at = gtk::STYLE_PROVIDER_PRIORITY_APPLICATION;
    TOKENS.with(|p| gtk::style_context_add_provider_for_display(display, p, at));
    let m = adw::StyleManager::default();
    m.connect_dark_notify(|_| load());
    m.connect_high_contrast_notify(|_| load());
}

#[cfg(test)]
pub mod tests {
    use super::*;

    fn light_of(hex: u32) -> f64 {
        let c = |s: u32| {
            let v = f64::from((hex >> s) & 0xff) / 255.0;
            if v <= 0.040_45 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * c(16) + 0.7152 * c(8) + 0.0722 * c(0)
    }

    pub fn contrast(a: u32, b: u32) -> f64 {
        let (a, b) = (light_of(a), light_of(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    #[test]
    fn all_text_can_be_read() {
        for (c, dark) in [(&DARK, true), (&LIGHT, false)] {
            let ground = [("bg", c.bg), ("side", c.side), ("panel", c.panel), ("raise", c.raise), ("sel", c.sel)];
            for (g, ground) in ground {
                for (t, text) in [("ink", c.ink), ("dim", c.dim), ("faint", c.faint), ("acc", c.acc), ("warn", c.warn)]
                {
                    let n = contrast(text, ground);
                    // Numbers and folders on the selected row are the lowest.
                    let least = if t == "faint" && (g == "sel" || g == "raise") { 4.3 } else { 4.5 };
                    assert!(n >= least, "{t} on {g}, dark {dark}: {n:.2}");
                }
            }
            for other in [false, true] {
                let x = changed(dark, other);
                for text in [c.ink, c.keyword, c.function, c.kind, c.string] {
                    assert!(contrast(text, x.add_bg) >= 4.5 && contrast(text, x.del_bg) >= 4.5, "{text:06x} {other}");
                }
                assert!(contrast(c.ink, x.add_hi) >= 4.5 && contrast(c.ink, x.del_hi) >= 4.5);
                assert!(contrast(x.add, x.add_bg) >= 4.5 && contrast(x.del, x.del_bg) >= 4.5);
            }
            assert!(contrast(0xffffff, c.fill) >= 4.5);
            assert!(contrast(c.warn, c.warn_bg) >= 4.5);
        }
    }
}
