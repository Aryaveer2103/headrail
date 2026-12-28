//! "Save a checkpoint whenever my agent starts": shows the exact change to the
//! agent's settings and writes it only after a yes.

use crate::command;
use crate::dialogs::{self, Form, short};
use crate::settings::state_dir;
use crate::ui;
use crate::window::App;
use adw::prelude::*;
use gtk::glib;
use headrail_core::agents::{self, Agent, Edit};
use headrail_core::{Error, Repo, Result};
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// The program that agents should start.
fn own_path() -> Result<PathBuf> {
    if Path::new("/.flatpak-info").exists() {
        return Err(Error::unsupported(
            "Headrail runs inside Flatpak, and an agent outside of it cannot start Headrail quickly enough. Use a normal package for this.",
        ));
    }
    // The program of an AppImage has a new path at each start.
    if let Some(p) = std::env::var_os("APPIMAGE") {
        return Ok(p.into());
    }
    let p = std::env::current_exe().map_err(|e| Error::io("Headrail could not find its own program", &e))?;
    // After an update while Headrail is open.
    let text = p.to_string_lossy();
    Ok(text.strip_suffix(" (deleted)").map_or(p.clone(), PathBuf::from))
}

fn codex_home() -> Option<PathBuf> {
    std::env::var_os("CODEX_HOME").filter(|v| !v.is_empty()).map(PathBuf::from)
}

fn file_of(a: Agent, repo: &Repo) -> PathBuf {
    a.file(repo, &glib::home_dir(), codex_home().as_deref())
}

fn is_here(a: Agent) -> bool {
    let folder = match a {
        Agent::Claude => glib::home_dir().join(".claude"),
        Agent::Codex => codex_home().unwrap_or_else(|| glib::home_dir().join(".codex")),
    };
    folder.is_dir() || glib::find_program_in_path(a.id()).is_some()
}

/// What pressing the button would do.
#[derive(Default)]
struct Plan {
    edits: Vec<Edit>,
    codex: bool,
    /// Codex has to be told that the new entry is fine.
    trust: bool,
}

impl App {
    fn agent_is_on(&self, a: Agent, repo: &Repo) -> bool {
        a.installed(&file_of(a, repo)).is_some()
            && (a == Agent::Claude || self.settings.borrow().agent_checkpoints.contains(repo.common_dir()))
    }

    fn plan(&self, repo: &Repo, claude: bool, codex: bool, ignore: bool) -> Result<Plan> {
        let mut plan = Plan { codex, ..Plan::default() };
        let file = file_of(Agent::Claude, repo);
        if claude {
            agents::claude_file_shows_in_git(repo)?;
            plan.edits.push(Agent::Claude.turn_on(&file, &own_path()?)?);
            if ignore {
                plan.edits.push(agents::ignore_claude_file(repo)?);
            }
        } else if self.agent_is_on(Agent::Claude, repo) {
            agents::claude_file_shows_in_git(repo)?;
            plan.edits.extend(Agent::Claude.turn_off(&file)?);
        }
        let file = file_of(Agent::Codex, repo);
        // One entry serves all repos, so it stays until the last one is off.
        let others = self.settings.borrow().agent_checkpoints.iter().any(|p| p != repo.common_dir() && p.is_dir());
        if codex {
            let e = Agent::Codex.turn_on(&file, &own_path()?)?;
            plan.trust = e.before != e.after;
            plan.edits.push(e);
        } else if !others {
            plan.edits.extend(Agent::Codex.turn_off(&file)?);
        }
        plan.edits.retain(|e| e.before != e.after);
        Ok(plan)
    }

    pub async fn agent_checkpoints(self: Rc<Self>) {
        let Some(s) = self.session() else { return };
        let repo = s.repo.clone();
        let f = Form::new("Checkpoints for your agent", "Save");
        f.dialog.set_content_width(560);
        f.body.append(&ui::text(
            "Headrail can save a checkpoint by itself each time you send your agent a message. Choose it in Review to see exactly what the agent did, or to go back. Nothing is saved when nothing changed, and only the newest 50 are kept. Headrail does not read your message.",
            &["dim-label"],
        ));
        let was = Agent::ALL.map(|a| self.agent_is_on(a, &repo));
        let rows = Agent::ALL.map(|a| {
            let on = was[a as usize];
            let here = is_here(a) || on;
            let text = match (a, here) {
                (_, false) => format!("{} was not found on this computer", a.name()),
                (Agent::Claude, _) => "Its settings for this folder, which git does not share".to_owned(),
                (Agent::Codex, _) => {
                    "Its settings for all projects. Headrail only acts in the repos you choose.".to_owned()
                }
            };
            adw::SwitchRow::builder().title(a.name()).subtitle(text).active(on).sensitive(here).build()
        });
        let shared = agents::claude_file_shows_in_git(&repo);
        let ignore = adw::SwitchRow::builder()
            .title("Add the file to .gitignore")
            .subtitle("Otherwise git lists it as a new file")
            .active(true)
            .build();
        f.body.append(&dialogs::group(&[rows[0].upcast_ref(), ignore.upcast_ref(), rows[1].upcast_ref()]));
        let shown = ui::column(9);
        let scroll = gtk::ScrolledWindow::builder()
            .child(&shown)
            .propagate_natural_height(true)
            .min_content_height(190)
            .max_content_height(260)
            .visible(false)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .build();
        f.body.append(&scroll);

        let plan: Rc<RefCell<Plan>> = Rc::default();
        let update = {
            let (app, repo, plan, rows) = (Rc::downgrade(&self), repo.clone(), plan.clone(), rows.clone());
            let (problem, yes, ignore, scroll) = (f.problem.clone(), f.yes.clone(), ignore.clone(), scroll.clone());
            let shows = matches!(shared, Ok(true));
            move || {
                let Some(app) = app.upgrade() else { return };
                let (claude, codex) = (rows[0].is_active(), rows[1].is_active());
                ignore.set_visible(claude && shows);
                while let Some(c) = shown.first_child() {
                    shown.remove(&c);
                }
                let changed = [claude, codex] != was;
                match app.plan(&repo, claude, codex, claude && shows && ignore.is_active()) {
                    Ok(p) => {
                        problem.say("");
                        yes.set_sensitive(changed || !p.edits.is_empty());
                        scroll.set_visible(!p.edits.is_empty());
                        p.edits.iter().for_each(|e| shown.append(&show_edit(e)));
                        plan.replace(p);
                    }
                    Err(e) => {
                        problem.error(&e);
                        scroll.set_visible(false);
                        yes.set_sensitive(false);
                        plan.replace(Plan::default());
                    }
                }
            }
        };
        update();
        for r in rows.iter().chain([&ignore]) {
            let u = update.clone();
            r.connect_active_notify(move |_| u());
        }
        let (tx, rx) = async_channel::bounded(1);
        let t = tx.clone();
        f.dialog.connect_closed(move |_| {
            let _ = t.try_send(false);
        });
        let (p, problem) = (plan.clone(), f.problem.clone());
        let written = Rc::new(Cell::new(false));
        f.yes.connect_clicked(move |_| {
            if written.get() {
                return;
            }
            for e in &p.borrow().edits {
                if let Err(e) = e.apply(&state_dir().join("settings-backups")) {
                    return problem.error(&e);
                }
            }
            written.set(true);
            let _ = tx.try_send(true);
        });
        f.dialog.present(Some(&self.window));
        let yes = rx.recv().await.unwrap_or(false);
        f.dialog.force_close();
        if !yes || !self.is_current(&s) {
            return;
        }
        let plan = plan.take();
        {
            let mut set = self.settings.borrow_mut();
            if plan.codex {
                set.agent_checkpoints.insert(repo.common_dir().to_owned());
            } else {
                set.agent_checkpoints.remove(repo.common_dir());
            }
        }
        self.save_settings();
        self.refresh();
        if plan.trust {
            let text = "Codex does not run a new hook until you say yes. Start Codex, type /hooks, choose the one from Headrail, and trust it. You do this only once.\n\nUntil then Codex works as before and no checkpoint is saved.";
            dialogs::tell(&self, "One more step in Codex", text).await;
        } else {
            let on = rows.iter().any(adw::SwitchRow::is_active);
            self.toast(if on { "Saved. It works from the next start of your agent." } else { "Turned off" });
        }
    }

    /// Why there is no new checkpoint, below the choice of the checkpoint.
    pub fn show_checkpoint_problem(&self) {
        let problem = self.session().and_then(|s| {
            let old = |a: &Agent| self.agent_is_on(*a, &s.repo) && a.is_out_of_date(&file_of(*a, &s.repo));
            if let Some(a) = Agent::ALL.iter().find(|a| old(a)) {
                return Some(format!(
                    "{} still starts Perch, the old name of Headrail, or a program that is gone. Open \u{201c}Automatic checkpoints for agents\u{201d} and press Save once.",
                    a.name()
                ));
            }
            command::last_problem(&s.repo).map(|p| format!("The last automatic checkpoint is missing. {p}"))
        });
        self.review.problem.set_visible(problem.is_some());
        self.review.problem.set_text(&problem.unwrap_or_default());
    }
}

/// The name of the file, and the lines that come and go.
fn show_edit(e: &Edit) -> gtk::Box {
    let what = match (&e.before, &e.after) {
        (None, _) => "new file",
        (_, None) => "goes away, because it holds nothing else",
        _ => "everything else in it stays, and Headrail keeps a copy of the old version",
    };
    let b = ui::column(3);
    b.append(&ui::text(&format!("{} ({what})", short(&e.file)), &["caption-heading"]));
    let text = changed_lines(e.before.as_deref().unwrap_or(""), e.after.as_deref().unwrap_or(""));
    b.append(&dialogs::git_output(&text));
    b
}

/// The lines between the same start and the same end, with two around them.
fn changed_lines(before: &str, after: &str) -> String {
    let (a, b): (Vec<&str>, Vec<&str>) = (before.lines().collect(), after.lines().collect());
    let first = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let most = a.len().min(b.len()) - first;
    let last = a.iter().rev().zip(b.iter().rev()).take(most).take_while(|(x, y)| x == y).count();
    let mut out = Vec::new();
    out.extend(a[first.saturating_sub(2)..first].iter().map(|l| format!("  {l}")));
    out.extend(a[first..a.len() - last].iter().map(|l| format!("- {l}")));
    out.extend(b[first..b.len() - last].iter().map(|l| format!("+ {l}")));
    out.extend(a[a.len() - last..].iter().take(2).map(|l| format!("  {l}")));
    out.join("\n")
}

#[cfg(test)]
mod tests {
    use super::changed_lines;

    #[test]
    fn shows_what_comes_and_goes() {
        assert_eq!(changed_lines("", "a\nb\n"), "+ a\n+ b");
        assert_eq!(changed_lines("1\n2\n3\n4\n5\n6\n", "1\n2\n3\nnew\n4\n5\n6\n"), "  2\n  3\n+ new\n  4\n  5");
        assert_eq!(changed_lines("a\na\n", "a\na\na\n"), "  a\n  a\n+ a");
        assert_eq!(changed_lines("{\n  x\n}\n", "{\n  x,\n  y\n}\n"), "  {\n-   x\n+   x,\n+   y\n  }");
        assert_eq!(changed_lines("a\n", ""), "- a");
    }
}
