//! Editors and terminals on this computer. Always started directly, never
//! through a shell, so a file name cannot turn into a command.

use crate::ui;
use crate::window::App;
use gtk::{gio, glib};
use headrail_core::RepoPath;
use std::ffi::OsString;
use std::path::Path;
use std::rc::Rc;

pub struct Editor {
    pub name: &'static str,
    program: &'static str,
    /// Can open a whole folder.
    folders: bool,
    /// Needs a terminal around it.
    terminal: bool,
}

const fn editor(name: &'static str, program: &'static str, folders: bool, terminal: bool) -> Editor {
    Editor { name, program, folders, terminal }
}

static EDITORS: &[Editor] = &[
    editor("Visual Studio Code", "code", true, false),
    editor("VSCodium", "codium", true, false),
    editor("Cursor", "cursor", true, false),
    editor("Zed", "zeditor", true, false),
    editor("Zed", "zed", true, false),
    editor("Sublime Text", "subl", true, false),
    editor("GNOME Builder", "gnome-builder", true, false),
    editor("IntelliJ IDEA", "idea", true, false),
    editor("Text Editor", "gnome-text-editor", false, false),
    editor("Kate", "kate", true, false),
    editor("Emacs", "emacs", true, false),
    editor("Neovim", "nvim", true, true),
    editor("Vim", "vim", true, true),
    editor("Helix", "hx", true, true),
    editor("Micro", "micro", false, true),
    editor("Nano", "nano", false, true),
];

pub struct Terminal {
    pub name: &'static str,
    program: &'static str,
    /// Stands before a program to run inside.
    run: &'static [&'static str],
}

const fn terminal(name: &'static str, program: &'static str, run: &'static [&'static str]) -> Terminal {
    Terminal { name, program, run }
}

/// All of these start in the folder that they are started from.
static TERMINALS: &[Terminal] = &[
    terminal("System default", "xdg-terminal-exec", &[]),
    terminal("Ghostty", "ghostty", &["-e"]),
    terminal("kitty", "kitty", &[]),
    terminal("Alacritty", "alacritty", &["-e"]),
    terminal("foot", "foot", &[]),
    terminal("WezTerm", "wezterm", &["start", "--"]),
    terminal("Ptyxis", "ptyxis", &["--"]),
    terminal("GNOME Console", "kgx", &["--"]),
    terminal("GNOME Terminal", "gnome-terminal", &["--"]),
    terminal("Konsole", "konsole", &["-e"]),
    terminal("Xfce Terminal", "xfce4-terminal", &["-x"]),
    terminal("xterm", "xterm", &["-e"]),
];

/// A coding agent that runs in a terminal. Headrail starts the plain program and
/// never adds options, so an agent asks for permission as it always does.
pub struct Agent {
    pub name: &'static str,
    pub program: &'static str,
}

pub static AGENTS: &[Agent] = &[
    Agent { name: "Claude Code", program: "claude" },
    Agent { name: "Codex", program: "codex" },
    Agent { name: "Gemini CLI", program: "gemini" },
    Agent { name: "OpenCode", program: "opencode" },
    Agent { name: "Cursor Agent", program: "cursor-agent" },
    Agent { name: "Copilot CLI", program: "copilot" },
    Agent { name: "Aider", program: "aider" },
    Agent { name: "Amp", program: "amp" },
];

pub fn agents() -> Vec<&'static Agent> {
    AGENTS.iter().filter(|a| here(a.program)).collect()
}

fn here(program: &str) -> bool {
    glib::find_program_in_path(program).is_some()
}

pub fn editors() -> Vec<&'static Editor> {
    EDITORS.iter().filter(|e| here(e.program)).collect()
}

pub fn terminals() -> Vec<&'static Terminal> {
    TERMINALS.iter().filter(|t| here(t.program)).collect()
}

fn command(program: &str, before: &[&str], inside: &[OsString]) -> Vec<OsString> {
    let first = std::iter::once(program).chain(before.iter().copied()).map(OsString::from);
    first.chain(inside.iter().cloned()).collect()
}

fn start(words: &[OsString], folder: &Path) -> Result<(), glib::Error> {
    let l = gio::SubprocessLauncher::new(gio::SubprocessFlags::STDIN_INHERIT);
    l.set_cwd(folder);
    let words: Vec<&std::ffi::OsStr> = words.iter().map(OsString::as_os_str).collect();
    l.spawn(&words).map(|_| ())
}

impl Editor {
    fn open(&self, file: &Path, folder: &Path, terminal: Option<&Terminal>) -> Option<Vec<OsString>> {
        let words = command(self.program, &[], &[file.into()]);
        let words = match (self.terminal, terminal) {
            (false, _) => words,
            (true, Some(t)) => command(t.program, t.run, &words),
            (true, None) => return None,
        };
        start(&words, folder).ok().map(|()| words)
    }
}

impl App {
    fn terminal(&self) -> Option<&'static Terminal> {
        let all = terminals();
        let want = self.settings.borrow().terminal.clone();
        all.iter().find(|t| t.program == want).or(all.first()).copied()
    }

    fn editor(&self) -> Option<&'static Editor> {
        let want = self.settings.borrow().editor.clone();
        editors().into_iter().find(|e| e.program == want)
    }

    pub fn open_terminal(self: &Rc<Self>) {
        let Some(s) = self.session() else { return };
        let ok = self.terminal().is_some_and(|t| start(&command(t.program, &[], &[]), s.repo.root()).is_ok());
        if !ok {
            self.toast("Headrail found no terminal that it knows");
        }
    }

    /// Opens a terminal in any folder, with an agent in it if one is given.
    pub fn terminal_at(&self, folder: &Path, agent: Option<&Agent>) -> bool {
        let Some(t) = self.terminal() else { return false };
        let words = match agent {
            Some(a) => command(t.program, t.run, &[a.program.into()]),
            None => command(t.program, &[], &[]),
        };
        start(&words, folder).is_ok()
    }

    /// Opens the whole repo in the chosen editor.
    pub fn open_editor(self: &Rc<Self>) {
        let Some(s) = self.session() else { return };
        let e = self.editor().or_else(|| editors().into_iter().find(|e| e.folders && !e.terminal));
        let root = s.repo.root();
        match e.filter(|e| e.folders) {
            Some(e) if e.open(root, root, self.terminal()).is_some() => {}
            _ => {
                let app = self.clone();
                self.toast_action("Choose an editor that can open folders", "Settings", move || app.run("settings"));
            }
        }
    }

    pub fn open_folder(self: &Rc<Self>) {
        if let Some(s) = self.session() {
            self.launch(s.repo.root(), false);
        }
    }

    /// Opens one file in the chosen editor, or in what the system uses.
    pub fn edit_file(self: &Rc<Self>, p: &RepoPath, root: &Path) {
        let full = p.on_disk(root);
        if self.editor().and_then(|e| e.open(&full, root, self.terminal())).is_none() {
            self.launch(&full, false);
        }
    }

    /// Hands a file to the desktop.
    pub fn launch(self: &Rc<Self>, path: &Path, show_folder: bool) {
        let l = gtk::FileLauncher::new(Some(&gio::File::for_path(path)));
        ui::spawn(glib::clone!(
            #[weak(rename_to = app)]
            self,
            async move {
                let r = if show_folder {
                    l.open_containing_folder_future(Some(&app.window)).await
                } else {
                    l.launch_future(Some(&app.window)).await
                };
                if let Err(e) = r
                    && !e.matches(gtk::DialogError::Dismissed)
                {
                    app.toast("No program is set up to open this");
                }
            }
        ));
    }
}

/// For the settings: names to show and what to remember for each.
pub fn editor_choices() -> (Vec<&'static str>, Vec<&'static str>) {
    let e = editors();
    (
        std::iter::once("System default").chain(e.iter().map(|e| e.name)).collect(),
        std::iter::once("").chain(e.iter().map(|e| e.program)).collect(),
    )
}

pub fn terminal_choices() -> (Vec<&'static str>, Vec<&'static str>) {
    let t = terminals();
    (t.iter().map(|t| t.name).collect(), t.iter().map(|t| t.program).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_name_stays_one_word() {
        let odd = OsString::from("/x/$(touch y); rm -rf ~ .txt");
        let e = command("nvim", &[], std::slice::from_ref(&odd));
        let t = command("gnome-terminal", &["--"], &e);
        assert_eq!(t, [OsString::from("gnome-terminal"), "--".into(), "nvim".into(), odd]);
    }
}
