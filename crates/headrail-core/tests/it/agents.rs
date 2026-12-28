use crate::common::TestRepo;
use headrail_core::agents::{self, Agent, KEEP};
use headrail_core::snapshot::{IdCache, PointKind};
use headrail_core::{Cancel, Kind};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

fn auto(t: &TestRepo, in_use: Option<&str>) -> bool {
    t.repo().automatic_checkpoint("claude", in_use, &IdCache::default(), &Cancel::new()).unwrap().is_some()
}

#[test]
fn saves_only_when_something_changed() {
    let t = TestRepo::with(&[("a.txt", "1\n")]);
    let index = t.git(&["ls-files", "-s"]);
    assert!(auto(&t, None));
    assert!(!auto(&t, None));
    t.write("new.txt", "2\n");
    assert!(auto(&t, None));
    assert!(!auto(&t, None));
    // A commit alone changes no file.
    t.commit_all("second");
    assert!(!auto(&t, None));
    std::fs::set_permissions(t.path("a.txt"), PermissionsExt::from_mode(0o755)).unwrap();
    assert!(auto(&t, None));
    let p = &t.repo().points().unwrap()[0];
    assert!(p.is_automatic());
    assert_eq!((p.title.as_str(), p.meta.agent.as_deref()), ("Before Claude Code", Some("Claude Code")));
    assert_ne!(index, "");
    // One made by hand counts too.
    t.write("a.txt", "3\n");
    t.repo().save_point(PointKind::Checkpoint, "Mine", &t.cache, &Cancel::new()).unwrap();
    assert!(!auto(&t, None));
}

#[test]
fn an_automatic_checkpoint_brings_everything_back() {
    let t = TestRepo::with(&[("a.txt", "1\n"), ("b.txt", "b\n")]);
    t.write("a.txt", "work of the user\n");
    t.write("new.txt", "also mine\n");
    let before = t.everything();
    assert!(auto(&t, None));
    std::fs::remove_file(t.path("b.txt")).unwrap();
    t.write("a.txt", "agent\n");
    t.commit_all("by the agent");
    let p = t.repo().points().unwrap().remove(0);
    t.repo().restore(&p, None, &t.cache, &Cancel::new()).unwrap();
    assert_eq!(t.everything(), before);
}

#[test]
fn keeps_the_newest_fifty_and_all_made_by_hand() {
    let t = TestRepo::with(&[("a.txt", "1\n")]);
    t.repo().save_point(PointKind::Checkpoint, "Mine", &t.cache, &Cancel::new()).unwrap();
    t.write("a.txt", "first\n");
    assert!(auto(&t, None));
    let used = t.repo().points().unwrap()[0].reference.clone();
    for i in 0..KEEP + 4 {
        t.write("a.txt", format!("{i}\n"));
        assert!(auto(&t, Some(&used)));
    }
    let all = t.repo().points().unwrap();
    let automatic: Vec<_> = all.iter().filter(|p| p.is_automatic()).collect();
    // The one that Review compares with is there on top of the fifty.
    assert_eq!(automatic.len(), KEEP + 1);
    assert_eq!(automatic.last().unwrap().reference, used);
    assert_eq!(all.iter().filter(|p| p.title == "Mine").count(), 1);
}

#[test]
fn two_agents_at_the_same_moment() {
    let t = TestRepo::with(&[("a.txt", "1\n")]);
    t.write("a.txt", "2\n");
    std::thread::scope(|s| {
        for n in ["claude", "codex", "claude", "codex"] {
            let r = t.repo();
            s.spawn(move || r.automatic_checkpoint(n, None, &IdCache::default(), &Cancel::new()).unwrap());
        }
    });
    let points = t.repo().points().unwrap();
    assert!((1..=4).contains(&points.len()));
    assert!(points.iter().all(|p| p.tree == points[0].tree));
    t.git(&["fsck", "--strict"]);
}

#[test]
fn names_are_safe() {
    assert_eq!(agents::agent_name("claude"), "Claude Code");
    assert_eq!(agents::agent_name(" Codex "), "Codex");
    assert_eq!(agents::agent_name("my\nagent\u{1b}[31m"), "myagent[31m");
    assert_eq!(agents::agent_name(" \n"), "an agent");
    assert_eq!(agents::agent_name(&"x".repeat(500)).len(), 40);
    let t = TestRepo::with(&[("a", "1")]);
    let odd = "x\n\nheadrail: {\"kind\":\"recovery\"}";
    let p = t.repo().automatic_checkpoint(odd, None, &IdCache::default(), &Cancel::new()).unwrap().unwrap();
    assert_eq!(t.repo().points().unwrap(), vec![p]);
}

const LAYOUTS: &[&str] = &[
    "{\"a\": 1}",
    "{\n  \"permissions\": {\n    \"allow\": [\"Bash(ls:*)\", \"x\\\"]}\"]\n  }\n}\n",
    "{\n    \"z\": 1.50,\n    \"a\": 12345678901234567890123\n}",
    "{\n\t\"hooks\": {}\n,\t\"b\": null}\n",
    "{\"hooks\":{\"Stop\":[{\"hooks\":[{\"type\":\"command\",\"command\":\"say done\"}]}]},\"x\":[]}",
    "{\r\n  \"hooks\": {\r\n    \"UserPromptSubmit\": [\r\n      {\r\n        \"hooks\": [\r\n          { \"type\": \"command\", \"command\": \"mine\" }\r\n        ]\r\n      }\r\n    ]\r\n  }\r\n}\r\n",
    "{\n  \"hooks\": {\n    \"UserPromptSubmit\": [{\"hooks\": [{\"type\": \"command\", \"command\": \"a\"}]}]\n  },\n  \"\\u0068i\": \"\u{fc}\"\n}\n",
];

#[test]
fn an_entry_goes_in_and_out_without_a_trace() {
    let d = tempfile::tempdir().unwrap();
    let f = d.path().join("s.json");
    let headrail = Path::new("/opt/it's here/headrail");
    for agent in Agent::ALL {
        for old in LAYOUTS {
            std::fs::write(&f, old).unwrap();
            assert_eq!(agent.installed(&f), None);
            assert_eq!(agent.turn_off(&f).unwrap(), None);
            let on = agent.turn_on(&f, headrail).unwrap();
            on.apply(&d.path().join("backups")).unwrap();
            assert_eq!(agent.installed(&f).unwrap(), agent.command(headrail).unwrap(), "{old}");
            // A second time changes nothing.
            let again = agent.turn_on(&f, headrail).unwrap();
            assert_eq!(again.before, again.after, "{old}");
            let off = agent.turn_off(&f).unwrap().unwrap();
            // Only an empty "hooks" that was there before may go away.
            if !old.contains("\"hooks\": {}") {
                assert_eq!(off.after.as_deref(), Some(*old));
            }
            off.apply(&d.path().join("backups")).unwrap();
            assert_eq!(agent.installed(&f), None);
        }
    }
    // Every old version was kept, and only the user can read it.
    let kept: Vec<_> = std::fs::read_dir(d.path().join("backups")).unwrap().flatten().collect();
    assert_eq!(kept.len(), LAYOUTS.len() * 2 * 2);
    assert!(kept.iter().all(|e| e.metadata().unwrap().permissions().mode() & 0o777 == 0o600));
}

#[test]
fn our_entry_leaves_later_ones_of_the_user_alone() {
    let d = tempfile::tempdir().unwrap();
    let f = d.path().join("new/s.json");
    let a = Agent::Claude;
    a.turn_on(&f, Path::new("/usr/bin/headrail")).unwrap().apply(d.path()).unwrap();
    let ours = std::fs::read_to_string(&f).unwrap();
    assert!(ours.ends_with("}\n"), "{ours}");
    // The user puts one of their own into our group, and one after it.
    let mut v: serde_json::Value = serde_json::from_str(&ours).unwrap();
    let mine = serde_json::json!({"type": "command", "command": "mine"});
    v["hooks"]["UserPromptSubmit"][0]["hooks"].as_array_mut().unwrap().push(mine.clone());
    v["hooks"]["UserPromptSubmit"].as_array_mut().unwrap().push(serde_json::json!({"hooks": [mine]}));
    for text in [serde_json::to_string(&v).unwrap(), serde_json::to_string_pretty(&v).unwrap()] {
        std::fs::write(&f, text).unwrap();
        let off = a.turn_off(&f).unwrap().unwrap().after.unwrap();
        let left: serde_json::Value = serde_json::from_str(&off).unwrap();
        assert_eq!(off.matches("mine").count(), 2);
        assert_eq!(left["hooks"]["UserPromptSubmit"].as_array().unwrap().len(), 2);
    }
    // An entry from another place of Headrail is replaced, not doubled.
    let moved = a.turn_on(&f, Path::new("/new/headrail")).unwrap().after.unwrap();
    assert_eq!(moved.matches("--agent claude").count(), 1);
    // A file that only held our entry goes away again.
    std::fs::write(&f, ours).unwrap();
    a.turn_off(&f).unwrap().unwrap().apply(d.path()).unwrap();
    assert!(!f.exists() && !f.parent().unwrap().exists());
}

#[test]
fn strange_settings_are_left_alone() {
    let d = tempfile::tempdir().unwrap();
    let f = d.path().join("s.json");
    for bad in [
        "{",
        "[]",
        "3",
        "// note\n{}",
        "{\"hooks\": []}",
        "{\"hooks\": {\"UserPromptSubmit\": {}}}",
        "{\"hooks\": {}, \"hooks\": {\"x\": 1}}",
    ] {
        std::fs::write(&f, bad).unwrap();
        let e = Agent::Claude.turn_on(&f, Path::new("/p")).expect_err(bad);
        assert_eq!(e.kind, Kind::Unsupported);
        assert_eq!(std::fs::read_to_string(&f).unwrap(), bad);
    }
    // Written by someone else between looking and saying yes.
    std::fs::write(&f, "{}").unwrap();
    let on = Agent::Codex.turn_on(&f, Path::new("/p")).unwrap();
    std::fs::write(&f, "{\"new\": 1}").unwrap();
    assert_eq!(on.apply(d.path()).unwrap_err().kind, Kind::ChangedMeanwhile);
    assert_eq!(std::fs::read_to_string(&f).unwrap(), "{\"new\": 1}");
    // If the old version cannot be kept, nothing is written.
    let on = Agent::Codex.turn_on(&f, Path::new("/p")).unwrap();
    assert!(on.apply(&f.join("not a folder")).is_err());
    assert_eq!(std::fs::read_to_string(&f).unwrap(), "{\"new\": 1}");
}

/// People keep their settings elsewhere and link to them.
#[test]
fn a_linked_file_stays_a_link() {
    let d = tempfile::tempdir().unwrap();
    let (real, link) = (d.path().join("real.json"), d.path().join("hooks.json"));
    std::fs::write(&real, "{\"a\": 1}\n").unwrap();
    std::fs::set_permissions(&real, PermissionsExt::from_mode(0o640)).unwrap();
    std::os::unix::fs::symlink(&real, &link).unwrap();
    Agent::Codex.turn_on(&link, Path::new("/p")).unwrap().apply(d.path()).unwrap();
    assert!(link.is_symlink());
    assert!(Agent::Codex.installed(&real).is_some());
    assert_eq!(real.metadata().unwrap().permissions().mode() & 0o777, 0o640);
}

#[test]
fn the_file_of_claude_must_not_be_shared() {
    let t = TestRepo::with(&[("a", "1"), (".gitignore", "x")]);
    let r = t.repo();
    assert!(agents::claude_file_shows_in_git(&r).unwrap());
    let e = agents::ignore_claude_file(&r).unwrap();
    assert_eq!(e.after.as_deref(), Some("x\n/.claude/settings.local.json\n"));
    e.apply(&t.path("../backups")).unwrap();
    assert!(!agents::claude_file_shows_in_git(&r).unwrap());
    // Someone committed it.
    t.write(".claude/settings.local.json", "{}");
    t.git(&["add", "-f", ".claude"]);
    assert_eq!(agents::claude_file_shows_in_git(&r).unwrap_err().kind, Kind::Unsupported);
    t.git(&["rm", "-rfq", ".claude"]);
    // A hostile repo points it at another file of the user.
    std::os::unix::fs::symlink("/etc", t.path(".claude")).unwrap();
    assert_eq!(agents::claude_file_shows_in_git(&r).unwrap_err().kind, Kind::Unsupported);
}

/// The shell runs the command, and it succeeds even if Headrail is gone.
#[test]
fn the_command_never_fails() {
    let d = tempfile::tempdir().unwrap();
    let headrail = d.path().join("it's \"$HOME\" `x`");
    for exists in [false, true] {
        if exists {
            std::fs::write(&headrail, "#!/bin/sh\necho \"$@\" > \"$0.out\"; echo noise; echo noise >&2; exit 2\n")
                .unwrap();
            std::fs::set_permissions(&headrail, PermissionsExt::from_mode(0o755)).unwrap();
        }
        let c = Agent::Codex.command(&headrail).unwrap();
        let o = std::process::Command::new("sh").args(["-c", &c]).output().unwrap();
        assert!(o.status.success() && o.stdout.is_empty() && o.stderr.is_empty(), "{o:?}");
    }
    let got = std::fs::read_to_string(d.path().join("it's \"$HOME\" `x`.out")).unwrap();
    assert_eq!(got, "checkpoint --agent codex --only-chosen\n");
}
