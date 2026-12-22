//! Small syntax colouring that works on one line at a time.
//!
//! It knows comments, strings, numbers and keywords. That is enough to read a
//! diff, costs almost no memory, and only runs for lines on the screen.

use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    Comment,
    Text,
    Number,
    Keyword,
    Type,
    Name,
}

/// What a line starts inside of.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum State {
    #[default]
    Code,
    Comment,
    /// A string over several lines, with its closing mark.
    Long(&'static str),
}

#[derive(Debug)]
pub struct Language {
    line: &'static [&'static str],
    block: Option<(&'static str, &'static str)>,
    quotes: &'static [char],
    long: &'static [&'static str],
    words: &'static str,
    /// Words are keywords in any case, as in SQL.
    any_case: bool,
    /// `key:` or `key =` at the start of a line is a name.
    keys: bool,
}

const fn c_like(words: &'static str) -> Language {
    Language {
        line: &["//"],
        block: Some(("/*", "*/")),
        quotes: &['"', '\''],
        long: &[],
        words,
        any_case: false,
        keys: false,
    }
}

static RUST: Language = Language {
    quotes: &['"'],
    ..c_like(
        " as async await break const continue crate dyn else enum extern false fn for if impl in let loop match mod move mut pub ref return self Self static struct super trait true type unsafe use where while ",
    )
};
static JS: Language = Language {
    long: &["`"],
    ..c_like(
        " abstract any as async await boolean break case catch class const continue debugger default delete do else enum export extends false finally for from function get if implements import in instanceof interface let new null number of private protected public readonly return set static string super switch this throw true try type typeof undefined unknown var void while yield ",
    )
};
static GO: Language = Language {
    long: &["`"],
    ..c_like(
        " break case chan const continue default defer else fallthrough false for func go goto if import interface iota map nil package range return select struct switch true type var ",
    )
};
static C: Language = c_like(
    " #define #elif #else #endif #if #ifdef #ifndef #include #pragma alignas auto bool break case catch char class const constexpr continue default delete do double else enum explicit extern false final float for friend goto if inline int long namespace new noexcept nullptr NULL operator override private protected public register return short signed sizeof static struct switch template this throw true try typedef typename union unsigned using virtual void volatile while ",
);
static JAVA: Language = c_like(
    " abstract as assert async await base bool boolean break byte case catch char class companion const continue data decimal def default delegate do double else enum event extends extension false final finally float for foreach fun func get guard if implements import in inner instanceof int interface internal is let long namespace new nil null object open operator out override package private protected public readonly record ref return sealed self set short static string struct super suspend switch synchronized this throw throws trait true try typealias using val var virtual void volatile when where while with yield ",
);
static PHP: Language = Language {
    line: &["//", "#"],
    ..c_like(
        " abstract and array as break case catch class const continue declare default do echo else elseif enum extends false final finally fn for foreach function global if implements include instanceof interface match namespace new null or private protected public readonly require require_once return static switch throw trait true try use var while yield ",
    )
};
static PYTHON: Language = Language {
    line: &["#"],
    block: None,
    quotes: &['"', '\''],
    long: &["\"\"\"", "'''"],
    words: " and as assert async await break case class continue def del elif else except False finally for from global if import in is lambda match None nonlocal not or pass raise return self True try while with yield ",
    any_case: false,
    keys: false,
};
static RUBY: Language = Language {
    line: &["#"],
    long: &[],
    words: " alias and begin break case class def defined? do else elsif end ensure false for if in module next nil not or redo rescue retry return self super then true undef unless until when while yield require attr_accessor attr_reader ",
    ..PYTHON_BASE
};
static SHELL: Language = Language {
    line: &["#"],
    long: &[],
    words: " case do done elif else esac exit export fi for function if in local return set source then unset while FROM RUN COPY ADD CMD ENTRYPOINT ENV ARG WORKDIR EXPOSE USER ",
    ..PYTHON_BASE
};
static LUA: Language = Language {
    line: &["--"],
    long: &[],
    words: " and break do else elseif end false for function goto if in local nil not or repeat return then true until while ",
    ..PYTHON_BASE
};
static SQL: Language = Language {
    line: &["--"],
    block: Some(("/*", "*/")),
    long: &[],
    words: " add all alter and as asc begin between by case cascade check commit constraint create cross default delete desc distinct drop else end exists foreign from full group having if in index inner insert into is join key left like limit not null on or order outer primary references right rollback select set table then transaction union unique update using values view when where with ",
    any_case: true,
    ..PYTHON_BASE
};
static CONFIG: Language = Language {
    line: &["#"],
    long: &["\"\"\""],
    words: " true false yes no on off null ",
    keys: true,
    ..PYTHON_BASE
};
static INI: Language = Language {
    line: &["#", ";"],
    long: &[],
    words: " true false yes no on off ",
    keys: true,
    ..PYTHON_BASE
};
static JSON: Language = Language {
    line: &["//"],
    quotes: &['"'],
    long: &[],
    words: " true false null ",
    ..PYTHON_BASE
};
static CSS: Language = Language {
    line: &[],
    block: Some(("/*", "*/")),
    long: &[],
    words: " @media @import @keyframes @supports @font-face !important auto none inherit initial ",
    keys: true,
    ..PYTHON_BASE
};
static HTML: Language = Language {
    line: &[],
    block: Some(("<!--", "-->")),
    quotes: &['"'],
    long: &[],
    words: "  ",
    ..PYTHON_BASE
};

const PYTHON_BASE: Language = Language {
    line: &[],
    block: None,
    quotes: &['"', '\''],
    long: &[],
    words: "  ",
    any_case: false,
    keys: false,
};

/// Chooses by file name. `None` means plain text.
pub fn language(name: &str) -> Option<&'static Language> {
    let lower = name.to_lowercase();
    let ext = lower.rsplit_once('.').map_or("", |(_, e)| e);
    Some(match ext {
        "rs" => &RUST,
        "js" | "jsx" | "ts" | "tsx" | "mjs" | "cjs" | "vue" | "svelte" => &JS,
        "go" => &GO,
        "c" | "h" | "cc" | "cpp" | "cxx" | "hpp" | "hh" | "ino" | "glsl" | "vala" => &C,
        "java" | "kt" | "kts" | "cs" | "swift" | "scala" | "dart" | "groovy" | "gradle" => &JAVA,
        "php" => &PHP,
        "py" | "pyi" => &PYTHON,
        "rb" | "rake" => &RUBY,
        "sh" | "bash" | "zsh" | "fish" | "ps1" => &SHELL,
        "lua" => &LUA,
        "sql" => &SQL,
        "yml" | "yaml" | "toml" | "nix" => &CONFIG,
        "ini" | "conf" | "cfg" | "desktop" | "properties" | "service" => &INI,
        "json" | "jsonc" | "json5" => &JSON,
        "css" | "scss" | "less" => &CSS,
        "html" | "htm" | "xml" | "svg" | "ui" => &HTML,
        _ => match lower.as_str() {
            "dockerfile" | "makefile" | "pkgbuild" | ".bashrc" | ".zshrc" | ".gitignore" => &SHELL,
            "gemfile" | "rakefile" => &RUBY,
            "cargo.lock" | ".gitconfig" => &CONFIG,
            _ => return None,
        },
    })
}

/// Colours one line and returns what the next line starts inside of.
/// Ranges are byte ranges at character borders, in order.
pub fn line(
    lang: &Language,
    text: &str,
    start: State,
    out: &mut Vec<(Range<usize>, Class)>,
) -> State {
    let mut i = 0;
    let n = text.len();
    let close = |from: usize, end: &str| text[from..].find(end).map(|k| from + k + end.len());
    match start {
        State::Code => {}
        State::Comment => {
            let end = lang.block.map_or("*/", |b| b.1);
            let Some(e) = close(0, end) else {
                out.push((0..n, Class::Comment));
                return State::Comment;
            };
            out.push((0..e, Class::Comment));
            i = e;
        }
        State::Long(end) => {
            let Some(e) = close(0, end) else {
                out.push((0..n, Class::Text));
                return start;
            };
            out.push((0..e, Class::Text));
            i = e;
        }
    }
    if lang.keys && i == 0 {
        let lead = n - text.trim_start_matches([' ', '-', '\t']).len();
        let key = text[lead..]
            .find([':', '=', '{', '#', '"', '\''])
            .map(|k| lead + k);
        if let Some(k) = key.filter(|k| text[*k..].starts_with([':', '='])) {
            let end = lead + text[lead..k].trim_end().len();
            if end > lead {
                out.push((lead..end, Class::Name));
                i = end;
            }
        }
    }
    let word = |c: char| c.is_alphanumeric() || c == '_';
    while i < n {
        let rest = &text[i..];
        let c = rest.chars().next().unwrap_or(' ');
        // "#" and "--" only start a comment after a space in most of these.
        if let Some(m) = lang.line.iter().find(|m| rest.starts_with(**m)) {
            let free = *m == "//"
                || i == 0
                || text[..i].ends_with([' ', '\t', ';', ')', '}', ']', ',', ':']);
            let url = *m == "//" && text[..i].ends_with(':');
            let directive = c == '#' && lang.words.contains(" #if ");
            if free && !url && !directive {
                out.push((i..n, Class::Comment));
                return State::Code;
            }
        }
        if let Some((open, end)) = lang.block
            && rest.starts_with(open)
        {
            match close(i + open.len(), end) {
                Some(e) => {
                    out.push((i..e, Class::Comment));
                    i = e;
                    continue;
                }
                None => {
                    out.push((i..n, Class::Comment));
                    return State::Comment;
                }
            }
        }
        if let Some(q) = lang.long.iter().find(|q| rest.starts_with(**q)) {
            match close(i + q.len(), q) {
                Some(e) => {
                    out.push((i..e, Class::Text));
                    i = e;
                    continue;
                }
                None => {
                    out.push((i..n, Class::Text));
                    return State::Long(q);
                }
            }
        }
        if lang.quotes.contains(&c) {
            let mut skip = false;
            let end = rest[c.len_utf8()..].char_indices().find(|(_, x)| {
                let hit = *x == c && !skip;
                skip = *x == '\\' && !skip;
                hit
            });
            let e = end.map_or(n, |(k, _)| i + c.len_utf8() + k + c.len_utf8());
            out.push((i..e, Class::Text));
            i = e;
            continue;
        }
        if c.is_ascii_digit() {
            let e = rest
                .find(|x: char| !(x.is_ascii_alphanumeric() || x == '.' || x == '_'))
                .map_or(n, |k| i + k);
            out.push((i..e, Class::Number));
            i = e;
            continue;
        }
        if word(c) || matches!(c, '#' | '@' | '!') {
            let e = rest[c.len_utf8()..]
                .find(|x: char| !word(x) && x != '?')
                .map_or(n, |k| i + c.len_utf8() + k);
            let w = &text[i..e];
            let known = |w: &str| lang.words.split(' ').any(|k| !k.is_empty() && k == w);
            if known(w) || (lang.any_case && known(&w.to_lowercase())) {
                out.push((i..e, Class::Keyword));
            } else if w.starts_with('@') || text[e..].starts_with('(') {
                out.push((i..e, Class::Name));
            } else if c.is_uppercase()
                && w.chars().any(char::is_lowercase)
                && lang.words.len() > 100
            {
                out.push((i..e, Class::Type));
            }
            i = e;
            continue;
        }
        i += c.len_utf8();
    }
    State::Code
}

#[cfg(test)]
mod tests {
    use super::*;

    fn show(file: &str, text: &str, start: State) -> (String, State) {
        let mut v = Vec::new();
        let s = line(language(file).unwrap(), text, start, &mut v);
        (
            v.iter()
                .map(|(r, c)| format!("{:?}<{}>", c, &text[r.clone()]))
                .collect::<Vec<_>>()
                .join(" "),
            s,
        )
    }

    #[test]
    fn common_lines() {
        assert_eq!(
            show("a.rs", "let x = \"a\\\"b\"; // hi", State::Code).0,
            "Keyword<let> Text<\"a\\\"b\"> Comment<// hi>"
        );
        assert_eq!(
            show("a.py", "def f(n): return 10 # x", State::Code).0,
            "Keyword<def> Name<f> Keyword<return> Number<10> Comment<# x>"
        );
        assert_eq!(
            show("a.yml", "url: https://x.y/#z", State::Code).0,
            "Name<url>"
        );
        assert_eq!(
            show("a.c", "#include <x.h>", State::Code).0,
            "Keyword<#include>"
        );
        assert_eq!(
            show("q.sql", "SELECT 1", State::Code).0,
            "Keyword<SELECT> Number<1>"
        );
    }

    #[test]
    fn things_over_several_lines() {
        assert_eq!(
            show("a.js", "a /* b", State::Code),
            ("Comment</* b>".into(), State::Comment)
        );
        assert_eq!(
            show("a.js", "c */ 1", State::Comment),
            ("Comment<c */> Number<1>".into(), State::Code)
        );
        assert_eq!(
            show("a.py", "x = \"\"\"doc", State::Code).1,
            State::Long("\"\"\"")
        );
    }

    #[test]
    fn never_splits_a_character() {
        for f in ["a.rs", "a.py", "a.html", "a.yml", "a.sql", "a.js"] {
            for t in [
                "é\"ü",
                "'\\é",
                "«名前»: 'é' # ñ",
                "/*é",
                "`é",
                "0é",
                "@é(",
                "-é: é",
                "\"é\\",
            ] {
                let mut v = Vec::new();
                line(language(f).unwrap(), t, State::Code, &mut v);
                let mut last = 0;
                for (r, _) in v {
                    assert!(
                        t.is_char_boundary(r.start)
                            && t.is_char_boundary(r.end)
                            && r.start >= last
                            && r.end > r.start,
                        "{f} {t}"
                    );
                    last = r.end;
                }
            }
        }
    }
}
