//! Turns the Markdown of a pull request into text that GTK can show.
//!
//! The result is Pango markup: bold, italic, code, and links to web pages.
//! Pictures become links with their description, because loading them would
//! tell a server who is reading. Everything else that is HTML goes away.

use crate::github::is_web;
use std::collections::HashMap;

/// More than anyone reads in a small window.
const LONGEST: usize = 60_000;

/// How far to look for the end of a link or of bold text. Without a limit, a
/// text full of open brackets would take minutes.
const NEAR: usize = 1_000;

fn near(s: &str) -> &str {
    let mut end = s.len().min(NEAR);
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

pub fn to_markup(text: &str) -> String {
    let mut end = text.len().min(LONGEST);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let cut = end < text.len();
    let text = without_comments(&text[..end].replace("\r\n", "\n").replace('\r', "\n"));
    let refs = references(&text);
    let mut out: Vec<String> = Vec::new();
    let mut fence: Option<String> = None;
    for line in text.lines() {
        let inner = line.trim_start();
        let indent = line.len() - inner.len();
        let mark: String = inner.chars().take_while(|c| matches!(c, '`' | '~')).collect();
        if let Some(open) = &fence {
            if mark.starts_with(open.as_str()) && inner.trim_end() == mark {
                fence = None;
            } else {
                out.push(format!("<tt>{}</tt>", escape(line)));
            }
            continue;
        }
        if mark.len() >= 3 && !inner[mark.len()..].contains('`') {
            fence = Some(mark);
            continue;
        }
        if definition(inner).is_some() {
            continue;
        }
        let pad = " ".repeat(indent.min(12));
        out.push(format!("{}{}", pad, block(inner, &refs)));
    }
    if cut {
        out.push("\u{2026}".into());
    }
    // One empty line is enough to separate things.
    let mut result = String::new();
    let mut empty = 0;
    for l in out {
        empty = if l.trim().is_empty() { empty + 1 } else { 0 };
        if empty < 2 {
            result.push_str(l.trim_end());
            result.push('\n');
        }
    }
    result.trim().to_owned()
}

/// Everything before the text of a line: headings, lists, quotes, tables.
fn block(line: &str, refs: &Refs) -> String {
    let hashes = line.bytes().take_while(|b| *b == b'#').count();
    if (1..=6).contains(&hashes) && line[hashes..].starts_with([' ', '\t']) {
        let text = line[hashes..].trim().trim_end_matches('#').trim_end();
        return format!("<b>{}</b>", inline(text, refs, 0, false));
    }
    let bare: String = line.chars().filter(|c| !c.is_whitespace()).collect();
    if bare.len() >= 3 && ["-", "*", "_"].iter().any(|c| bare.replace(c, "").is_empty()) {
        return "\u{2500}".repeat(12);
    }
    if let Some(rest) = line.strip_prefix('>') {
        return format!("\u{2502} {}", block(rest.trim_start(), refs));
    }
    if let Some(rest) = ["- ", "* ", "+ "].iter().find_map(|m| line.strip_prefix(m)) {
        for (mark, sign) in [("[ ] ", '\u{2610}'), ("[x] ", '\u{2611}'), ("[X] ", '\u{2611}')] {
            if let Some(task) = rest.trim_start().strip_prefix(mark) {
                return format!("{sign} {}", inline(task, refs, 0, false));
            }
        }
        return format!("\u{2022} {}", inline(rest.trim_start(), refs, 0, false));
    }
    if line.len() > 1 && line.starts_with('|') {
        if line.chars().all(|c| matches!(c, '|' | '-' | ':' | ' ' | '\t')) {
            return String::new();
        }
        let cells: Vec<String> =
            line.trim().trim_matches('|').split('|').map(|c| inline(c.trim(), refs, 0, false)).collect();
        return cells.join("  \u{b7}  ");
    }
    inline(line, refs, 0, false)
}

type Refs = HashMap<String, String>;

/// `[name]: address`
fn definition(line: &str) -> Option<(String, String)> {
    let (name, rest) = line.strip_prefix('[')?.split_once("]:")?;
    let to = rest.split_whitespace().next()?.trim_start_matches('<').trim_end_matches('>');
    (!name.is_empty() && !name.contains(['[', ']'])).then(|| (name.to_lowercase(), to.to_owned()))
}

fn references(text: &str) -> Refs {
    text.lines().filter_map(|l| definition(l.trim_start())).collect()
}

fn without_comments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(i) = rest.find("<!--") {
        out.push_str(&rest[..i]);
        rest = rest[i..].find("-->").map_or("", |j| &rest[i + j + 3..]);
    }
    out.push_str(rest);
    out
}

fn escape_char(c: char, out: &mut String) {
    match c {
        '&' => out.push_str("&amp;"),
        '<' => out.push_str("&lt;"),
        '>' => out.push_str("&gt;"),
        '"' => out.push_str("&quot;"),
        '\'' => out.push_str("&#39;"),
        '\t' | '\n' => out.push(c),
        // Not allowed in markup, or able to reorder what is read.
        c if c.is_control()
            || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{fffe}' | '\u{ffff}') =>
        {
            out.push('\u{fffd}');
        }
        c => out.push(c),
    }
}

fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    s.chars().for_each(|c| escape_char(c, &mut out));
    out
}

/// A link that opens in the browser. The address shows when pointing at it.
/// `shown` is markup already.
fn link(to: &str, shown: &str) -> String {
    let to = to.trim();
    if is_web(to) && !shown.trim().is_empty() {
        format!("<a href=\"{0}\" title=\"{0}\">{shown}</a>", escape(to))
    } else {
        shown.to_owned()
    }
}

fn picture(alt: &str, to: &str) -> String {
    let alt = alt.trim();
    let name = if alt.is_empty() { "Picture".to_owned() } else { format!("Picture: {alt}") };
    link(to, &escape(&name))
}

/// The end of a bracket that starts at 0, counting brackets inside it.
fn closing(s: &str, open: char, close: char) -> Option<usize> {
    let mut depth = 0;
    let mut skip = false;
    for (i, c) in s.char_indices() {
        if skip {
            skip = false;
        } else if c == '\\' {
            skip = true;
        } else if c == open {
            depth += 1;
        } else if c == close {
            depth -= 1;
            if depth == 0 {
                return Some(i);
            }
        }
    }
    None
}

/// Reads `[text](address "title")` or `[text][name]`. Returns text, address, length.
fn bracket<'a>(s: &'a str, refs: &Refs) -> Option<(&'a str, String, usize)> {
    let end = closing(s, '[', ']')?;
    let (text, rest) = (&s[1..end], &s[end + 1..]);
    if rest.starts_with('(') {
        let close = closing(rest, '(', ')')?;
        let to = rest[1..close].split_whitespace().next().unwrap_or("");
        let to = to.trim_start_matches('<').trim_end_matches('>').replace('\\', "");
        return Some((text, to, end + 1 + close + 1));
    }
    if rest.starts_with('[') {
        let close = rest.find(']')?;
        let name = if close == 1 { text } else { &rest[1..close] };
        return Some((text, refs.get(&name.to_lowercase())?.clone(), end + 1 + close + 1));
    }
    Some((text, refs.get(&text.to_lowercase())?.clone(), end + 1))
}

/// The value of an attribute in an HTML tag.
fn attribute(tag: &str, name: &str) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    let at = lower.find(&format!(" {name}="))? + name.len() + 2;
    let rest = &tag[at..];
    let v = match rest.chars().next()? {
        q @ ('"' | '\'') => rest[1..].split(q).next()?,
        _ => rest.split([' ', '>']).next()?,
    };
    Some(v.replace("&amp;", "&").replace("&quot;", "\""))
}

fn inline(s: &str, refs: &Refs, depth: u8, in_link: bool) -> String {
    let mut out = String::with_capacity(s.len());
    if depth > 6 {
        return escape(s);
    }
    let mut at = 0;
    let mut before = ' ';
    // Signs that turned out to mean nothing. After many of them this is not
    // Markdown that anybody wrote, so the rest stays as it is.
    let mut useless = 0;
    while let Some(c) = s[at..].chars().next() {
        let rest = near(&s[at..]);
        let used = match c {
            _ if useless > 200 => None,
            '\\' => rest[1..].chars().next().filter(char::is_ascii_punctuation).map(|n| {
                escape_char(n, &mut out);
                2
            }),
            '`' => code(rest).map(|(text, n)| {
                out.push_str(&format!("<tt>{}</tt>", escape(text)));
                n
            }),
            '!' if rest[1..].starts_with('[') => bracket(&rest[1..], refs).map(|(alt, to, n)| {
                out.push_str(&if in_link { escape(alt) } else { picture(alt, &to) });
                n + 1
            }),
            '[' if !in_link => bracket(rest, refs).map(|(text, to, n)| {
                out.push_str(&link(&to, &inline(text, refs, depth + 1, true)));
                n
            }),
            '<' => html(rest, refs, depth, in_link).map(|(text, n)| {
                out.push_str(&text);
                n
            }),
            '&' => entity(rest).map(|(c, n)| {
                escape_char(c, &mut out);
                n
            }),
            'h' if !in_link && !before.is_alphanumeric() => address(rest).map(|a| {
                out.push_str(&link(a, &escape(a)));
                a.len()
            }),
            '*' | '_' | '~' => emphasis(rest, before).map(|(tag, text, n)| {
                out.push_str(&format!("<{tag}>{}</{tag}>", inline(text, refs, depth + 1, in_link)));
                n
            }),
            _ => None,
        };
        let used = used.unwrap_or_else(|| {
            useless += usize::from("`![<*_~".contains(c));
            escape_char(c, &mut out);
            c.len_utf8()
        });
        before = s[..at + used].chars().next_back().unwrap_or(' ');
        at += used;
    }
    out
}

fn code(s: &str) -> Option<(&str, usize)> {
    let ticks = s.bytes().take_while(|b| *b == b'`').count();
    let mut from = ticks;
    while let Some(i) = s[from..].find('`') {
        let start = from + i;
        let n = s[start..].bytes().take_while(|b| *b == b'`').count();
        if n == ticks {
            return Some((s[ticks..start].trim(), start + n));
        }
        from = start + n;
    }
    None
}

/// A web address in the middle of a text, without the dot that ends the sentence.
fn address(s: &str) -> Option<&str> {
    if !s.starts_with("https://") && !s.starts_with("http://") {
        return None;
    }
    let end = s.find(|c: char| c.is_whitespace() || c.is_control() || "<>\"`".contains(c)).unwrap_or(s.len());
    let mut a = &s[..end];
    loop {
        let shorter = a.trim_end_matches(['.', ',', ';', ':', '!', '?', '\'', '*', '_', '~']);
        let shorter = if shorter.ends_with(')') && shorter.matches(')').count() > shorter.matches('(').count() {
            &shorter[..shorter.len() - 1]
        } else {
            shorter
        };
        if shorter.len() == a.len() {
            break;
        }
        a = shorter;
    }
    (a.split_once("://").is_some_and(|(_, h)| !h.is_empty())).then_some(a)
}

fn emphasis(s: &str, before: char) -> Option<(&'static str, &str, usize)> {
    for (mark, tag) in [("**", "b"), ("__", "b"), ("~~", "s"), ("*", "i"), ("_", "i")] {
        let Some(rest) = s.strip_prefix(mark) else { continue };
        // snake_case_names are not italic.
        if mark.starts_with('_') && before.is_alphanumeric() {
            return None;
        }
        if rest.starts_with(char::is_whitespace) || rest.starts_with(&mark[..1]) {
            continue;
        }
        let mut from = 0;
        while let Some(i) = rest[from..].find(mark) {
            let end = from + i;
            let after = rest[end + mark.len()..].chars().next().unwrap_or(' ');
            let fits = end > 0
                && !rest[..end].ends_with(char::is_whitespace)
                && !(mark.starts_with('_') && after.is_alphanumeric())
                && !(mark.len() == 1 && after == mark.chars().next().unwrap_or(' '));
            if fits {
                return Some((tag, &rest[..end], end + 2 * mark.len()));
            }
            from = end + mark.len();
        }
    }
    None
}

/// Tags go away and their text stays. Links and pictures keep their address.
fn html(s: &str, refs: &Refs, depth: u8, in_link: bool) -> Option<(String, usize)> {
    let end = s.find('>')?;
    let tag = &s[..end];
    let body = &tag[1..];
    if body.starts_with("http://") || body.starts_with("https://") {
        return (!body.contains(char::is_whitespace)).then(|| {
            let shown = escape(body);
            (if in_link { shown } else { link(body, &shown) }, end + 1)
        });
    }
    let name: String =
        body.trim_start_matches('/').chars().take_while(char::is_ascii_alphanumeric).collect::<String>().to_lowercase();
    let next = body.trim_start_matches('/')[name.len()..].chars().next();
    if name.is_empty()
        || !name.starts_with(|c: char| c.is_ascii_alphabetic())
        || !matches!(next, None | Some(' ' | '/'))
    {
        return None;
    }
    if name == "img" && !in_link {
        let (alt, to) = (attribute(tag, "alt").unwrap_or_default(), attribute(tag, "src").unwrap_or_default());
        return Some((picture(&alt, &to), end + 1));
    }
    if name == "a" && !body.starts_with('/') && !in_link {
        let close = s[end..].to_ascii_lowercase().find("</a>")?;
        let to = attribute(tag, "href").unwrap_or_default();
        let shown = inline(&s[end + 1..end + close], refs, depth + 1, true);
        return Some((link(&to, &shown), end + close + 4));
    }
    Some((if name == "br" { "\n".into() } else { String::new() }, end + 1))
}

fn entity(s: &str) -> Option<(char, usize)> {
    let end = s.find(';').filter(|e| *e < 10)?;
    let c = match &s[1..end] {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "nbsp" => ' ',
        "apos" => '\'',
        n => char::from_u32(n.strip_prefix('#')?.parse().ok()?)?,
    };
    Some((c, end + 1))
}

#[cfg(test)]
mod tests {
    use super::to_markup as m;

    #[test]
    fn links_are_readable_and_work() {
        assert_eq!(
            m("See [the docs](https://a.example/x?a=1&b=2 \"T\") now."),
            "See <a href=\"https://a.example/x?a=1&amp;b=2\" title=\"https://a.example/x?a=1&amp;b=2\">the docs</a> now."
        );
        assert_eq!(
            m("https://a.example/x_y_z."),
            "<a href=\"https://a.example/x_y_z\" title=\"https://a.example/x_y_z\">https://a.example/x_y_z</a>."
        );
        assert!(m("(see https://en.example/A_(b))").ends_with("A_(b)</a>)"));
        assert!(m("<https://a.example>").starts_with("<a href=\"https://a.example\""));
        assert!(m("[docs][1]\n\n[1]: https://a.example").contains(">docs</a>"));
        assert!(m("<a href='https://a.example'>**x**</a>").contains("\"><b>x</b></a>"));
        // Anything that is not a web page is only text.
        for bad in ["[x](javascript:alert)", "[x](file:///etc/passwd)", "[x](../y)", "<a href=\"ssh://y\">x</a>"] {
            assert_eq!(m(bad), "x", "{bad}");
        }
    }

    #[test]
    fn pictures_are_never_loaded() {
        assert_eq!(
            m("![A cat](https://a.example/c.png)"),
            "<a href=\"https://a.example/c.png\" title=\"https://a.example/c.png\">Picture: A cat</a>"
        );
        assert!(m("<img src=\"https://a.example/c.png\">").contains(">Picture</a>"));
        assert_eq!(
            m("[![build](https://a/b.svg)](https://a.example)"),
            "<a href=\"https://a.example\" title=\"https://a.example\">build</a>"
        );
    }

    #[test]
    fn blocks() {
        assert_eq!(
            m("## What\r\n\r\n\r\n- one\n- [x] two\n  * three\n> q\n***"),
            "<b>What</b>\n\n\u{2022} one\n\u{2611} two\n  \u{2022} three\n\u{2502} q\n\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}"
        );
        assert_eq!(m("```rust\nlet a = b<c>;\n```"), "<tt>let a = b&lt;c&gt;;</tt>");
        assert_eq!(m("| a | b |\n|---|---|\n| 1 | 2 |"), "a  \u{b7}  b\n\n1  \u{b7}  2");
        assert_eq!(m("a<!-- hidden\nnote -->b"), "ab");
        assert_eq!(m("#12 is not a heading"), "#12 is not a heading");
    }

    #[test]
    fn letters_and_code() {
        assert_eq!(m("**bold** and *it* and `a*b*c` ~~no~~"), "<b>bold</b> and <i>it</i> and <tt>a*b*c</tt> <s>no</s>");
        assert_eq!(m("snake_case_name 2 * 3 * 4 \\*x\\*"), "snake_case_name 2 * 3 * 4 *x*");
        assert_eq!(
            m("<details><summary>More</summary>a<br>b</details> 1 < 2 && Vec<T>"),
            "Morea\nb 1 &lt; 2 &amp;&amp; Vec"
        );
        assert_eq!(m("&lt;b&gt; &unknown; \u{1b}[0m"), "&lt;b&gt; &amp;unknown; \u{fffd}[0m");
    }

    /// Bad markup would show nothing at all, so tags must always be closed.
    #[test]
    fn any_text_gives_well_formed_markup() {
        let parts = [
            "*",
            "**",
            "_",
            "`",
            "[",
            "]",
            "(",
            ")",
            "<",
            ">",
            "a",
            " ",
            "\n",
            "https://x.y",
            "![",
            "](",
            "<a href=\"https://z\">",
            "</a>",
            "~~",
            "\\",
            "&",
            "é",
            "\u{0}",
            "|",
            "- ",
        ];
        let mut seed = 7u64;
        for _ in 0..20_000 {
            let mut s = String::new();
            for _ in 0..12 {
                seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                s.push_str(parts[(seed >> 33) as usize % parts.len()]);
            }
            let out = m(&s);
            let mut open = Vec::new();
            for t in out.split('<').skip(1) {
                let t = t.split('>').next().unwrap();
                match t.strip_prefix('/') {
                    Some(name) => assert_eq!(open.pop(), Some(name.to_owned()), "{s:?} -> {out:?}"),
                    None => open.push(t.split(' ').next().unwrap().to_owned()),
                }
            }
            assert!(open.is_empty() && out.matches("<a ").count() == out.matches("</a>").count(), "{s:?} -> {out:?}");
            assert!(!out.contains('\0'));
        }
    }

    #[test]
    fn long_texts_are_cut() {
        assert!(m(&"é".repeat(100_000)).ends_with('\u{2026}'));
        // Many open brackets must not take forever.
        let t = std::time::Instant::now();
        m(&"[".repeat(60_000));
        m(&"*a ".repeat(20_000));
        assert!(t.elapsed().as_secs() < 1, "{:?}", t.elapsed());
    }
}
