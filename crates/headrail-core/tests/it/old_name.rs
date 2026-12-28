//! Until 0.1.0-alpha the app was called Perch. What it left in a repo and in
//! the settings of agents must stay as useful as it was.

use crate::common::TestRepo;
use headrail_core::Cancel;
use headrail_core::agents::Agent;
use headrail_core::parallel::folder_for;
use headrail_core::snapshot::{IdCache, PointKind};
use std::path::Path;
use std::process::Command;

fn refs(t: &TestRepo, of: &str) -> Vec<String> {
    t.git(&["for-each-ref", "--format=%(refname)", of]).lines().map(str::to_owned).collect()
}

/// Gives everything the names that Perch used. Only names differ.
fn as_perch_left_it(t: &TestRepo) {
    for r in refs(t, "refs/headrail/") {
        let raw = t.git(&["cat-file", "commit", &r]);
        assert!(raw.contains("\nheadrail: {"), "{raw}");
        let old = raw
            .replace("\nheadrail: {", "\nperch: {")
            .replace("Headrail <headrail@localhost>", "Perch <perch@localhost>");
        let f = t.path(".git/old-commit");
        std::fs::write(&f, old).unwrap();
        let id = t.git(&["hash-object", "-t", "commit", "-w", f.to_str().unwrap()]);
        t.git(&["update-ref", &r.replace("refs/headrail/", "refs/perch/"), &id]);
        t.git(&["update-ref", "-d", &r]);
        std::fs::remove_file(f).unwrap();
    }
    for r in refs(t, "refs/headrail-deleted/") {
        t.git(&["update-ref", &r.replace("refs/headrail-deleted/", "refs/perch-deleted/"), &r]);
        t.git(&["update-ref", "-d", &r]);
    }
    assert!(refs(t, "refs/headrail/").is_empty() && refs(t, "refs/headrail-deleted/").is_empty());
}

#[test]
fn old_points_and_branches_still_work() {
    let t = TestRepo::with(&[("a.txt", "1\n"), ("b.txt", "b\n")]);
    let (r, cache, c) = (t.repo(), IdCache::default(), Cancel::new());
    t.write("a.txt", "checkpoint\n");
    t.write("new.txt", "new\n");
    r.save_point(PointKind::Checkpoint, "Mine", &cache, &c).unwrap();
    r.discard_files(&t.status().files, &cache, &c).unwrap();
    t.git(&["branch", "lost"]);
    let b = |n: &str| t.repo().branches().unwrap().into_iter().find(|b| b.name == n).unwrap();
    r.delete_branch(&b("lost")).unwrap();
    let before = r.points().unwrap();
    as_perch_left_it(&t);

    let points = r.points().unwrap();
    let say = |v: &[headrail_core::snapshot::Point]| {
        v.iter().map(|p| (p.title.clone(), p.meta.clone(), p.tree.clone())).collect::<Vec<_>>()
    };
    assert_eq!(say(&points), say(&before));
    assert!(points.iter().all(|p| p.reference.starts_with("refs/perch/")));
    // git must keep them, too.
    t.git(&["gc", "-q", "--prune=now"]);
    let mine = points.iter().find(|p| p.meta.kind == PointKind::Checkpoint).unwrap();
    r.restore(mine, None, &cache, &c).unwrap();
    assert_eq!((t.read("a.txt").as_str(), t.read("new.txt").as_str()), ("checkpoint\n", "new\n"));

    // New ones have the new name, and both are in one list, newest first.
    t.write("a.txt", "later\n");
    let new = r.save_point(PointKind::Checkpoint, "Later", &cache, &c).unwrap();
    assert!(new.reference.starts_with("refs/headrail/checkpoint/"), "{}", new.reference);
    let all = r.points().unwrap();
    assert_eq!(all[0].title, "Later");
    assert!(all.iter().any(|p| p.title == "Mine") && all.is_sorted_by(|a, b| a.meta.created >= b.meta.created));
    assert_eq!(refs(&t, "refs/perch/").len(), points.len(), "nothing new gets the old name");

    // Deleted branches of both, newest first, and they come back.
    t.git(&["branch", "lost-later"]);
    r.delete_branch(&b("lost-later")).unwrap();
    let gone = r.deleted_branches().unwrap();
    assert_eq!(gone.iter().map(|b| b.name.as_str()).collect::<Vec<_>>(), ["lost-later", "lost"]);
    assert!(gone[1].reference.starts_with("refs/perch-deleted/"));
    r.bring_back_branch(&gone[1]).unwrap();
    assert_eq!(b("lost").commit, t.git(&["rev-parse", "HEAD"]));

    // The user can delete an old one.
    r.delete_point(mine).unwrap();
    assert!(!r.points().unwrap().iter().any(|p| p.title == "Mine"));
}

#[test]
fn an_agent_finds_the_newest_old_checkpoint() {
    let t = TestRepo::with(&[("a.txt", "1\n")]);
    let (r, cache, c) = (t.repo(), IdCache::default(), Cancel::new());
    t.write("a.txt", "2\n");
    assert!(r.automatic_checkpoint("claude", None, &cache, &c).unwrap().is_some());
    as_perch_left_it(&t);
    assert!(r.automatic_checkpoint("claude", None, &cache, &c).unwrap().is_none(), "nothing changed since");
    t.write("a.txt", "3\n");
    assert!(r.automatic_checkpoint("claude", None, &cache, &c).unwrap().is_some());
    assert_eq!((refs(&t, "refs/perch/").len(), refs(&t, "refs/headrail/").len()), (1, 1));
}

#[test]
fn old_workspaces_are_still_ours() {
    let t = TestRepo::with(&[("a.txt", "1\n")]);
    let (r, cache, c) = (t.repo(), IdCache::default(), Cancel::new());
    let data = t.root.parent().unwrap().join("data");
    let old_folder = folder_for(&r, &data.join("perch-git"));
    let names = ["claude".to_owned(), "codex".to_owned()];
    r.make_workspaces(&old_folder, &names, "Add gift cards", &[], &c, &mut |_| {}).unwrap();
    as_perch_left_it(&t);

    let w = r.workspaces().unwrap();
    assert_eq!(
        w.iter().map(|w| (w.name(), w.is_ours(), w.task())).collect::<Vec<_>>(),
        [("claude".to_owned(), true, Some("Add gift cards")), ("codex".to_owned(), true, Some("Add gift cards"))]
    );
    std::fs::write(w[0].path.join("a.txt"), "by claude\n").unwrap();
    std::fs::write(w[1].path.join("new.txt"), "by codex\n").unwrap();
    // A new one goes to the new folder, next to them.
    let new =
        r.make_workspaces(&folder_for(&r, &data.join("headrail")), &["claude-2".into()], "", &[], &c, &mut |_| {});
    assert!(new.unwrap()[0].path.starts_with(data.canonicalize().unwrap().join("headrail")));
    // The same name is taken, although the folder is another one. Nothing old changes.
    let e = r.make_workspaces(&folder_for(&r, &data.join("headrail")), &["claude".into()], "", &[], &c, &mut |_| {});
    assert!(e.is_err());
    assert_eq!(std::fs::read_to_string(w[0].path.join("a.txt")).unwrap(), "by claude\n");
    assert_eq!(r.workspaces().unwrap().iter().filter(|w| w.is_ours()).count(), 3);

    // Removing and bringing back, and one that Perch had removed.
    let gone = r.remove_workspace(&w[0], &cache, &c).unwrap();
    r.bring_back_workspace(&gone, &c).unwrap();
    assert_eq!(std::fs::read_to_string(w[0].path.join("a.txt")).unwrap(), "by claude\n");
    r.remove_workspace(&w[1], &cache, &c).unwrap();
    as_perch_left_it(&t);
    let gone = r.removed_workspaces().unwrap();
    assert_eq!(gone.len(), 1);
    r.bring_back_workspace(&gone[0], &c).unwrap();
    assert_eq!(std::fs::read_to_string(w[1].path.join("new.txt")).unwrap(), "by codex\n");
}

/// The entry exactly as Perch 0.1.0-alpha wrote it.
fn old_entry(program: &Path, agent: &str) -> String {
    let chosen = if agent == "codex" { " --only-chosen" } else { "" };
    format!("'{}' checkpoint --agent {agent}{chosen} >/dev/null 2>&1 || true", program.display())
}

#[test]
fn off_removes_the_entry_of_perch() {
    let d = tempfile::tempdir().unwrap();
    let (f, perch, headrail) = (d.path().join("s.json"), d.path().join("bin/perch-git"), d.path().join("bin/headrail"));
    let mine = "{\n  \"hooks\": {\n    \"UserPromptSubmit\": [\n      {\n        \"hooks\": [\n          { \"type\": \"command\", \"command\": \"mine\" }\n        ]\n      }\n    ]\n  }\n}\n";
    std::fs::create_dir(d.path().join("bin")).unwrap();
    for agent in Agent::ALL {
        let put = |program: &Path| {
            std::fs::write(&f, mine).unwrap();
            agent.turn_on(&f, program).unwrap().apply(&d.path().join("b")).unwrap();
        };
        for there in [false, true] {
            let _ = std::fs::remove_file(&perch);
            if there {
                std::fs::write(&perch, "").unwrap();
            }
            put(&perch);
            assert_eq!(agent.installed(&f).unwrap(), old_entry(&perch, agent.id()));
            assert!(agent.is_out_of_date(&f));
            // Off leaves the file as it was before Perch.
            agent.turn_off(&f).unwrap().unwrap().apply(&d.path().join("b")).unwrap();
            assert_eq!(std::fs::read_to_string(&f).unwrap(), mine);
            // On puts the new one in its place, and not next to it.
            put(&perch);
            std::fs::write(&headrail, "").unwrap();
            agent.turn_on(&f, &headrail).unwrap().apply(&d.path().join("b")).unwrap();
            let now = std::fs::read_to_string(&f).unwrap();
            assert!(!now.contains("perch-git") && now.matches("checkpoint --agent").count() == 1, "{now}");
            assert!(!agent.is_out_of_date(&f));
            std::fs::remove_file(&headrail).unwrap();
            assert!(agent.is_out_of_date(&f), "its program is gone");
            agent.turn_off(&f).unwrap().unwrap().apply(&d.path().join("b")).unwrap();
            assert_eq!(std::fs::read_to_string(&f).unwrap(), mine);
        }
        assert!(!agent.is_out_of_date(&f), "there is no entry");
    }
}

/// Perch can still be open on the same repo.
#[test]
fn a_point_of_perch_that_moved_on_is_noticed() {
    let t = TestRepo::with(&[("a.txt", "1\n")]);
    let r = t.repo();
    r.save_point(PointKind::Checkpoint, "Mine", &t.cache, &Cancel::new()).unwrap();
    as_perch_left_it(&t);
    let p = r.points().unwrap().remove(0);
    t.git(&["update-ref", &p.reference, "HEAD"]);
    assert!(r.delete_point(&p).is_err());
    let o = Command::new("git").current_dir(&t.root).args(["show-ref", "--verify", "-q", &p.reference]).status();
    assert!(o.unwrap().success());
}
