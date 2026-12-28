//! Checkpoints that are saved by themselves when a coding agent starts, and
//! the entry in the agent's own settings that asks for them.
//!
//! The agent hands the user's prompt to every program it starts this way.
//! Nothing here ever looks at it.

use crate::error::{Error, Kind, Result};
use crate::git::Cancel;
use crate::repo::Repo;
use crate::snapshot::{About, IdCache, Point, PointKind};
use serde_json::Value;
use std::fs;
use std::io::{ErrorKind, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

/// So many automatic checkpoints are kept in each repo.
pub const KEEP: usize = 50;

/// A longer name is not a name.
const LONGEST_NAME: usize = 40;

/// The name of an agent as people know it, safe to show in one line.
pub fn agent_name(given: &str) -> String {
    match given.trim().to_lowercase().as_str() {
        "claude" | "claude-code" => return "Claude Code".into(),
        "codex" => return "Codex".into(),
        _ => {}
    }
    let clean: String = given.chars().filter(|c| !c.is_control()).take(LONGEST_NAME).collect();
    match clean.trim() {
        "" => "an agent".into(),
        n => n.to_owned(),
    }
}

impl Repo {
    /// Saves a checkpoint before an agent starts, unless the newest one has
    /// the same files already. Old automatic ones go away, but never the one
    /// in `in_use`, and never one that the user made.
    pub fn automatic_checkpoint(
        &self,
        agent: &str,
        in_use: Option<&str>,
        cache: &IdCache,
        cancel: &Cancel,
    ) -> Result<Option<Point>> {
        let scan = self.scan(cache, &[], cancel)?;
        let points = self.points()?;
        if let Some(last) = points.iter().find(|p| p.meta.kind == PointKind::Checkpoint)
            && self.entries_of(&last.tree)? == scan.entries
        {
            return Ok(None);
        }
        let name = agent_name(agent);
        let point = self.store(
            PointKind::Checkpoint,
            &format!("Before {name}"),
            About { agent: Some(name), ..About::default() },
            &scan,
            cancel,
        )?;
        let automatic = points.iter().filter(|p| p.is_automatic());
        for old in automatic.skip(KEEP - 1).filter(|p| Some(p.reference.as_str()) != in_use) {
            let _ = self.delete_point(old);
        }
        Ok(Some(point))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Agent {
    Claude,
    Codex,
}

/// One file before and after a change, to show it and then to do exactly that.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Edit {
    /// As the user knows it.
    pub file: PathBuf,
    /// Where it really is, if `file` is a link.
    target: PathBuf,
    pub before: Option<String>,
    /// `None` deletes the file, because nothing is left in it.
    pub after: Option<String>,
}

impl Agent {
    pub const ALL: [Self; 2] = [Self::Claude, Self::Codex];

    pub fn id(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
        }
    }

    pub fn name(self) -> String {
        agent_name(self.id())
    }

    /// What the agent runs before each prompt. Whatever happens, it prints
    /// nothing and succeeds, also when Headrail is not installed any more.
    pub fn command(self, headrail: &Path) -> Result<String> {
        let Some(p) = headrail.to_str().filter(|p| !p.contains(char::is_control)) else {
            return Err(Error::unsupported("The folder of Headrail has a name that cannot be written into settings."));
        };
        let chosen = if self == Self::Codex { " --only-chosen" } else { "" };
        let quoted = p.replace('\'', "'\\''");
        Ok(format!("'{quoted}' checkpoint --agent {}{chosen} >/dev/null 2>&1 || true", self.id()))
    }

    /// Whatever the program is called: also an entry from when this was Perch.
    fn is_ours(self, command: &str) -> bool {
        command.contains(&format!("' checkpoint --agent {}", self.id()))
    }

    /// The settings file. The one of Claude Code belongs to this folder and is
    /// not shared through git. Codex only has a shared one for each project,
    /// so there Headrail uses the user's own file for all projects.
    pub fn file(self, repo: &Repo, home: &Path, codex_home: Option<&Path>) -> PathBuf {
        match self {
            Self::Claude => repo.root().join(CLAUDE_FILE),
            Self::Codex => codex_home.map_or_else(|| home.join(".codex"), Path::to_owned).join("hooks.json"),
        }
    }

    /// The command that is in the file now, if Headrail put one there.
    pub fn installed(self, file: &Path) -> Option<String> {
        let v: Value = serde_json::from_str(&fs::read_to_string(file).ok()?).ok()?;
        let groups = v.get("hooks")?.get(EVENT)?.as_array()?;
        let mut all = groups.iter().filter_map(|g| g.get("hooks")?.as_array()).flatten();
        all.find_map(|h| h.get("command")?.as_str().filter(|c| self.is_ours(c)).map(str::to_owned))
    }

    /// Whether the entry starts a program that is gone or has the old name
    /// "perch-git". Then a new one is needed, or there will be no checkpoints.
    pub fn is_out_of_date(self, file: &Path) -> bool {
        self.installed(file)
            .as_deref()
            .and_then(program_in)
            .is_some_and(|p| !p.is_file() || p.file_name().is_some_and(|n| n == "perch-git" || n == "perch"))
    }

    /// The change that turns it on. Everything else in the file stays.
    pub fn turn_on(self, file: &Path, headrail: &Path) -> Result<Edit> {
        let command = self.command(headrail)?;
        let (target, before) = read(file)?;
        let old = before.clone().filter(|t| !t.trim().is_empty()).unwrap_or_else(|| "{}\n".into());
        if without(&old, file, |c| c == command)? != old
            && without(&old, file, |c| self.is_ours(c) && c != command)? == old
        {
            // It is there already.
            return Ok(Edit { file: file.to_owned(), target, after: before.clone(), before });
        }
        let text = without(&old, file, |c| self.is_ours(c))?;
        let after = with(&text, file, &command)?;
        Ok(Edit { file: file.to_owned(), target, before, after: Some(after) })
    }

    /// The change that takes it out again. `None` if there is nothing of ours.
    pub fn turn_off(self, file: &Path) -> Result<Option<Edit>> {
        let (target, before) = read(file)?;
        let Some(old) = before.clone().filter(|t| !t.trim().is_empty()) else { return Ok(None) };
        let text = without(&old, file, |c| self.is_ours(c))?;
        if text == old {
            return Ok(None);
        }
        let after = (parse(&text, file)? != Value::Object(serde_json::Map::new())).then_some(text);
        Ok(Some(Edit { file: file.to_owned(), target, before, after }))
    }
}

/// The program in a command that `Agent::command` wrote.
fn program_in(command: &str) -> Option<PathBuf> {
    let end = command.rfind("' checkpoint --agent ")?;
    let start = command.find('\'')? + 1;
    Some(command.get(start..end)?.replace("'\\''", "'").into())
}

const EVENT: &str = "UserPromptSubmit";
const CLAUDE_FILE: &str = ".claude/settings.local.json";

/// Whether git would list Claude Code's own file as a new one.
pub fn claude_file_shows_in_git(repo: &Repo) -> Result<bool> {
    let folder = repo.root().join(".claude");
    for p in [&folder, &repo.root().join(CLAUDE_FILE)] {
        // A repo must not make us write somewhere else.
        if fs::symlink_metadata(p).is_ok_and(|m| m.is_symlink()) {
            return Err(Error::unsupported(format!(
                "\u{201c}{}\u{201d} is a link to another place, so Headrail does not change it.",
                p.display()
            )));
        }
    }
    if !repo.git().quiet(["ls-files", "-z", "--", CLAUDE_FILE]).checked()?.stdout.is_empty() {
        return Err(Error::unsupported(format!(
            "In this repo \u{201c}{CLAUDE_FILE}\u{201d} is shared through git. Headrail does not change it, because everyone else would get the change too."
        )));
    }
    let r = repo.git().quiet(["check-ignore", "-q", "--", CLAUDE_FILE]).without_literal_paths().output()?;
    Ok(!r.ok())
}

/// Adds Claude Code's own file to `.gitignore`.
pub fn ignore_claude_file(repo: &Repo) -> Result<Edit> {
    let file = repo.root().join(".gitignore");
    if fs::symlink_metadata(&file).is_ok_and(|m| !m.is_file()) {
        return Err(Error::unsupported("The file .gitignore is a link, so Headrail does not change it."));
    }
    let (target, before) = read(&file)?;
    let mut text = before.clone().unwrap_or_default();
    let end = if text.contains("\r\n") { "\r\n" } else { "\n" };
    if !text.is_empty() && !text.ends_with('\n') {
        text.push_str(end);
    }
    text.push_str(&format!("/{CLAUDE_FILE}{end}"));
    Ok(Edit { file, target, before, after: Some(text) })
}

impl Edit {
    /// Writes the change, if the file is still as it was shown to the user.
    /// The old version is kept in `backups`. Returns where.
    pub fn apply(&self, backups: &Path) -> Result<Option<PathBuf>> {
        let say = |what: &str| format!("\u{201c}{}\u{201d} {what}", self.file.display());
        if read(&self.file)? != (self.target.clone(), self.before.clone()) {
            return Err(Error::new(
                Kind::ChangedMeanwhile,
                say("changed since Headrail showed it to you, so nothing was written. Please try again."),
            ));
        }
        let mode = fs::metadata(&self.target).map_or(0o600, |m| m.mode() & 0o777);
        let backup = match &self.before {
            Some(text) => {
                Some(keep(backups, &self.file, text).map_err(|e| Error::io(&say("could not be backed up"), &e))?)
            }
            None => None,
        };
        let wrap = |e| Error::io(&say("could not be written"), &e);
        let folder = self.target.parent().unwrap_or(Path::new("/"));
        let Some(after) = &self.after else {
            fs::remove_file(&self.target).map_err(wrap)?;
            // Only works if it is empty.
            let _ = fs::remove_dir(folder);
            return Ok(backup);
        };
        fs::create_dir_all(folder).map_err(wrap)?;
        let mut new = tempfile::Builder::new().prefix(".headrail-").tempfile_in(folder).map_err(wrap)?;
        new.write_all(after.as_bytes()).map_err(wrap)?;
        new.as_file().set_permissions(std::os::unix::fs::PermissionsExt::from_mode(mode)).map_err(wrap)?;
        new.as_file().sync_all().map_err(wrap)?;
        new.persist(&self.target).map_err(|e| wrap(e.error))?;
        Ok(backup)
    }
}

/// Settings can hold secrets, so only the user may read the copy.
fn keep(backups: &Path, file: &Path, text: &str) -> std::io::Result<PathBuf> {
    fs::create_dir_all(backups)?;
    let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis());
    let name = file.file_name().unwrap_or_default().to_string_lossy();
    let mut n = 0;
    loop {
        let to = backups.join(format!("{ms}-{n}-{}", name.trim_start_matches('.')));
        match fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&to) {
            Ok(mut f) => {
                f.write_all(text.as_bytes())?;
                f.sync_all()?;
                return Ok(to);
            }
            Err(e) if e.kind() == ErrorKind::AlreadyExists => n += 1,
            Err(e) => return Err(e),
        }
    }
}

/// The real place of a file and what is in it.
fn read(file: &Path) -> Result<(PathBuf, Option<String>)> {
    let target = match file.canonicalize() {
        Ok(t) => t,
        Err(e) if e.kind() == ErrorKind::NotFound && fs::symlink_metadata(file).is_err() => {
            return Ok((file.to_owned(), None));
        }
        Err(e) => return Err(Error::io(&format!("\u{201c}{}\u{201d} could not be read", file.display()), &e)),
    };
    if !target.is_file() {
        return Err(strange(file));
    }
    let data = fs::read(&target)
        .map_err(|e| Error::io(&format!("\u{201c}{}\u{201d} could not be read", file.display()), &e))?;
    String::from_utf8(data).map(|t| (target, Some(t))).map_err(|_| strange(file))
}

fn strange(file: &Path) -> Error {
    Error::unsupported(format!(
        "\u{201c}{}\u{201d} has a form that Headrail does not understand, so Headrail changed nothing.",
        file.display()
    ))
}

fn parse(text: &str, file: &Path) -> Result<Value> {
    serde_json::from_str(text).map_err(|e| strange(file).with_details(e.to_string()))
}

// ------------------------------------------------------- editing JSON as text
//
// Reading the file and writing it again would lose the user's own layout. So
// only the text of our entry is put in or taken out. Reading the result must
// give exactly the expected values, or else nothing is changed.

/// Where the parts of an object or a list are in the text.
struct Parts {
    /// (key, start of the item, start of its value, end)
    items: Vec<(String, usize, usize, usize)>,
    open: usize,
    close: usize,
}

fn blank(b: &[u8], mut i: usize) -> usize {
    while b.get(i).is_some_and(u8::is_ascii_whitespace) {
        i += 1;
    }
    i
}

fn end_of_string(b: &[u8], mut i: usize) -> usize {
    i += 1;
    while i < b.len() && b[i] != b'"' {
        i += if b[i] == b'\\' { 2 } else { 1 };
    }
    i + 1
}

/// The text is valid JSON; `parse` made sure of that.
fn end_of_value(b: &[u8], mut i: usize) -> usize {
    match b.get(i) {
        Some(b'"') => end_of_string(b, i),
        Some(b'{' | b'[') => {
            let mut depth = 0;
            while i < b.len() {
                match b[i] {
                    b'"' => {
                        i = end_of_string(b, i);
                        continue;
                    }
                    b'{' | b'[' => depth += 1,
                    b'}' | b']' => depth -= 1,
                    _ => {}
                }
                i += 1;
                if depth == 0 {
                    break;
                }
            }
            i
        }
        _ => {
            while b.get(i).is_some_and(|c| !c.is_ascii_whitespace() && !b",]}".contains(c)) {
                i += 1;
            }
            i
        }
    }
}

fn parts(text: &str, open: usize) -> Parts {
    let b = text.as_bytes();
    let object = b[open] == b'{';
    let mut items = Vec::new();
    let mut i = blank(b, open + 1);
    while i < b.len() && !matches!(b[i], b'}' | b']') {
        let start = i;
        let mut key = String::new();
        if object {
            let e = end_of_string(b, i);
            key = serde_json::from_str(&text[i..e]).unwrap_or_default();
            i = blank(b, blank(b, e) + 1);
        }
        let end = end_of_value(b, i);
        items.push((key, start, i, end));
        i = blank(b, end);
        if b.get(i) == Some(&b',') {
            i = blank(b, i + 1);
        }
    }
    Parts { items, open, close: i }
}

/// The spaces at the start of the line that holds `at`.
fn indent(text: &str, at: usize) -> &str {
    let line = &text[text[..at].rfind('\n').map_or(0, |n| n + 1)..];
    &line[..line.len() - line.trim_start_matches([' ', '\t']).len()]
}

/// Puts an item at the end of the object or list that starts at `open`.
fn insert(text: &str, open: usize, unit: &str, item: impl Fn(&str) -> String) -> String {
    let p = parts(text, open);
    let nl = if text.contains("\r\n") { "\r\n" } else { "\n" };
    if let Some((_, start, _, end)) = p.items.last() {
        let own_line = text[..*start].rfind('\n').is_some_and(|n| text[n..*start].trim().is_empty());
        let deep = indent(text, *start).to_owned();
        let gap = if own_line { format!(",{nl}{deep}") } else { ", ".into() };
        return format!("{}{gap}{}{}", &text[..*end], item(&deep).replace('\n', nl), &text[*end..]);
    }
    let outer = indent(text, p.open).to_owned();
    let deep = format!("{outer}{unit}");
    format!("{}{nl}{deep}{}{nl}{outer}{}", &text[..=p.open], item(&deep).replace('\n', nl), &text[p.close..])
}

fn cut(text: &str, p: &Parts, i: usize) -> String {
    let (_, start, _, end) = &p.items[i];
    let (from, to) = match (i.checked_sub(1), p.items.get(i + 1)) {
        (Some(before), _) => (p.items[before].3, *end),
        (None, Some(next)) => (*start, next.1),
        (None, None) => (p.open + 1, p.close),
    };
    format!("{}{}", &text[..from], &text[to..])
}

fn find(p: &Parts, key: &str) -> Option<usize> {
    p.items.iter().position(|i| i.0 == key)
}

/// `{"hooks": {"UserPromptSubmit": [{"hooks": [ours]}]}}`
fn with(text: &str, file: &Path, command: &str) -> Result<String> {
    let mut want = parse(text, file)?;
    let entry = serde_json::json!({ "hooks": [{ "type": "command", "command": command, "timeout": 15 }] });
    want.as_object_mut()
        .and_then(|o| o.entry("hooks").or_insert_with(|| serde_json::json!({})).as_object_mut())
        .and_then(|h| h.entry(EVENT).or_insert_with(|| serde_json::json!([])).as_array_mut())
        .ok_or_else(|| strange(file))?
        .push(entry);

    let root = blank(text.as_bytes(), 0);
    let top = parts(text, root);
    let unit = top.items.first().map(|i| indent(text, i.1)).filter(|u| !u.is_empty()).unwrap_or("  ").to_owned();
    let quoted = Value::from(command).to_string();
    // The lines of our entry, below a line that starts with `at`.
    let group = |at: &str| {
        let u = &unit;
        format!(
            "{{\n{at}{u}\"hooks\": [\n{at}{u}{u}{{\n{at}{u}{u}{u}\"type\": \"command\",\n{at}{u}{u}{u}\"command\": {quoted},\n{at}{u}{u}{u}\"timeout\": 15\n{at}{u}{u}}}\n{at}{u}]\n{at}}}"
        )
    };
    let event = |at: &str| format!("\"{EVENT}\": [\n{at}{unit}{}\n{at}]", group(&format!("{at}{unit}")));
    let new = match find(&top, "hooks") {
        None => insert(text, root, &unit, |at| {
            format!("\"hooks\": {{\n{at}{unit}{}\n{at}}}", event(&format!("{at}{unit}")))
        }),
        Some(h) => {
            let hooks = parts(text, top.items[h].2);
            match find(&hooks, EVENT) {
                None => insert(text, hooks.open, &unit, event),
                Some(e) => insert(text, hooks.items[e].2, &unit, group),
            }
        }
    };
    if parse(&new, file)? == want { Ok(new) } else { Err(strange(file)) }
}

/// Takes out all commands for which `ours` is true, and what is empty then.
fn without(text: &str, file: &Path, ours: impl Fn(&str) -> bool) -> Result<String> {
    let mut text = text.to_owned();
    loop {
        let v = parse(&text, file)?;
        let place = v.get("hooks").and_then(|h| h.get(EVENT)).and_then(Value::as_array).and_then(|groups| {
            groups.iter().enumerate().find_map(|(g, group)| {
                let list = group.get("hooks")?.as_array()?;
                let at = list.iter().position(|h| h.get("command").and_then(Value::as_str).is_some_and(&ours))?;
                Some((g, at))
            })
        });
        let Some((g, h)) = place else { return Ok(text) };
        let mut want = v.clone();
        let hooks = want["hooks"].as_object_mut().ok_or_else(|| strange(file))?;
        let groups = hooks[EVENT].as_array_mut().ok_or_else(|| strange(file))?;
        let list = groups[g]["hooks"].as_array_mut().ok_or_else(|| strange(file))?;
        list.remove(h);

        let (list_empty, mut groups_empty, mut hooks_empty) = (list.is_empty(), false, false);
        if list_empty {
            groups.remove(g);
            groups_empty = groups.is_empty();
        }
        if groups_empty {
            hooks.remove(EVENT);
            hooks_empty = hooks.is_empty();
        }
        if hooks_empty {
            want.as_object_mut().ok_or_else(|| strange(file))?.remove("hooks");
        }

        let need = |o: Option<usize>| o.ok_or_else(|| strange(file));
        let top = parts(&text, blank(text.as_bytes(), 0));
        let top_at = need(find(&top, "hooks"))?;
        let events = parts(&text, top.items[top_at].2);
        let event_at = need(find(&events, EVENT))?;
        let group = parts(&text, events.items[event_at].2);
        let inner = parts(&text, group.items.get(g).ok_or_else(|| strange(file))?.2);
        let inner_at = need(find(&inner, "hooks"))?;
        let commands = parts(&text, inner.items[inner_at].2);
        let new = if hooks_empty {
            cut(&text, &top, top_at)
        } else if groups_empty {
            cut(&text, &events, event_at)
        } else if list_empty {
            cut(&text, &group, g)
        } else {
            cut(&text, &commands, h)
        };
        if parse(&new, file)? != want {
            return Err(strange(file));
        }
        text = new;
    }
}
