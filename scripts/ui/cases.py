"""What a person does with Headrail, step by step, and what must be true after."""

import shutil, pathlib, subprocess, threading, time

import demo
import sample
from drive import Desk


# The width of the views at the side.
SIDE = 170


def row(d, name):
    return d.wait(lambda: next(iter(d.all(name, "list item")), None), name)


def tick(d, name):
    path = lambda p: p[0] == "GtkLabel" and p[6].endswith(name) and p[1] > SIDE
    x, y, w, h = d.wait(lambda: next((p[1:5] for p in d.places() if path(p)), None), name)
    d.x.click((x - 19) * d.scale, (y + h // 2) * d.scale)
    time.sleep(0.25)


def commit(d, text):
    d.do("commit-message")
    d.type(text)
    d.key("ctrl+enter")


def test_open_first_repo_and_see_a_diff():
    with Desk() as d:
        d.start()
        d.see("Open\u2026")
        d.see("Clone\u2026")
        d.app.terminate()
        d.app.wait()
        r = demo.shop(d)
        demo.edit(r)
        d.start(r, wait="style.css")
        d.see("Added line 3, in the commit:   color: #1c2330;")
        d.click("cart.ts")
        d.see("Removes everything")
        # The next start opens the same repo without being told.
        d.app.terminate()
        d.app.wait()
        d.start(wait="style.css")


def test_commit_some_files_and_lines():
    with Desk() as d:
        r = demo.shop(d)
        demo.edit(r)
        d.start(r, wait="style.css")
        before = {p: (r / p).read_bytes() for p in ("public/style.css", "src/cart.ts", "src/coupon.ts")}
        tick(d, "coupon.ts")
        tick(d, "cart.ts")
        d.see("Commit 1 file to main")
        # Leave the two padding lines out by clicking their ticks.
        for text in ("  padding: 12px;", "  padding: 16px;"):
            d.click(text, "Row", dx=60)
        d.see("Added line 7, not in the commit")
        commit(d, "Round the corners")
        d.see("Committed", exact=True)
        assert d.git("log", "-1", "--format=%s", cwd=r) == "Round the corners\n"
        assert d.git("show", "HEAD:public/style.css", cwd=r) == "body {\n  font-family: system-ui;\n  color: #1c2330;\n}\n\n.cart {\n  padding: 12px;\n  border-radius: 8px;\n}\n"
        assert d.git("show", "--name-only", "--format=", "HEAD", cwd=r).split() == ["public/style.css"]
        assert before == {p: (r / p).read_bytes() for p in before}, "working files must not change"
        # Undo brings the message and the changes back.
        d.press("Undo", exact=True)
        d.see("Undid the commit")
        assert d.text_of("Commit message, summary") == "Round the corners"
        assert "border-radius" not in d.git("show", "HEAD:public/style.css", cwd=r)
        assert before == {p: (r / p).read_bytes() for p in before}


def test_amend():
    with Desk() as d:
        r = demo.shop(d, server=False)
        d.start(r, wait="No changes")
        demo.write(r, "a.txt", "1\n")
        d.see("a.txt")
        d.click("Amend last commit", dx=6)
        d.see("Amend last commit", role="button", exact=True)
        assert d.text_of("Commit message, summary") == "Explain how to run it"
        d.do("commit-message")
        d.key("end")
        d.type(" and stop it")
        n = d.git("rev-list", "--count", "HEAD", cwd=r)
        d.key("ctrl+enter")
        d.see("Amended the last commit")
        assert d.git("log", "-1", "--format=%s", cwd=r).strip() == "Explain how to run it and stop it"
        assert d.git("rev-list", "--count", "HEAD", cwd=r) == n


def test_discard_and_undo():
    with Desk() as d:
        r = demo.shop(d)
        demo.edit(r)
        d.start(r, wait="style.css")
        css, new = (r / "public/style.css").read_bytes(), (r / "src/coupon.ts").read_bytes()
        d.press("Discard", exact=True)
        d.see("Discard this hunk?")
        d.answer("Discard")
        d.see("Changes discarded")
        d.gone("style.css", role="list item")
        assert b"#223" in (r / "public/style.css").read_bytes()
        d.press("Undo")
        d.see("Restored 1 file")
        assert (r / "public/style.css").read_bytes() == css
        d.do("discard-all")
        d.see("New files are deleted.")
        d.shot("discard-dialog")
        d.answer("Discard")
        d.wait(lambda: not (r / "src/coupon.ts").exists(), "the new file to go")
        d.see("Everything is committed")
        d.press("Undo")
        d.see("Restored 3 files")
        assert (r / "src/coupon.ts").read_bytes() == new and (r / "public/style.css").read_bytes() == css


def test_new_edits_show_up_without_a_jump():
    with Desk() as d:
        r = demo.shop(d)
        lines = [f"line {i}" for i in range(400)]
        demo.write(r, "long.txt", "\n".join(lines) + "\n")
        d.git("add", "-A", cwd=r)
        d.git("commit", "-qm", "long", cwd=r)
        change = lines[:]
        for i in range(0, 400, 2):
            change[i] += " changed"
        demo.write(r, "long.txt", "\n".join(change) + "\n")
        d.start(r, wait="long.txt")
        d.see("line 0 changed")
        d.x.scroll(800, 500, 60)
        time.sleep(0.8)
        rows = lambda: [p for p in d.places() if "DiffRow" in p[0] and p[2] > 110]
        _, _, y, *_, name = rows()[0]
        assert "line 0 " not in name, "the list did not scroll"
        # An agent adds lines above, and a new file.
        change[3:3] = [f"added {i}" for i in range(7)]
        demo.write(r, "long.txt", "\n".join(change) + "\n")
        demo.write(r, "new/deep/file.txt", "hello\n")
        d.see("file.txt")
        time.sleep(0.8)
        now = {p[6]: p[2] for p in rows()}
        assert abs(now.get(name, -999) - y) <= 2, (name, y, now)
        # Files inside the new folder are watched as well.
        demo.write(r, "new/deep/second.txt", "hello\n")
        d.see("second.txt")


def test_create_and_clone():
    with Desk() as d:
        shop = demo.shop(d)
        d.start()
        d.click("Create\u2026", exact=True)
        d.see("Name")
        d.type("notes")
        d.press("Create", exact=True)
        d.see("Current repo: notes")
        assert (d.dir / "home/notes/.git").is_dir()
        d.do("clone-repo")
        d.see("Address")
        d.type(str(d.dir / "server/tea-shop.git"))
        d.shot("clone-dialog")
        d.press("Clone", exact=True)
        d.see("Current repo: tea-shop")
        assert (d.dir / "home/tea-shop/src/cart.ts").exists()


def test_switch_and_clone_errors():
    with Desk() as d:
        a, b = demo.shop(d), demo.shop(d, "notes")
        d.config(repos=[str(a), str(b)])
        d.start(a, wait="Current repo: tea-shop")
        d.do("switch-repo")
        d.see("Find a repo")
        d.shot("repo-switcher")
        d.type("notes")
        d.key("enter")
        d.see("Current repo: notes")
        # A bad address says what is wrong and keeps the form open.
        d.do("clone-repo")
        d.type(str(d.dir / "server/missing.git"))
        d.press("Clone", exact=True)
        d.see("There is no repo at this address")
        d.see("The exact message")
        d.shot("clone-error")


def test_folders_that_cannot_be_opened():
    with Desk() as d:
        p = d.dir / "home/code/plain"
        p.mkdir()
        (p / "a.txt").write_text("keep me")
        d.start(p, wait="This folder is not a repo yet")
        d.shot("not-a-repo")
        d.press("Create a repo here")
        d.see("Your files stay as they are")
        d.press("Create", exact=True)
        d.see("a.txt")
        assert (p / "a.txt").read_text() == "keep me"
        d.app.terminate()
        d.app.wait()
        # A repo that brings its own program is not opened without asking.
        r = demo.shop(d)
        d.git("config", "core.fsmonitor", "touch " + str(d.dir / "ran"), cwd=r)
        d.start(r, wait="This repo wants to run its own programs")
        d.see("core.fsmonitor")
        d.shot("trust")
        d.press("Open it anyway")
        d.see("Current repo: tea-shop")
        assert not (d.dir / "ran").exists()


def friend(d, change, message, name="tea-shop"):
    """Someone else commits to main on the server."""
    f = d.dir / "friend"
    if not f.exists():
        d.git("clone", "-q", str(d.dir / f"server/{name}.git"), str(f), cwd=d.dir)
    d.git("pull", "-q", cwd=f)
    change(f)
    d.git("add", "-A", cwd=f)
    d.git("commit", "-qm", message, cwd=f)
    d.git("push", "-q", cwd=f)


def head(d, where, ref="HEAD"):
    return d.git("rev-parse", ref, cwd=where).strip()


def test_send_and_get():
    with Desk() as d:
        r = demo.shop(d)
        server = d.dir / "server/tea-shop.git"
        d.start(r, wait="Fetch")
        d.shot("sync-fetch")
        demo.write(r, "a.txt", "mine\n")
        d.see("a.txt")
        commit(d, "Mine")
        d.see("Push 1 commit to origin")
        time.sleep(0.4)
        d.shot("sync-push")
        d.click("Push", exact=True)
        d.see("Pushed")
        assert head(d, r) == head(d, server, "main")
        friend(d, lambda f: demo.write(f, "b.txt", "theirs\n"), "Theirs")
        d.click("Fetch", exact=True)
        d.see("1 new commit to pull")
        d.click("Pull", exact=True)
        d.see("Pulled the new commits")
        assert (r / "b.txt").read_text() == "theirs\n"
        # Both sides move on. A push explains itself and offers to pull.
        friend(d, lambda f: demo.write(f, "c.txt", "theirs\n"), "More")
        demo.write(r, "d.txt", "mine\n")
        d.see("d.txt")
        commit(d, "Also mine")
        d.see("Push 1 commit to origin")
        time.sleep(0.4)
        d.click("Push", exact=True)
        d.see("The server has commits that you do not have")
        d.shot("push-diverged")
        d.press("Pull", exact=True)
        d.see("Pulled the new commits")
        d.do("push")
        d.see("Pushed")
        assert head(d, r) == head(d, server, "main")


def test_publish_and_force_push():
    with Desk() as d:
        r = demo.shop(d, server=False)
        server = d.dir / "new.git"
        d.git("init", "-q", "--bare", str(server), cwd=d.dir)
        d.start(r, wait="Only on this computer")
        d.click("Publish", exact=True)
        # With gh on the computer, GitHub is offered first.
        if shutil.which("gh"):
            d.press("Use another server")
        d.see("Address")
        d.type(str(server))
        d.answer("Publish")
        d.see("Pushed")
        assert head(d, r) == head(d, server, "main")
        d.git("commit", "--amend", "-qm", "Rewritten", cwd=r)
        d.see("Pull 1 commit from origin")
        d.do("force-push")
        d.see("Force push?")
        d.shot("force-push")
        d.answer("Force push")
        d.see("The server has your version now")
        assert head(d, r) == head(d, server, "main")


def test_branches():
    with Desk() as d:
        r = demo.shop(d)
        d.start(r, wait="Current branch: main")
        now = lambda: d.git("branch", "--show-current", cwd=r).strip()
        d.do("switch-branch")
        d.see("gift-cards")
        d.shot("branch-switcher")
        d.type("gift")
        d.key("enter")
        d.see("Current branch: gift-cards")
        d.do("new-branch")
        d.see("It starts at")
        d.type("try this out")
        d.shot("new-branch")
        d.press("Create")
        d.see("Current branch: try-this-out")
        demo.write(r, "work.txt", "work\n")
        d.see("work.txt")
        commit(d, "Work")
        d.see("Committed", exact=True)
        d.do("switch-branch")
        d.see("fix-rounding")
        d.type("main")
        d.key("enter")
        d.see("Current branch: main")
        assert not (r / "work.txt").exists()
        d.do("merge")
        d.see("Merge into main")
        d.type("try")
        d.key("enter")
        d.see("Merged")
        assert (r / "work.txt").exists()
        d.do("delete-branch")
        d.see("on this computer only")
        d.type("try")
        d.key("enter")
        d.see("All its commits are also on another branch")
        d.press("Delete", exact=True)
        d.see("Deleted")
        assert "try-this-out" not in d.git("branch", cwd=r)
        d.press("Undo", exact=True)
        d.see("The branch is back")
        assert "try-this-out" in d.git("branch", cwd=r) and now() == "main"


def test_switch_with_changes():
    with Desk() as d:
        r = demo.shop(d)
        demo.edit(r)
        css = (r / "public/style.css").read_bytes()
        d.start(r, wait="style.css")
        d.do("filter")
        d.type("zzz")
        d.see("No match. 3 changed files are hidden.")
        d.key("ctrl+a")
        d.key("backspace")
        d.see("style.css")

        def switch(to, how):
            d.do("switch-branch")
            d.see("fix-rounding")
            d.type(to)
            d.key("enter")
            d.see("You have changes in 3 files")
            d.shot("switch-with-changes")
            d.press(how)
            d.see(f"Current branch: {to}")

        switch("gift-cards", "Bring them along")
        assert (r / "public/style.css").read_bytes() == css and (r / "src/coupon.ts").exists()
        switch("main", "Leave them here")
        d.see("Stashes, 1 stash")
        assert (r / "public/style.css").read_bytes() != css and not (r / "src/coupon.ts").exists()
        d.do("show-stashes")
        d.see("Changes on gift-cards")
        d.wait(lambda: ready(d, "Pop"), "the buttons")
        d.press("Pop", exact=True)
        d.see("Stash applied and removed")
        assert (r / "public/style.css").read_bytes() == css and (r / "src/coupon.ts").exists()


def test_put_aside_and_bring_back():
    with Desk() as d:
        r = demo.shop(d)
        demo.edit(r)
        read = lambda: {p: (r / p).read_bytes() if (r / p).exists() else None for p in ("public/style.css", "src/cart.ts", "src/coupon.ts")}
        before = read()
        d.start(r, wait="style.css")
        # Only what is ticked, with a name.
        d.click("coupon.ts")
        d.key("space")
        d.see("Commit 2 files")
        d.do("stash")
        d.see("Only what is ticked")
        d.shot("put-aside")
        d.type("Nicer cart")
        d.answer("Stash")
        d.see("Stashes, 1 stash")
        assert read()["src/coupon.ts"] == before["src/coupon.ts"] and read()["src/cart.ts"] != before["src/cart.ts"]
        d.git("add", "-A", cwd=r)
        d.git("commit", "-qm", "Add coupons", cwd=r)
        d.git("switch", "-qc", "other", cwd=r)
        d.see("Everything is committed")
        # Look first. Nothing changes.
        d.do("show-stashes")
        d.see("Nicer cart, main, just now")
        d.click("src/cart.ts")
        d.spot("Removes everything")
        d.shot("stash-inside")
        d.press("Apply", exact=True)
        d.see("Stash applied")
        assert read() == before
        d.see("Stashes, 1 stash")
        d.press("Undo", exact=True)
        d.see("Everything is as it was before")
        d.see("Everything is committed")
        d.do("show-stashes")
        d.see("Nicer cart, main")
        # Deleting asks, and can be undone.
        d.press("Delete\u2026", exact=True)
        d.see("These changes are in no commit")
        d.answer("Cancel")
        d.press("Delete\u2026", exact=True)
        d.answer("Delete")
        d.see("No stashes")
        d.gone("Pop")
        assert not d.git("stash", "list", cwd=r)
        d.press("Undo", exact=True)
        d.see("Nicer cart, main")
        d.wait(lambda: ready(d, "Pop"), "the buttons")
        d.press("Pop", exact=True)
        d.see("Stash applied and removed")
        d.gone("Stashes, 1 stash")
        assert read() == before
        # One file from its menu, and at once back again.
        d.click("cart.ts", button=3)
        d.click("Stash file")
        d.see("Stashes, 1 stash")
        assert read()["src/cart.ts"] != before["src/cart.ts"]
        d.press("Undo", exact=True)
        d.see("Stash applied and removed")
        assert read() == before


def test_look_inside_one_file():
    """The first file is shown without a click. With one file, a click on it
    would do nothing, as it is chosen already."""
    with Desk() as d:
        r = demo.shop(d)
        demo.write(r, "README.md", "# Coffee shop\n")
        d.start(r, wait="README.md")
        d.do("stash")
        d.see("Stash changes")
        d.answer("Stash")
        d.see("Stashes, 1 stash")
        d.do("show-stashes")
        d.wait(lambda: ready(d, "Pop"), "the buttons")
        d.see("Added line 1: # Coffee shop")


def windows(d, *names):
    want = sorted(f"{n} \u2013 Headrail" for n in names)
    d.wait(lambda: d.titles() == want, f"the windows {want}")


def test_several_windows():
    import json
    with Desk() as d:
        a, b, c = (demo.shop(d, n, server=False) for n in ("one", "two", "three"))
        d.start(a, wait="Current repo: one")
        d.again(b)
        windows(d, "one", "two")
        # A repo that is open already gets no second window, not even through one of its folders or a link.
        (d.dir / "home/link").symlink_to(b)
        for p in (b, b / "src", a / "src", d.dir / "home/link"):
            d.again(p)
        time.sleep(0.8)
        windows(d, "one", "two")
        # Two actions at the same moment. Each one stays in its own repo.
        demo.write(a, "a.txt", "from one\n")
        demo.write(b, "b.txt", "from two\n")
        points = lambda r: d.git("for-each-ref", "--format=%(refname)", "refs/headrail/checkpoint", cwd=r).count("\n")
        for _ in range(3):
            d.do("checkpoint", pause=0, window=1)
            d.do("checkpoint", pause=0, window=2)
            time.sleep(0.6)
        assert points(a) == 3 and points(b) == 3, (points(a), points(b))
        # An open question in one window does not stop the other one, and its answer stays there.
        d.do("discard-all", window=2)
        d.see("Discard the changes in 1 file?")
        d.do("stash", window=1)
        d.see("Stash changes")
        d.answer("Discard")
        d.wait(lambda: not (b / "b.txt").exists(), "the change in two to go")
        assert (a / "a.txt").read_text() == "from one\n"
        d.answer("Stash")
        d.wait(lambda: not (a / "a.txt").exists(), "the change in one to go")
        assert d.git("stash", "list", cwd=a) and not d.git("stash", "list", cwd=b)
        # The list of repos for a new window.
        d.config_file = d.dir / "home/.config/headrail/settings.json"
        d.again(c)
        windows(d, "one", "two", "three")
        d.do("close-window", window=2)
        windows(d, "one", "three")
        d.window = 3
        d.do("new-window")
        d.see("Open in a new window")
        d.shot("new-window")
        d.click("two", exact=True)
        windows(d, "one", "two", "three")
        d.window = 1
        # Quit remembers all of them.
        d.do("quit", window=1)
        d.wait_end()
        assert {pathlib.Path(w["repo"]).name for w in json.loads(d.config_file.read_text())["windows"]} == {"one", "two", "three"}
        d.start()
        windows(d, "one", "two", "three")
        # Closing windows one by one leaves only the last.
        d.do("close-window", window=1)
        time.sleep(2.2)
        d.do("close-window", window=2)
        time.sleep(2.2)
        left = d.titles()
        assert len(left) == 1, left
        d.do("close-window", window=3)
        d.wait_end()
        d.start()
        time.sleep(0.5)
        assert d.titles() == left, (d.titles(), left)


def test_quit_with_something_open():
    """Closing a window that shows a dialog only closes the dialog."""
    import json
    with Desk() as d:
        a, b = (demo.shop(d, n, server=False) for n in ("one", "two"))
        d.start(a, wait="Current repo: one")
        d.again(b)
        windows(d, "one", "two")
        d.do("about", window=1)
        d.see("About")
        d.do("settings", window=2)
        d.see("Settings")
        time.sleep(0.5)
        d.do("quit", window=2)
        d.wait_end()
        file = d.dir / "home/.config/headrail/settings.json"
        assert {pathlib.Path(w["repo"]).name for w in json.loads(file.read_text())["windows"]} == {"one", "two"}
        d.start()
        windows(d, "one", "two")


def test_a_closed_window_leaves_nothing_behind():
    import collections, json
    with Desk() as d:
        a, b = (demo.shop(d, n, server=False) for n in ("one", "two"))
        demo.edit(b)
        d.start(a, wait="Current repo: one")
        for i in range(4):
            d.again(b)
            windows(d, "one", "two")
            d.do("show-history", window=i + 2)
            d.do("show-changes", window=i + 2)
            d.do("discard-all", window=i + 2)
            d.see("Discard the changes in 3 files?")
            d.press("Cancel", exact=True)
            time.sleep(0.4)
            d.do("close-window", window=i + 2)
            windows(d, "one")
            size = json.loads((d.dir / "home/.config/headrail/settings.json").read_text())
            assert (size["width"], size["height"]) == d.size, "the next window has another size"
        time.sleep(1)
        alive = collections.Counter(p[6] for p in d.places() if p[0] == "Alive")
        assert set(alive.values()) == {1}, alive


def test_a_question_and_undo_stay_with_their_repo():
    with Desk() as d:
        a, b = (demo.shop(d, n, server=False) for n in ("one", "two"))
        for r in (a, b):
            demo.edit(r)
        d.config(repos=[str(a), str(b)])
        d.start(a, wait="Current repo: one")
        before = (b / "public/style.css").read_bytes()
        d.do("discard-all")
        d.answer("Discard")
        d.see("Changes discarded")
        # The same window shows the other repo now. The Undo of the first one is gone.
        d.do("switch-repo")
        d.click("two")
        d.see("Current repo: two")
        # It fades out, and does nothing for another repo even while it does.
        d.gone("Undo", role="button", exact=True)
        assert (b / "public/style.css").read_bytes() == before
        # The folder of an open repo goes away while a question is open.
        d.do("discard-all")
        d.see("Discard the changes in 3 files?")
        b.rename(b.with_name("moved"))
        d.do("refresh")
        d.see("This folder is gone")
        d.gone("Discard the changes in 3 files?")
        assert (b.with_name("moved") / "public/style.css").read_bytes() == before


def hook(d, file, cwd, prompt="SECRET-PROMPT"):
    """Does what an agent does before a prompt: runs each command with a shell and the prompt as JSON."""
    import json, subprocess
    out = []
    if not file.exists():
        return out
    for g in json.loads(file.read_text()).get("hooks", {}).get("UserPromptSubmit", []):
        for h in g["hooks"]:
            t = time.time()
            r = subprocess.run(h["command"], shell=True, cwd=cwd, env=d.env, input=json.dumps({"prompt": prompt, "cwd": str(cwd)}), capture_output=True, text=True, timeout=h.get("timeout", 60))
            assert (r.returncode, r.stdout, r.stderr) == (0, "", ""), r
            out.append(time.time() - t)
    return out


def test_checkpoints_when_an_agent_starts():
    import json
    with Desk() as d:
        a, b = (demo.shop(d, n, server=False) for n in ("one", "two"))
        home = d.dir / "home"
        (home / ".claude").mkdir()
        (home / ".codex").mkdir()
        codex, claude = home / ".codex/hooks.json", a / ".claude/settings.local.json"
        mine = '{\n    "hooks": {"Stop": [{"hooks": [{"type": "command", "command": "say done"}]}]}\n}\n'
        codex.write_text(mine)
        points = lambda r: d.git("for-each-ref", "--format=%(contents:subject)", "refs/headrail/checkpoint", cwd=r).split("\n")[:-1]
        d.start(a, wait="Current repo: one")
        d.do("agent-checkpoints")
        d.see("Checkpoints for your agent")
        d.shot("agent-off")
        assert codex.read_text() == mine and not claude.exists()
        d.click("Its settings for this folder")
        d.see("new file")
        d.click("Its settings for all projects")
        d.see("everything else in it stays")
        d.shot("agent-on")
        # Looking at the change has written nothing yet.
        assert codex.read_text() == mine and not claude.exists()
        d.press("Save", exact=True)
        d.see("One more step in Codex")
        d.shot("agent-codex")
        d.press("Close", exact=True) if d.find("Close", "button", exact=True) else d.key("esc")
        assert "say done" in codex.read_text()
        assert ".claude" not in d.git("status", "--porcelain", "-uall", cwd=a).replace(".gitignore", "")
        # Both agents start in both repos. Only the chosen one gets checkpoints.
        assert len(hook(d, claude, a)) == 1 and points(a) == ["Before Claude Code"]
        demo.write(a, "a.txt", "1\n")
        assert len(hook(d, codex, a / "src")) == 1 and points(a) == ["Before Claude Code", "Before Codex"]
        hook(d, codex, b)
        hook(d, codex, home)
        assert not points(b)
        # Nothing changed: no new one. A huge prompt does no harm.
        hook(d, claude, a, "SECRET-PROMPT" * 100_000)
        assert len(points(a)) == 2
        # The prompt is nowhere: not in git, not in Headrail's own files.
        found = subprocess.run(["grep", "-rlaF", "SECRET-PROMPT", str(d.dir)], capture_output=True, text=True).stdout
        assert not found, found
        assert b"SECRET" not in subprocess.run(["git", "cat-file", "--batch-all-objects", "--batch"], cwd=a, env=d.env, capture_output=True, check=True).stdout
        # The app shows them by agent and time.
        d.do("show-review")
        d.click("last commit", exact=True)
        d.see("Before Claude Code")
        d.shot("agent-points")
        d.key("esc")
        # A second repo needs no new entry in Codex, so no new approval either.
        text = codex.read_text()
        d.again(b)
        windows(d, "one", "two")
        d.do("agent-checkpoints", window=2)
        d.wait(lambda: len(d.all("Codex", "switch")) or d.all("Codex"), "the form")
        d.window = 2
        d.click("Its settings for all projects")
        d.press("Save", exact=True)
        d.gone("Checkpoints for your agent")
        assert codex.read_text() == text
        hook(d, codex, b)
        assert points(b) == ["Before Codex"]
        # Off in one repo leaves the other. Off in both leaves the file as it was.
        d.do("agent-checkpoints")
        d.see("Checkpoints for your agent")
        d.click("Its settings for all projects")
        d.press("Save", exact=True)
        d.gone("Checkpoints for your agent")
        assert codex.read_text() == text
        d.do("close-window")
        windows(d, "one")
        d.window = 1
        d.do("agent-checkpoints")
        d.see("Checkpoints for your agent")
        d.click("Its settings for this folder")
        d.click("Its settings for all projects")
        d.see("goes away, because it holds nothing else")
        d.press("Save", exact=True)
        d.gone("Checkpoints for your agent")
        assert codex.read_text() == mine and not claude.exists()
        kept = sorted(f.name.split("-", 2)[2] for f in (home / ".local/state/headrail/settings-backups").iterdir())
        assert kept == ["gitignore", "hooks.json", "hooks.json", "settings.local.json"], kept


def as_perch_left_it(d, repo):
    """Until 0.1.0-alpha the app was called Perch. Gives everything the names from then."""
    home = d.dir / "home"
    for l in d.git("for-each-ref", "--format=%(refname)", "refs/headrail/", "refs/headrail-deleted/", cwd=repo).split():
        id = d.git("rev-parse", l, cwd=repo).strip()
        if l.startswith("refs/headrail/"):
            old = d.git("cat-file", "commit", l, cwd=repo).replace("\nheadrail: {", "\nperch: {").replace("Headrail <headrail@localhost>", "Perch <perch@localhost>")
            (d.dir / "commit").write_text(old)
            id = d.git("hash-object", "-t", "commit", "-w", str(d.dir / "commit"), cwd=repo).strip()
        d.git("update-ref", l.replace("refs/headrail", "refs/perch"), id, cwd=repo)
        d.git("update-ref", "-d", l, cwd=repo)
    (home / ".config/headrail").rename(home / ".config/perch")
    (home / ".local/state/headrail").rename(home / ".local/state/perch")


def test_everything_from_perch_is_still_there():
    """Settings, checkpoints, deleted branches, copies for agents and the entries in their settings."""
    import json
    with Desk() as d:
        sample.fake_agents(d)
        r, other = demo.shop(d), demo.shop(d, "other", server=False)
        home = d.dir / "home"
        (home / ".codex").mkdir(exist_ok=True)
        (home / ".claude").mkdir(exist_ok=True)
        codex, claude = home / ".codex/hooks.json", r / ".claude/settings.local.json"
        mine = '{\n    "hooks": {"Stop": [{"hooks": [{"type": "command", "command": "say done"}]}]}\n}\n'
        codex.write_text(mine)
        # The copies of Perch were in this folder. Git writes down the real one.
        share = home / ".local/share"
        (share / "perch-git").mkdir(parents=True)
        (share / "headrail").symlink_to(share / "perch-git")
        d.start(other, wait="Current repo: other")
        d.stop_app()
        d.start(r, wait="Current repo: tea-shop")
        d.do("agent-checkpoints")
        d.see("Checkpoints for your agent")
        d.click("Its settings for this folder")
        d.click("Its settings for all projects")
        d.see("everything else in it stays")
        d.press("Save", exact=True)
        d.see("One more step in Codex")
        d.press("Close", exact=True) if d.find("Close", "button", exact=True) else d.key("esc")
        demo.write(r, "notes.txt", "from the time of Perch\n")
        assert len(hook(d, claude, r)) == 1
        d.do("add-agent")
        d.see("Each agent gets its own copy")
        d.answer("Add")
        d.see("No changes yet")
        top = next((share / "perch-git/workspaces").iterdir())
        d.wait(lambda: (top / "codex/README.md").exists() and (top / "claude/README.md").exists(), "the copies")
        demo.write(top / "claude", "by-claude.txt", "1\n")
        d.see("by-claude.txt")
        d.stop_app()
        (share / "headrail").unlink()
        as_perch_left_it(d, r)
        gone = str(home / ".local/bin/perch-git")
        for f in (codex, claude):
            text = f.read_text()
            assert text.count(str(d.binary)) == 1
            f.write_text(text.replace(str(d.binary), gone))
        old = {f: f.read_bytes() for f in (home / ".config/perch").iterdir()}
        kept = {str(f): f.read_bytes() for f in top.rglob("*") if f.is_file()}

        # The first start of Headrail, without a word about the repo.
        d.start(config=False)
        d.see("Current repo: tea-shop")
        now = json.loads((home / ".config/headrail/settings.json").read_text())
        assert {pathlib.Path(p).name for p in now["repos"]} == {"tea-shop", "other"}
        assert now["theme"] == d.scheme and now["agent_checkpoints"]
        assert {f: f.read_bytes() for f in (home / ".config/perch").iterdir()} == old
        # The copies with their work, and a new one does not take a name that is in use.
        d.do("show-agents")
        d.see("by-claude.txt")
        assert {str(f): f.read_bytes() for f in top.rglob("*") if f.is_file()} == kept
        d.shot("from-perch-agents")
        # The checkpoint, and the entries that start a program that is gone.
        d.do("show-review")
        d.see("still starts Perch")
        d.shot("from-perch-review")
        hook(d, claude, r)
        d.do("agent-checkpoints")
        d.see("Checkpoints for your agent")
        d.shot("from-perch-hooks")
        d.press("Save", exact=True)
        d.see("One more step in Codex")
        d.press("Close", exact=True) if d.find("Close", "button", exact=True) else d.key("esc")
        for f in (codex, claude):
            assert gone not in f.read_text() and f.read_text().count("checkpoint --agent") == 1
        d.gone("still starts Perch")
        demo.write(r, "notes.txt", "later\n")
        points = lambda name: d.git("for-each-ref", "--format=%(contents:subject)", f"refs/{name}/checkpoint", cwd=r).splitlines()
        hook(d, claude, r)
        assert (points("perch").count("Before Claude Code"), points("headrail").count("Before Claude Code")) == (1, 1)
        # Off removes them, also an old one.
        for f in (codex, claude):
            f.write_text(f.read_text().replace(str(d.binary), gone))
        d.do("agent-checkpoints")
        d.see("Checkpoints for your agent")
        d.click("Its settings for this folder")
        d.click("Its settings for all projects")
        d.see("goes away, because it holds nothing else")
        d.press("Save", exact=True)
        d.gone("Checkpoints for your agent")
        assert codex.read_text() == mine and not claude.exists()


def test_review_an_agent():
    with Desk() as d:
        r = demo.shop(d)
        demo.write(r, "notes.txt", "my own notes, never committed\n")
        d.start(r, wait="notes.txt")
        d.do("show-review")
        d.see("Since last commit")
        d.shot("review-start")
        status = d.git("status", "--porcelain", "-uall", cwd=r)
        d.press("Save new checkpoint")
        d.see("Checkpoint saved")
        d.see("Nothing has changed since the checkpoint")
        d.shot("review-waiting")
        assert d.git("status", "--porcelain", "-uall", cwd=r) == status
        demo.agent(r)
        d.see("0 of 4 reviewed")
        d.see("Adds zod")
        d.shot("review-dependency")
        d.click("cart.test.ts")
        d.see("Test deleted")
        d.see("\u201cnever charges a negative total\u201d is gone. A missing test can hide a problem instead of fixing it.")
        d.shot("review-deleted-test")
        d.click("discount.ts")
        d.see("A secret API key")
        d.shot("review-secret")
        # Mark a file, and see it come back when the agent touches it again.
        d.click("package.json")
        d.see("Adds zod")
        d.click("Mark reviewed", exact=True)
        d.see("1 of 4 reviewed")


def test_very_narrow_window():
    """480 is the smallest width that the window asks for, so all must fit into it."""
    with Desk(size=(480, 640)) as d:
        r = demo.shop(d)
        for step in [s for _, s in demo.agent_steps(r)]:
            step()
        d.start(r, wait="cart.ts")
        for view in ("show-review", "show-history", "show-recover", "show-changes"):
            d.do(view, pause=0.6)
            least = next(p[3:5] for p in d.places() if p[0] == "Smallest")
            assert least[0] <= 480 and least[1] <= 480, f"{view} needs {least}"
        # One panel at a time: a click shows the file that was clicked, and Escape goes back.
        for view, name, text in (("show-changes", "src/cart.ts", "discount"), ("show-review", "tests/cart.test.ts", "never charges")):
            d.do(view, pause=0.5)
            d.click(name)
            d.see(text)
            d.gone("Filter files")
            least = next(p[3:5] for p in d.places() if p[0] == "Smallest")
            assert least[0] <= 480, f"the diff in {view} needs {least}"
            d.key("esc")
            d.see(name + ",", role="list item")
        d.do("show-changes")
        # A message is all there, below the commit button.
        d.do("discard-all")
        d.answer("Discard")
        d.see("Changes discarded")
        time.sleep(0.6)
        _, y, _, _ = d.spot("Commit to main", exact=True)
        for text in ("Changes discarded", "Undo"):
            tx, ty, tw, th = d.spot(text, "Label", exact=True)
            assert ty > y + 26 and tx >= 0 and tx + tw <= 480, (text, tx, ty, tw, th, y)
        d.click("Undo", "Label", exact=True)
        d.see("Restored")


def test_very_low_window():
    """510 is the smallest height. The first page can be used with the keyboard,
    which also scrolls to what does not fit."""
    with Desk(size=(900, 510)) as d:
        least = lambda: next(p[4] for p in d.places() if p[0] == "Smallest")
        r = demo.shop(d)
        d.start()
        d.see("A folder on this computer")
        assert least() <= 510, f"the first page needs {least()}"
        for _ in range(8):
            d.key("tab")
            if next(p[6] for p in d.places() if p[0] == "Focus") == "GtkButton":
                break
        d.key("down")
        d.key("down")
        time.sleep(0.5)
        x, y, w, h = d.spot("Create\u2026", exact=True)
        assert y + h < 500, (y, h)
        d.shot("first-page-low")
        d.key("enter")
        d.see("Add a README file")
        d.key("esc")
        d.again(r)
        d.see("No changes")
        # Everything that can be below the list at once.
        demo.edit(r)
        d.see("3 changed files")
        d.do("stash")
        d.see("Stash changes")
        d.answer("Stash")
        d.see("Stashes, 1 stash")
        demo.edit(r)
        d.see("3 changed files")
        commit(d, "All of it")
        d.see("Committed", exact=True)
        time.sleep(0.5)
        assert least() <= 510, f"no changes, with all lines, needs {least()}"
        demo.write(r, "more.txt", "more\n")
        d.see("more.txt")
        assert least() <= 510, f"changes, with all lines, need {least()}"
        x, y, w, h = d.spot("Commit 1 to main")
        assert y + h <= 510, (y, h)


def test_scrolled_text_is_not_covered():
    """GTK marks a scrolled list with the class "top", which once was ours too."""
    with Desk() as d:
        r = demo.shop(d)
        demo.write(r, "long.txt", "".join(f"line {i}\n" for i in range(200)))
        d.start(r, wait="long.txt")
        d.click("long.txt")
        d.see("Added line 1")
        d.x.scroll(800, 500, 10)
        time.sleep(0.8)
        x, y, w, h = next(p[1:5] for p in d.places() if p[0] == "GtkListView" and p[1] > 400)
        f = d.shot("scrolled")
        # Every row has a number, so there are letters right below the header.
        n = subprocess.run(["magick", str(f), "-crop", f"200x40+{x + 20}+{y}", "-format", "%k", "info:"], capture_output=True, text=True, check=True).stdout
        assert int(n) > 8, "something covers the first lines"


def test_undo_keeps_what_was_typed():
    with Desk() as d:
        r = demo.shop(d, server=False)
        d.start(r, wait="No changes")
        d.do("commit-message")
        d.type("my new idea")
        d.do("undo-commit")
        d.see("Undid the commit")
        assert d.text_of("Commit message, summary") == "my new idea"
        assert "Explain how to run it" in d.text_of("Commit message, description")


def test_fast_typing_picks_the_right_branch():
    """Enter right after the last letter, as fast as someone who knows the name."""
    with Desk() as d:
        r = demo.shop(d)
        d.start(r, wait="Current branch: main")
        for name, letters in (("fix-rounding", "fix"), ("gift-cards", "gift"), ("main", "mai")):
            d.do("switch-branch")
            d.see("gift-cards", role="label", exact=True)
            time.sleep(0.3)
            for c in letters:
                d.x.char(c)
            d.key("enter")
            d.see(f"Current branch: {name}")
            time.sleep(0.3)


def test_history_by_key_selects_no_text():
    with Desk() as d:
        d.start(demo.shop(d, server=False), wait="No changes")
        d.do("commit-message")
        d.key("ctrl+4")
        d.see("Explain how to run it")
        time.sleep(0.5)
        assert next(p[6] for p in d.places() if p[0] == "Focus") == "GtkToggleButton"
        # And a plain title when there is no server at all.
        d.do("pull")
        d.see("Not on the server")


def letters(scale):
    with Desk(size=(1180 * scale, 760 * scale), scale=scale) as d:
        d.start(demo.shop(d), wait="No changes")
        return next(p[6] for p in d.places() if p[0] == "Letters")


def test_letters_are_whole_on_a_scaled_screen():
    """With OpenGL, GTK cuts off the top of hinted letters there. Not every test
    machine has OpenGL, so look at the setting that prevents it."""
    assert letters(2) == "not hinted"


def test_letters_follow_the_desktop_without_scaling():
    assert letters(1) == "hinted"


def test_no_specks_of_old_text():
    """On screens with double resolution, parts of old numbers once stayed visible."""
    with Desk(size=(2560, 1296), scale=2) as d:
        r = demo.shop(d)
        d.start(r, wait="Everything is committed")
        d.do("show-review")
        # One file after the other, so that the longer one is on the screen first.
        for _, step in demo.agent_steps(r):
            step()
            time.sleep(0.6)
        d.see("0 of 4 reviewed")
        d.x.move(1400, 1200)
        time.sleep(0.5)
        d.click("cart.test.ts")
        d.see("is gone. A missing test")
        d.x.move(1400, 1200)
        time.sleep(0.5)
        f = d.shot("specks")
        # The space below the last line of the shorter file.
        n = subprocess.run(["magick", str(f), "-crop", "1500x400+1010+760", "-format", "%k", "info:"], capture_output=True, text=True, check=True).stdout
        assert n == "1", f"{n} colours where nothing should be"


def test_the_list_keeps_its_width_through_a_small_window():
    """A tiling desktop makes windows small all the time. That is not a choice of the user."""
    import json
    with Desk(size=(1200, 760)) as d:
        r = demo.shop(d)
        (r / "README.md").write_text("Something else\n")
        d.start(r, wait="1 changed file")
        wide = lambda: next((p[3] for p in d.places() if p[0].endswith("ListView") and p[3] > 100), 0)
        want = wide()
        # The end of the list, which can be dragged.
        x, y, w, h = next(p[1:5] for p in d.places() if p[0].endswith("ListView") and p[3] > 100)
        d.x.drag(x + w + 1, 400, x + w + 41, 400, lambda: None)
        time.sleep(0.4)
        # The pointer may land one pixel further.
        mine = wide()
        assert 40 <= mine - want <= 41, (mine, want)
        for size in ((880, 700), (480, 600)):
            d.x.fill(*size)
            time.sleep(0.6)
        d.x.fill(1200, 760)
        d.wait(lambda: wide() == mine, "the width from before")
        d.x.fill(700, 600)
        time.sleep(0.5)
        d.key("ctrl+q")
        d.app.wait(8)
        size = json.loads((d.dir / "home/.config/headrail/settings.json").read_text())["sidebar"]
        assert size == mine, (size, mine)


def test_no_specks_in_a_narrow_window():
    """The same with letters that stand between two pixels, and lines that break."""
    with Desk(size=(480, 700)) as d:
        f = d.dir / "home/.config/gtk-4.0/settings.ini"
        f.parent.mkdir(parents=True)
        f.write_text("[Settings]\ngtk-font-rendering=manual\ngtk-hint-font-metrics=false\n")
        r = sample.shop(d)
        d.start(r, wait="No changes")
        d.do("checkpoint")
        d.see("Nothing has changed since the checkpoint")
        sample.agent(r)
        d.see("0 of 4 reviewed")
        d.click("package.json", exact=True)
        d.see("Adds zod")
        d.click("Mark reviewed", exact=True)
        time.sleep(0.4)
        d.press("Back to the list (Esc)")
        d.see("1 of 4 reviewed")
        d.click("tests/cart.test.ts")
        d.see("is gone. A missing test")
        d.x.move(5, 5)
        f = d.shot("specks-narrow")
        n = subprocess.run(["magick", str(f), "-crop", "420x160+50+440", "-format", "%k", "info:"], capture_output=True, text=True, check=True).stdout
        assert n == "1", f"{n} colours where nothing should be"


def test_review_marks_and_restore():
    with Desk() as d:
        r = demo.shop(d)
        demo.write(r, "notes.txt", "my own notes, never committed\n")
        d.start(r, wait="notes.txt")
        d.do("checkpoint")
        d.see("Nothing has changed since the checkpoint")
        files = lambda: {str(p.relative_to(r)): p.read_bytes() for p in r.rglob("*") if p.is_file() and ".git/" not in str(p)}
        before = files()
        demo.agent(r)
        d.see("0 of 4 reviewed")
        for n in range(1, 5):
            d.do("mark-reviewed")
            d.see("All 4 reviewed" if n == 4 else f"{n} of 4 reviewed")
        d.shot("review-done")
        # Marks survive a restart.
        d.app.terminate()
        d.app.wait()
        d.start(wait="notes.txt")
        d.do("show-review")
        d.see("All 4 reviewed")
        demo.write(r, "src/discount.ts", (r / "src/discount.ts").read_text() + "\nexport const late = true;\n")
        d.see("3 of 4 reviewed")
        # Commits by the agent change nothing about the comparison.
        d.git("add", "-A", cwd=r)
        d.git("commit", "-qm", "agent", cwd=r)
        d.see("3 of 4 reviewed")
        d.click("cart.test.ts")
        d.see("is gone. A missing test")
        # One click puts it back, one more brings the agent's version again.
        agents = (r / "tests/cart.test.ts").read_bytes()
        d.click("Restore file")
        d.see("Restored 1 file")
        assert (r / "tests/cart.test.ts").read_bytes() == before["tests/cart.test.ts"]
        d.press("Undo", exact=True)
        d.see("cart.test.ts")
        assert (r / "tests/cart.test.ts").read_bytes() == agents
        d.click("cart.test.ts")
        d.see("is gone. A missing test")
        d.do("restore-file")
        d.see("Restored 1 file")
        assert (r / "tests/cart.test.ts").read_bytes() == before["tests/cart.test.ts"]
        assert (r / "src/discount.ts").exists()
        d.do("restore-all")
        d.see("Go back to")
        d.shot("restore-all")
        d.answer("Restore all")
        d.see("Nothing has changed since the checkpoint")
        assert files() == before
        d.see("Restored 3 files")
        d.press("Undo", exact=True)
        d.see("discount.ts")
        assert (r / "src/discount.ts").exists() and (r / "notes.txt").exists()
        d.do("saved-states")
        d.see("Saved by you on main")
        d.shot("saved-states")


def test_a_click_while_files_change_counts():
    """The list used to go back to the file on the screen if a refresh came
    before the diff of the clicked one was there."""
    with Desk() as d:
        r = demo.shop(d)
        d.env["HEADRAIL_TEST_SLOW_DIFF"] = "1500"
        d.start(r, wait="No changes")
        d.do("checkpoint")
        d.see("Nothing has changed since the checkpoint")
        demo.write(r, "a.txt", "a\n")
        demo.write(r, "b.txt", "b\n")
        d.see("0 of 2 reviewed")
        for i, view in enumerate(("show-review", "show-changes")):
            d.do(view)
            d.see("Line 1")
            x, y, w, h = d.spot("b.txt", exact=True)
            d.x.click(x + w // 2, y + h // 2)
            demo.write(r, "c.txt", f"{i}\n") if i else demo.write(r, "a.txt", "a\na\n")
            time.sleep(1)
            row = d.see("b.txt", role="list item")
            assert row.get_state_set().contains(d.Atspi.StateType.SELECTED), f"{view}: the click was lost"
            time.sleep(1.5)
            assert row.get_state_set().contains(d.Atspi.StateType.SELECTED), f"{view}: the click was lost later"


def test_a_double_click_on_undo_undoes_once():
    with Desk() as d:
        r = demo.shop(d)
        demo.edit(r)
        files = lambda: {str(p.relative_to(r)): p.read_bytes() for p in r.rglob("*") if p.is_file() and ".git/" not in str(p)}
        before = files()
        d.start(r, wait="style.css")
        d.do("discard-all")
        d.see("Your files go back")
        d.answer("Discard")
        d.see("No changes")
        assert files() != before
        time.sleep(0.4)
        x, y, w, h = d.spot("Undo", exact=True)
        for _ in range(3):
            d.x.click(x + w // 2, y + h // 2)
        d.see("Restored")
        time.sleep(1.5)
        assert files() == before, "the second click took it back"
        # Two more would cancel each other out, so count them.
        points = d.git("for-each-ref", "--format=%(contents:subject)", "refs/headrail/recovery", cwd=r)
        assert points.count("Before going back") == 1, points
        # A moment later the button of the new message works.
        d.click("Undo", exact=True)
        d.see("No changes")
        assert files() != before


def test_an_old_undo_goes_away():
    """The Undo of an earlier step must never be there while a new step runs."""
    with Desk() as d:
        r = demo.shop(d)
        d.start(r, wait="No changes")
        d.do("checkpoint")
        d.see("Nothing has changed since the checkpoint")
        demo.agent(r)
        d.spot("0 of 4 reviewed")
        d.click("cart.test.ts")
        d.see("is gone. A missing test")
        d.click("Restore file")
        d.see("Restored 1 file")
        d.wait(lambda: d.all("Undo", "button", exact=True), "Undo")
        # A program that starts slowly keeps the next step busy for a while.
        slow = d.dir / "slow"
        d.git("config", "--global", "core.hooksPath", str(slow), cwd=r)
        slow.mkdir()
        (slow / "pre-commit").write_text(f"#!/bin/sh\nwhile [ ! -e '{slow}/go' ]; do sleep 0.1; done\n")
        (slow / "pre-commit").chmod(0o755)
        commit(d, "Slow")
        d.see("Committing")
        time.sleep(0.5)
        assert not d.all("Undo", "button", exact=True), "the old Undo is still there"
        (slow / "go").touch()
        d.wait(lambda: d.all("Committed", exact=True), "the commit", 10)
        assert d.git("status", "--porcelain", cwd=r) == "", "the old Undo did something"


def test_history():
    with Desk() as d:
        r = demo.shop(d)
        d.git("switch", "-q", "gift-cards", cwd=r)
        demo.write(r, "gift.txt", "gift\n")
        d.git("add", "-A", cwd=r)
        d.git("commit", "-qm", "Add gift cards", cwd=r)
        d.git("switch", "-q", "main", cwd=r)
        d.start(r, wait="Everything is committed")
        d.do("show-history")
        d.see("Explain how to run it")
        d.see("Added line 7")
        d.click("Test the cart")
        d.see("The negative total happened to a real customer")
        d.see("cart.test.ts")
        d.shot("history")
        d.do("filter")
        d.type("whole cents")
        d.gone("Test the cart, Sam Doe")
        d.see("Count money in whole cents, Sam Doe")
        d.see("money.ts")
        d.shot("history-search")
        # Also by the name of a file, which no message has.
        d.key("ctrl+a")
        d.type("cart.test")
        d.see("Test the cart, Sam Doe")
        d.gone("Count money in whole cents, Sam Doe")
        d.key("ctrl+a")
        d.type("whole cents")
        d.see("Count money in whole cents, Sam Doe")
        d.type(" zzz")
        d.see("Nothing found")
        for _ in range(16):
            d.key("backspace")
        d.see("Explain how to run it, Sam Doe")
        # Take back the newest commit with a new one.
        d.do("revert")
        d.see("The old commit stays in the history")
        d.press("Make the commit")
        d.see("Made a commit that takes it back")
        assert "Run it" not in (r / "README.md").read_text()
        d.see("Revert ")
        # What is not pushed is a group of its own.
        d.see("not pushed")
        d.spot("Not pushed", exact=True)
        d.spot("On origin", exact=True)

        # Copy a commit from another branch.
        d.do("history-branch")
        d.see("Show the commits of")
        d.type("gift")
        d.key("enter")
        d.see("Add gift cards, Sam Doe")
        d.do("cherry-pick")
        d.press("Copy it")
        d.see("Copied to")
        assert (r / "gift.txt").exists()
        d.do("tag")
        d.see("Give this commit a tag")
        d.type("v2.0.0")
        d.shot("tag")
        d.press("Create tag")
        d.see("Tag created")
        assert "v2.0.0" in d.git("ls-remote", "--tags", "origin", cwd=r)
        d.see("v2.0.0")


def test_graph_of_all_branches():
    with Desk() as d:
        r = demo.shop(d)
        for n, start in (("gift", "main~2"), ("search", "main~1"), ("fix", "main")):
            d.git("switch", "-qc", n, start, cwd=r)
            for i in (1, 2):
                demo.write(r, f"{n}{i}.txt", f"{n}\n")
                d.git("add", "-A", cwd=r)
                d.git("commit", "-qm", f"Work on {n} {i}", cwd=r)
        d.git("switch", "-q", "main", cwd=r)
        d.git("merge", "-q", "--no-ff", "-m", "Join gift", "gift", cwd=r)
        d.git("merge", "-q", "--no-ff", "-m", "Join search", "search", cwd=r)
        d.start(r, wait="Everything is committed")
        d.do("show-history")
        d.see("Join search")
        d.gone("Work on fix 2, Sam Doe")
        d.click("All branches", exact=True)
        d.see("Work on fix 2, Sam Doe")
        d.see("branch fix")
        d.see("current branch main")
        d.see("on the server origin/main")
        d.see("joins branches")
        d.click("Join gift", exact=True)
        d.see("joins branches")
        d.shot("graph")
        # By keyboard, down the list.
        d.key("down")
        time.sleep(0.4)
        # A branch that moves while the graph is on show.
        d.git("branch", "late", "fix~1", cwd=r)
        d.do("refresh")
        d.see("branch late")
        d.do("filter")
        d.type("work on fix")
        d.gone("Join gift, Sam Doe")
        d.see("Work on fix 1, Sam Doe")
        d.shot("graph-search")
        for _ in range(11):
            d.key("backspace")
        d.see("Join gift, Sam Doe")
        # A commit of another branch can be copied right here, one of this branch not.
        d.click("Work on fix 1", exact=True)
        d.do("cherry-pick")
        d.press("Copy it", exact=True)
        d.wait(lambda: (r / "fix1.txt").exists(), "the copied commit")
        d.click("Work on gift 1", exact=True)
        d.do("cherry-pick")
        d.see("Nothing to copy")
        d.key("esc")
        # Cleaning up asks git what is below a commit, not the list.
        d.click("Join search", exact=True)
        d.do("combine")
        d.see("joins")
        d.key("esc")
        d.key("ctrl+shift+l")
        d.gone("Work on fix 2, Sam Doe")
        d.see("Join search")


def test_move_commits_from_history():
    with Desk() as d:
        r = demo.shop(d)
        for n in ("alpha", "beta", "gamma"):
            demo.write(r, f"{n}.txt", f"{n}\n")
            d.git("add", "-A", cwd=r)
            d.git("commit", "-qm", f"Add {n}", cwd=r)
        d.start(r, wait="Everything is committed")
        d.do("show-history")
        # Nobody may change what is on the server.
        d.click("Serve the cart", exact=True)
        d.see("Added line")
        d.gone("Move to branch")
        d.click("Add beta", exact=True)
        d.press("Move to branch", exact=True)
        d.spot("Commits to move, from the newest")
        # The chosen one and the one above it. The cursor is in the field.
        d.wait(lambda: d.find("Move 2 commits", "button", exact=True), "the button")
        time.sleep(0.3)
        d.shot("move-to-branch")
        d.type("greek")
        d.wait(lambda: ready(d, "Move 2 commits"), "the button")
        d.press("Move 2 commits", exact=True)
        log = lambda b: d.git("log", "--format=%s", f"origin/main..{b}", cwd=r).split("\n")[:-1]
        d.wait(lambda: log("main") == ["Add alpha"], "the moved commits")
        assert log("greek") == ["Add gamma", "Add beta", "Add alpha"]


def test_clean_up_commits():
    with Desk() as d:
        r = demo.shop(d)
        for n in ("alpha", "beta", "gamma", "delta"):
            demo.write(r, f"{n}.txt", f"{n} 1\n{n} 2\n")
            demo.write(r, f"docs/{n}.md", f"# {n}\n")
            d.git("add", "-A", cwd=r)
            d.git("commit", "-qm", f"Add {n}", cwd=r)
        demo.write(r, "public/style.css", "/* not committed */\n")
        log = lambda: d.git("log", "--format=%s", "origin/main..", cwd=r).split("\n")[:-1]
        head = lambda: d.git("rev-parse", "HEAD", cwd=r)
        start, tree = head(), d.git("rev-parse", "HEAD^{tree}", cwd=r)
        want = lambda *names: d.wait(lambda: log() == [f"Add {n}" for n in names], f"{names}, not {log()}")

        def undo():
            d.press("Undo", exact=True)
            d.wait(lambda: head() == start, "the old commits")
            d.see("Your commits are as they were before")
            d.wait(lambda: d.spot("Add delta", exact=True)[1] < d.spot("Add alpha", exact=True)[1], "the old list")

        d.start(r, wait="1 changed file")
        d.do("show-history")
        d.see("Add delta")
        # Drag to another place, shown by a line.
        d.drag("Add delta", "Add beta", at=0.95, shot="drag-between")
        want("gamma", "beta", "delta", "alpha")
        d.see("Commit moved. Your files are the same.")
        undo()
        d.drag("Add alpha", "Add delta", at=0.05)
        want("alpha", "delta", "gamma", "beta")
        undo()
        # Between two rows, where there is no text.
        d.drag("Add alpha", "Add gamma", at=-0.2)
        want("delta", "alpha", "gamma", "beta")
        undo()
        # Too high: the search field must not take it for text.
        x, y, w, h = d.spot("Add alpha", exact=True)
        sx, sy, sw, sh = d.spot("Message, author, hash or file")
        d.x.drag(x + 20, y + h // 2, sx + sw // 2, sy + sh // 2, lambda: None)
        time.sleep(0.6)
        want("delta", "gamma", "beta", "alpha")
        assert not d.find("Nothing found")
        # Below the last one that may move, and not further.
        d.drag("Add delta", "Explain how to run it", at=0.05)
        want("gamma", "beta", "alpha", "delta")
        undo()
        # The same on the line that says where the pushed ones begin, and at the other end.
        d.drag("Add delta", "On origin", at=0.5)
        want("gamma", "beta", "alpha", "delta")
        undo()
        d.drag("Add alpha", "Not pushed", at=0.5)
        want("alpha", "delta", "gamma", "beta")
        undo()
        d.drag("Add delta", "Serve the cart", at=0.5)
        assert head() == start
        # One that is on the server does not move, and Headrail says why.
        d.drag("Explain how to run it", "Add gamma", at=0.05)
        d.see("This commit is on the server already")
        assert head() == start
        # Drop one onto another.
        d.drag("Add delta", "Add alpha", at=0.5, shot="drag-onto")
        d.see("Squash two commits")
        d.shot("combine")
        d.press("Squash", exact=True)
        want("gamma", "beta", "alpha")
        assert d.git("log", "-1", "--format=%B", "HEAD~2", cwd=r).split() == "Add alpha Add delta".split()
        undo()
        # The same by keyboard.
        d.click("Add gamma")
        d.key("alt+up")
        want("gamma", "delta", "beta", "alpha")
        d.see("Commit moved")
        time.sleep(0.4)
        d.key("alt+down")
        want("delta", "gamma", "beta", "alpha")
        d.see("Commit moved")
        time.sleep(0.4)
        d.key("f2")
        d.spot("Reword", exact=True, last=True)
        d.key("ctrl+a")
        d.type("Better words")
        d.shot("reword")
        d.key("enter")
        d.wait(lambda: log()[1] == "Better words", "the new message")
        d.see("The message was changed")
        # Its details show up at once, and so does the menu on a right click.
        d.see("Better words, Sam Doe")
        d.click("Better words", button=3)
        # Drawn text, as GTK before 4.24 gives a submenu no accessible name.
        d.spot("Squash into the one below", last=True)
        d.shot("commit-menu")
        d.key("esc")
        d.do("combine")
        d.see("Squash two commits")
        d.key("esc")
        # Split by a file and one line.
        d.do("split")
        d.see("Split into two commits")
        yes = lambda: d.all("Split", "button", exact=True)[-1].get_state_set().contains(d.Atspi.StateType.SENSITIVE)
        assert not yes()
        # Away from the list, where its hint has the same text as the row.
        d.x.move(700, 500)
        d.wait(lambda: len([p for p in d.places() if p[6] == "gamma.txt" and p[0] == "GtkLabel"]) == 2, "the hint to go away")
        d.click("gamma.txt", exact=True, last=True)
        d.see("Added line 2, in the second commit: gamma 2")
        x, y, w, h = d.spot("gamma 2")
        d.x.click(x + 8, y + h // 2)
        d.see("Added line 2, in the first commit: gamma 2")
        assert not yes()
        d.click("Second commit: everything else")
        d.type("The rest")
        d.wait(yes, "the button")
        d.shot("split-commit")
        d.answer("Split")
        d.see("One commit is two now")
        assert log() == ["Add delta", "The rest", "Better words", "Add beta", "Add alpha"], log()
        assert d.git("show", "--format=", "--name-only", "HEAD~2", cwd=r).split() == ["gamma.txt"]
        assert d.git("show", "HEAD~2:gamma.txt", cwd=r) == "gamma 2\n"
        # Through all of this the files stayed as they were.
        assert d.git("rev-parse", "HEAD^{tree}", cwd=r) == tree
        assert d.git("status", "--porcelain", cwd=r) == " M public/style.css\n"
        assert (r / "public/style.css").read_text() == "/* not committed */\n"


def recover(d, item, button=None, shot=None):
    """Opens the screen and goes to one problem."""
    d.do("show-recover")
    d.spot("Everything else")
    # What was found moves to the top as soon as Headrail knows it.
    seen = [d.spot(item, exact=True)]

    def settled():
        time.sleep(0.3)
        seen.append(d.spot(item, exact=True))
        return seen[-1] == seen[-2]

    d.wait(settled, "the list")
    if shot:
        d.shot(shot + "-list")
    d.click(item, exact=True)
    if button:
        there = lambda: d.find(button, "button", exact=True)
        try:
            d.wait(there, button)
        except SystemExit:
            # On a slow computer the list may change just as the click comes,
            # and it hits another row. A person would click again.
            d.click(item, exact=True)
            d.wait(there, button)
    time.sleep(0.4)
    if shot:
        d.shot(shot)


def ready(d, button):
    """Whether a button can be pressed."""
    b = d.find(button, "button", exact=True)
    return bool(b) and b.get_state_set().contains(d.Atspi.StateType.SENSITIVE)


def repo_state(d, r):
    """What git and the folder say, without Headrail's own notes."""
    refs = [l for l in d.git("for-each-ref", "--format=%(refname) %(objectname)", cwd=r).split("\n") if "refs/headrail" not in l and "origin/HEAD" not in l]
    files = {str(p.relative_to(r)): p.read_bytes() for p in sorted(r.rglob("*")) if p.is_file() and ".git" not in p.relative_to(r).parts}
    return refs, (r / ".git/HEAD").read_text(), d.git("status", "--porcelain", cwd=r), d.git("ls-files", "-s", cwd=r), files


def undone(d, r, before):
    d.press("Undo", exact=True)
    d.see("Everything is as it was before the fix")
    now = repo_state(d, r)
    assert now == before, (now[:3], before[:3])


def test_recover_commits():
    with Desk() as d:
        r = demo.shop(d)
        for n in ("Add gift cards", "Add coupons"):
            demo.write(r, n.replace(" ", "-") + ".txt", n + "\n")
            d.git("add", "-A", cwd=r)
            d.git("commit", "-qm", n, cwd=r)
        demo.write(r, "public/style.css", "/* not committed */\n")
        demo.write(r, "forgotten.txt", "forgotten\n")
        d.start(r, wait="2 changed files")
        before = repo_state(d, r)
        subjects = lambda b: d.git("log", "--format=%s", b, cwd=r).split("\n")[:-1]
        # 1. The wrong branch, all by keyboard.
        d.key("ctrl+shift+h")
        d.see("Committed to the wrong branch, main has 2 commits that aren\u2019t pushed")
        d.see("Forgot a file in the last commit, 2 files changed and not committed")
        time.sleep(0.4)
        d.shot("recover")
        d.key("enter")
        time.sleep(0.3)
        assert not ready(d, "Move 2 commits")
        d.type("Gift ideas")
        d.wait(lambda: ready(d, "Move 2 commits"), "the button")
        # What will happen, and how to do it by hand.
        d.spot("git switch -c Gift-ideas")
        assert len([p for p in d.places() if p[6] == "Gift-ideas"]) == 1, "the new branch in the picture"
        d.shot("recover-branch")
        d.key("enter")
        d.see("2 commits moved to")
        assert subjects("main")[0] == "Explain how to run it" and subjects("Gift-ideas")[0] == "Add coupons"
        assert (r / "forgotten.txt").exists()
        undone(d, r, before)
        # What was typed is still there after the repo changed elsewhere.
        recover(d, "Committed to the wrong branch", "Move 2 commits")
        d.type("typed")
        demo.write(r, "one more.txt", "x\n")
        d.spot("3 files changed and not committed")
        d.spot("git switch -c typed")
        d.type("-on")
        d.spot("git switch -c typed-on")
        # And onto a branch that exists.
        d.click("Choose an existing one")
        d.spot("Move commits to another branch")
        d.spot("git switch fix-rounding")
        (r / "one more.txt").unlink()
        d.spot("2 files changed and not committed")
        d.press("Move 2 commits", exact=True)
        d.see("2 commits moved to")
        assert subjects("fix-rounding")[0] == "Add coupons" and subjects("main")[0] == "Explain how to run it"
        undone(d, r, before)
        # 2. A forgotten file.
        recover(d, "Forgot a file in the last commit", "Add files", "recover-file")
        assert not ready(d, "Add files")
        d.click("forgotten.txt", exact=True)
        d.spot("git add -- forgotten.txt")
        d.press("Add 1 file", exact=True)
        d.see("The last commit was changed")
        assert "forgotten.txt" in d.git("show", "--name-only", "--format=", cwd=r)
        undone(d, r, before)
        # And another message.
        recover(d, "Wrong message in the last commit", "Reword", "recover-message")
        assert not ready(d, "Reword")
        d.key("ctrl+a")
        d.type("Better words")
        d.spot("git commit --amend -m 'Better words' --only")
        d.press("Reword", exact=True)
        d.see("The last commit was changed")
        assert subjects("main")[0] == "Better words"
        undone(d, r, before)
        # 3. Back as changes. The message is offered again.
        recover(d, "Committed too early", "Take back 1 commit")
        d.press("Take back 1 commit", exact=True)
        d.see("1 commit taken back")
        d.see("Changes, 3 files")
        assert subjects("main")[0] == "Add gift cards"
        assert d.text_of("Commit message, summary") == "Add coupons"
        # The message with its button is gone, but the way back is still there.
        d.press("Close this message")
        d.do("show-recover")
        d.spot("Last fix")
        d.press("Undo the last fix")
        d.see("Everything is as it was before the fix")
        assert repo_state(d, r) == before
        d.gone("Undo the last fix")
        d.do("show-changes")
        assert d.text_of("Commit message, summary") == ""
        # 4. Pushed: a new commit, never a change.
        recover(d, "Pushed something by mistake", "Revert", "recover-pushed")
        d.click("Serve the cart", exact=True)
        # That one would touch a file with changes that are not committed.
        d.press("Revert", exact=True)
        d.spot("Nothing was changed")
        assert repo_state(d, r) == before
        # The reason stays when the screen looks at the repo again.
        demo.write(r, "one more.txt", "x\n")
        d.spot("3 files changed and not committed")
        d.spot("Nothing was changed")
        (r / "one more.txt").unlink()
        d.spot("2 files changed and not committed")
        d.click("Test the cart", exact=True)
        d.press("Revert", exact=True)
        d.see("A new commit takes it back")
        assert subjects("main")[0].startswith("Revert ") and not (r / "tests/cart.test.ts").exists()
        undone(d, r, before)
        # What does not fit says so and has no button.
        recover(d, "Stuck in a merge or rebase")
        d.spot("No merge or rebase is open here")
        assert not d.find("Stop the merge")


def test_recover_files_and_branches():
    with Desk() as d:
        r = demo.shop(d)
        demo.write(r, "src/money.ts", "hours of work\n")
        d.start(r, wait="1 changed file")
        d.do("discard-all")
        d.answer("Discard")
        d.see("No changes")
        d.press("Close this message")
        before = repo_state(d, r)
        recover(d, "Lost changes", "Bring back 1 file", "recover-lost")
        d.spot("src/money.ts", exact=True)
        d.press("Bring back 1 file", exact=True)
        d.see("1 file is back")
        assert (r / "src/money.ts").read_text() == "hours of work\n"
        undone(d, r, before)
        # The undo saved a state too, which is the same as now. The first
        # choice is the newest one that has something to bring back.
        d.do("show-changes")
        recover(d, "Lost changes", "Bring back 1 file")
        d.spot("src/money.ts", exact=True)
        # A file that something else deleted.
        (r / "src/cart.ts").unlink()
        d.see("Changes, 1 file")
        before = repo_state(d, r)
        recover(d, "Lost changes", "Bring back 1 file")
        d.spot("Files that are missing in the folder")
        d.spot("git restore --source=HEAD --staged --worktree -- src/cart.ts")
        d.press("Bring back 1 file", exact=True)
        d.see("The file is back")
        assert (r / "src/cart.ts").exists()
        undone(d, r, before)
        d.git("checkout", "-q", "--", "src/cart.ts", cwd=r)
        # Commits that were reset away in a terminal.
        d.git("commit", "-q", "--allow-empty", "-m", "Night work", cwd=r)
        d.git("reset", "-q", "--hard", "HEAD~1", cwd=r)
        before = repo_state(d, r)
        recover(d, "Lost changes")
        d.click("Night work")
        d.spot("New branch for the commit")
        d.shot("recover-commit")
        d.press("Bring it back", exact=True)
        d.see("on the new branch")
        assert d.git("log", "-1", "--format=%s", "found-again", cwd=r) == "Night work\n"
        undone(d, r, before)
        # A branch that was deleted in a terminal.
        d.git("switch", "-q", "-c", "feature/night", cwd=r)
        d.git("commit", "-q", "--allow-empty", "-m", "More night work", cwd=r)
        d.git("switch", "-q", "main", cwd=r)
        d.git("branch", "-D", "feature/night", cwd=r)
        before = repo_state(d, r)
        recover(d, "Deleted a branch", "Bring it back", "recover-deleted")
        d.spot("newest commit: More night work")
        d.click("feature/night", exact=True)
        d.press("Bring it back", exact=True)
        d.see("is back")
        assert d.git("log", "-1", "--format=%s", "feature/night", cwd=r) == "More night work\n"
        undone(d, r, before)
        # On no branch.
        d.git("checkout", "-q", "HEAD~1", cwd=r)
        before = repo_state(d, r)
        recover(d, "Not on any branch", "Switch", "recover-no-branch")
        d.spot("git switch main")
        d.press("Switch", exact=True)
        d.see("You are on the branch")
        assert d.git("branch", "--show-current", cwd=r) == "main\n"
        undone(d, r, before)


def test_lists_stay_right_while_another_view_shows():
    with Desk() as d:
        r = demo.shop(d)
        demo.edit(r)
        d.start(r, wait="3 changed files")
        d.spot("+8 -0")
        d.do("show-recover")
        d.spot("Everything else")
        with (r / "src/coupon.ts").open("a") as f:
            f.write("// one\n// two\n")
        time.sleep(1.5)
        d.do("show-changes")
        d.spot("+10 -0")


def test_review_of_many_files_while_an_agent_writes():
    """Each change starts the comparison again. It must still get to its end."""
    with Desk() as d:
        r = demo.shop(d)
        for i in range(150):
            demo.write(r, f"src/part{i}.ts", f"export const a = {i};\n" * 20)
        d.start(r, wait="150 changed files")
        stop = threading.Event()

        def write():
            n = 0
            while not stop.wait(0.15):
                n += 1
                demo.write(r, "src/busy.ts", f"// {n}\n")

        t = threading.Thread(target=write)
        t.start()
        try:
            d.do("show-review")
            d.see("0 of 151 reviewed")
        finally:
            stop.set()
            t.join()


def test_the_open_file_stays_open_when_others_arrive():
    with Desk() as d:
        r = demo.shop(d)
        d.start(r, wait="No changes")
        d.do("checkpoint")
        d.see("Nothing has changed since the checkpoint")
        demo.write(r, "m.txt", "middle\n")
        d.spot("0 of 1 reviewed")
        d.click("m.txt")
        d.see("middle")
        for i, n in enumerate(["a.txt", "z.txt", "b.txt"]):
            demo.write(r, n, f"other {n}\n")
            d.spot(f"0 of {i + 2} reviewed")
        time.sleep(0.5)
        d.see("middle")
        assert not d.all("other a.txt"), "another file opened by itself"


def test_recover_an_earlier_state():
    with Desk() as d:
        r = demo.shop(d)
        d.start(r, wait="No changes")
        recover(d, "Go back to an earlier state")
        d.spot("Nothing is saved here yet")
        d.do("checkpoint")
        d.see("Nothing has changed since the checkpoint")
        demo.edit(r)
        d.see("Changes, 3 files")
        before = repo_state(d, r)
        recover(d, "Go back to an earlier state", "Restore all files", "recover-state")
        d.spot("Changes 3 files: ")
        d.press("Restore all files", exact=True)
        d.see("Restored 3 files")
        assert d.git("status", "--porcelain", cwd=r) == ""
        d.press("Undo", exact=True)
        d.wait(lambda: repo_state(d, r) == before, "the files as they were")


def test_recover_does_only_what_it_showed(slow=None):
    """Somebody commits in a terminal between the look and the click."""
    with Desk() as d:
        if slow:
            d.env["HEADRAIL_TEST_SLOW_FIX"] = str(slow)
        r = demo.shop(d)
        demo.write(r, "one.txt", "1\n")
        d.git("add", "-A", cwd=r)
        d.git("commit", "-qm", "One", cwd=r)
        d.start(r, wait="No changes")
        recover(d, "Committed to the wrong branch", "Move 1 commit")
        d.type("other")
        d.wait(lambda: ready(d, "Move 1 commit"), "the button")
        button = d.find("Move 1 commit", "button", exact=True)
        if slow:
            button.do_action(0)
            # GTK shows the button pressed for 250 ms before the click counts.
            time.sleep(0.6)
        subprocess.run("echo 2 >two.txt; git add -A; git commit -qm Two", shell=True, cwd=r, env=d.env, check=True)
        if not slow:
            button.do_action(0)
        d.wait(lambda: d.all("The repo changed in the meantime", None) or d.find("Move 2 commits", "button", exact=True) or [p for p in d.places() if "changed in the meantime" in p[6]], "a no")
        if slow:
            # The newer look is on the screen, and the fix comes only now.
            d.see("Move 2 commits", exact=True)
            d.wait(lambda: [p for p in d.places() if "changed in the meantime" in p[6]] or d.git("branch", "--list", "other", cwd=r), "the end of the fix")
        now = d.git("log", "--all", "--oneline", "--decorate", cwd=r) + d.git("reflog", cwd=r)
        assert d.git("log", "-1", "--format=%s", "main", cwd=r) == "Two\n", now
        assert d.git("branch", "--list", "other", cwd=r) == "", now


def test_recover_checks_against_what_it_showed():
    """The same, and the app looks at the repo again between the click and the fix. That
    happened once on a slow computer: the check used the newer look, and one commit too many moved."""
    test_recover_does_only_what_it_showed(slow=2500)


def test_recover_with_a_server():
    with Desk() as d:
        r = demo.shop(d)
        other = d.dir / "home/else"
        d.git("clone", "-q", str(d.dir / "server/tea-shop.git"), str(other), cwd=r)
        demo.write(other, "README.md", "# Their tea shop\n")
        d.git("commit", "-qam", "Their title", cwd=other)
        d.git("push", "-q", cwd=other)
        demo.write(r, "mine.txt", "mine\n")
        d.git("add", "-A", cwd=r)
        d.git("commit", "-qm", "Mine", cwd=r)
        d.start(r, wait="No changes")
        d.do("push")
        d.see("The server has commits that you do not have")
        d.press("Cancel")
        recover(d, "Push was rejected", "Fetch and combine")
        d.do("fetch")
        d.spot("git merge -m 'Merge origin/main into main' origin/main")
        d.spot("Their title", exact=True)
        d.shot("recover-push")
        d.press("Fetch and combine", exact=True)
        d.see("Push again to upload yours")
        assert (r / "README.md").read_text() == "# Their tea shop\n"
        d.press("Undo", exact=True)
        d.see("Everything is as it was before the fix")
        assert d.git("log", "-1", "--format=%s", cwd=r) == "Mine\n" and "Run it" in (r / "README.md").read_text()
        # Now with the same lines on both sides, which leaves us stuck.
        demo.write(r, "README.md", "# My tea shop\n")
        d.git("commit", "-qam", "My title", cwd=r)
        clean = (r / "README.md").read_text()
        recover(d, "Push was rejected", "Fetch and combine")
        d.press("Fetch and combine", exact=True)
        # Not "what to keep": the page before says that too, while the fix still runs.
        d.see("The server\u2019s commits and yours change the same lines")
        before = repo_state(d, r)
        recover(d, "Stuck in a merge or rebase", "Stop the merge", "recover-stuck")
        d.spot("1 file still has conflicts")
        d.spot("git merge --abort")
        d.press("Stop the merge", exact=True)
        d.see("The merge was stopped")
        assert (r / "README.md").read_text() == clean and not (r / ".git/MERGE_HEAD").exists()
        undone(d, r, before)
        assert (r / ".git/MERGE_HEAD").exists()


def test_recover_passwords():
    with Desk() as d:
        r = demo.shop(d)
        demo.write(r, ".env", "PAYMENT_KEY=1\n")
        demo.write(r, "src/tax.ts", "export const tax = 19;\n")
        d.git("add", "-A", "-f", cwd=r)
        d.git("commit", "-qm", "Add tax", cwd=r)
        d.start(r, wait="Everything is committed")
        before = repo_state(d, r)
        recover(d, "Password or big file in a commit", "Take them out", "recover-password")
        d.spot("a file that usually holds secrets")
        d.press("Take them out", exact=True)
        # Not "out of your commits": the heading says that before anything is done.
        d.see("In your folder nothing was deleted")
        assert ".env" not in d.git("ls-files", cwd=r) and (r / ".env").read_text() == "PAYMENT_KEY=1\n"
        assert "Add tax" in d.git("log", "-1", "--format=%s", cwd=r)
        undone(d, r, before)
        d.git("push", "-q", cwd=r)
        before = repo_state(d, r)
        recover(d, "Pushed a password or key", "I changed it, stop tracking", "recover-pushed-password")
        d.spot("switch the old one off there")
        d.spot("Deleting it from git is not enough")
        d.press("I changed it, stop tracking", exact=True)
        d.see("Git stops tracking it")
        assert ".env" not in d.git("ls-files", cwd=r) and (r / ".env").exists()
        undone(d, r, before)


def make_conflict(d, r):
    d.git("switch", "-q", "fix-rounding", cwd=r)
    p = r / "src/money.ts"
    p.write_text(p.read_text().replace("Math.round(amount * 100)", "Math.floor(amount * 100)"))
    (r / "public/style.css").unlink()
    d.git("add", "-A", cwd=r)
    d.git("commit", "-qm", "Round down", cwd=r)
    d.git("switch", "-q", "main", cwd=r)
    p.write_text(p.read_text().replace("Math.round(amount * 100)", "Math.trunc(amount * 100)"))
    demo.write(r, "public/style.css", "body {\n  color: red;\n}\n")
    d.git("add", "-A", cwd=r)
    d.git("commit", "-qm", "Cut off", cwd=r)


def merge(d):
    d.do("merge")
    d.see("Merge into main")
    d.type("fix")
    d.key("enter")
    d.see("The merge stopped at 2 conflicts.")


def test_conflict_settle():
    with Desk() as d:
        r = demo.shop(d)
        make_conflict(d, r)
        d.start(r, wait="Everything is committed")
        merge(d)
        d.click("style.css")
        d.see("fix-rounding deleted this file, main changed it.")
        d.see("Delete like theirs")
        d.shot("conflict-deleted")
        d.press("Use ours for the file")
        d.see("The merge stopped at 1 conflict.")
        d.press("Undo", exact=True)
        d.see("The merge stopped at 2 conflicts.")
        d.click("style.css")
        d.press("Use ours for the file")
        d.see("The merge stopped at 1 conflict.")
        d.click("money.ts")
        d.see("Both sides changed the same lines")
        d.shot("conflict")
        d.press("Mark resolved")
        d.see("This file still has conflict marks")
        d.press("Cancel", exact=True)
        d.press("Use theirs for the file")
        d.see("No conflicts left.")
        d.press("Finish merge")
        d.see("Finished")
        d.see("Everything is committed")
        assert "Math.floor" in (r / "src/money.ts").read_text() and "red" in (r / "public/style.css").read_text()
        assert len(d.git("log", "-1", "--format=%P", cwd=r).split()) == 2


def test_conflict_stop():
    with Desk() as d:
        r = demo.shop(d)
        make_conflict(d, r)
        d.start(r, wait="Everything is committed")
        h = head(d, r)
        merge(d)
        d.do("abort")
        d.see("Everything goes back to how it was")
        d.answer("Abort")
        d.see("Everything is committed")
        assert head(d, r) == h and "Math.trunc" in (r / "src/money.ts").read_text()
        assert not d.git("status", "--porcelain", cwd=r)


GH = """#!/bin/sh
printf '%s\\n' "$@" >>"$HOME/gh-args"
case "$2" in
view) echo '{"files":[{"path":"src/gift.ts","additions":31,"deletions":0},{"path":"src/cart.ts","additions":4,"deletions":2}]}' ;;
list) [ -e "$HOME/gh-fails" ] && { echo "please run: gh auth login" >&2; exit 4; }; cat "$HOME/gh-list" ;;
create) [ "$1" = repo ] && { git init -q --bare "$HOME/../server/tea/$6.git"; echo "https://github.com/tea/$6"; exit; }
  cat >"$HOME/gh-body"; echo https://github.com/tea/tea-shop/pull/14 ;;
get) echo ssh ;;
esac
"""


def github(d, r):
    """A pretend GitHub: fake gh and ssh programs that use the local server."""
    import json, os
    b = d.dir / "bin"
    b.mkdir()
    (b / "gh").write_text(GH)
    (b / "ssh").write_text(f"#!/bin/sh\nfor a; do last=$a; done\ncd '{d.dir}/server' && eval \"git ${{last#git-}}\"\n")
    for p in b.iterdir():
        p.chmod(0o755)
    d.env["PATH"] = f"{b}:{os.environ['PATH']}"
    d.env["GIT_SSH_COMMAND"] = str(b / "ssh")
    d.git("remote", "set-url", "origin", "git@github.com:tea-shop.git", cwd=r)
    (d.dir / "server/tea").mkdir()
    (d.dir / "server/tea-shop.git").rename(d.dir / "server/tea/tea-shop.git")
    d.git("remote", "set-url", "origin", "git@github.com:tea/tea-shop.git", cwd=r)
    check = lambda n, s: {"__typename": "CheckRun", "name": n, "status": "COMPLETED" if s else "IN_PROGRESS", "conclusion": s, "detailsUrl": "https://example.com/" + n}
    pr = lambda n, title, who, branch, checks, owner="tea", **k: {"number": n, "title": title, "body": "", "author": {"login": who}, "headRefName": branch, "baseRefName": "main", "headRepository": {"name": "tea-shop"}, "headRepositoryOwner": {"login": owner}, "isDraft": False, "updatedAt": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(time.time() - n * 4000)), "url": f"https://github.com/tea/tea-shop/pull/{n}", "statusCheckRollup": checks} | k
    (d.dir / "home/gh-list").write_text(json.dumps([
        pr(12, "Sell gift cards", "ann", "gift-cards", [check("build", "SUCCESS"), check("test (node 22)", "SUCCESS"), check("lint", "SUCCESS"), check("deploy preview", "SKIPPED")], body="Customers asked for gift cards since spring. See [the notes](https://example.com/notes).\n\n- adds the **page** and `pay()`\n- [ ] sending them by mail\n\n![Screenshot](https://example.com/shot.png)"),
        pr(11, "Round prices down", "marek", "fix-rounding", [check("build", "SUCCESS"), check("test (node 22)", "FAILURE")], owner="marek"),
        pr(9, "Update hono to 4.7", "renovate", "renovate/hono", [check("build", "")]),
        pr(8, "Try a new cart layout", "ann", "cart-layout", [], isDraft=True),
    ]))


def test_pull_requests():
    with Desk() as d:
        r = demo.shop(d)
        d.git("switch", "-q", "gift-cards", cwd=r)
        demo.write(r, "src/gift.ts", "export const values = [10, 25, 50];\n")
        d.git("add", "-A", cwd=r)
        d.git("commit", "-qm", "Sell gift cards", cwd=r)
        d.git("push", "-q", "origin", "gift-cards", "gift-cards:refs/pull/11/head", cwd=r)
        d.git("switch", "-q", "main", cwd=r)
        d.git("branch", "-D", "gift-cards", cwd=r)
        github(d, r)
        d.start(r, wait="Everything is committed")
        d.do("show-pulls")
        d.see("#12 Sell gift cards, gift-cards, Checks passed")
        d.see("#11 Round prices down, marek:fix-rounding, 1 check failed")
        d.see("#8 Try a new cart layout, cart-layout, Draft")
        d.see("Pull requests, 4 open")
        d.spot("gift-cards into main")
        d.see("since spring. See the notes.")
        d.see("Picture: Screenshot")
        d.see("deploy preview")
        d.spot("src/gift.ts", exact=True)
        d.spot("+4 -2")
        d.shot("pull-requests")
        d.press("Switch", exact=True)
        d.see("You are on pull request #12 now")
        assert (r / "src/gift.ts").exists() and d.git("branch", "--show-current", cwd=r) == "gift-cards\n"
        # One from a fork gets a branch of its own.
        d.do("show-pulls")
        # GitHub was asked a moment ago, so this shows what it said.
        d.click("Round prices down")
        d.spot("marek:fix-rounding into main")
        d.press("Switch", exact=True)
        d.see("You are on pull request #11 now")
        assert d.git("branch", "--show-current", cwd=r) == "pr-11\n"
        # Not logged in.
        (d.dir / "home/gh-fails").touch()
        d.do("show-pulls")
        d.press("Refresh")
        d.see("Log in to GitHub first")
        d.shot("pull-requests-login")
        d.gone("Pull requests, 4 open")
        # And a repo that is somewhere else.
        d.git("remote", "set-url", "origin", str(d.dir / "server/tea/tea-shop.git"), cwd=r)
        d.see("This repo is not on GitHub")


def test_open_a_pull_request():
    with Desk() as d:
        r = demo.shop(d)
        github(d, r)
        d.start(r, wait="Everything is committed")
        d.do("new-pull-request")
        d.see("itself")
        d.press("Cancel", exact=True)
        d.git("switch", "-qc", "opening-hours", cwd=r)
        demo.write(r, "hours.md", "Open from 9 to 5\n")
        d.git("add", "-A", cwd=r)
        d.git("commit", "-qm", "Show the opening hours", cwd=r)
        d.see("opening-hours")
        d.see("Publish")
        d.key("ctrl+r")
        d.see("Open a pull request")
        d.shot("new-pull-request")
        d.press("Open it")
        d.see("The pull request is open")
        args = (d.dir / "home/gh-args").read_text()
        assert "--title=Show the opening hours\n--base=main\n--head=opening-hours\n" in args, args
        assert "opening-hours" in d.git("branch", "-r", cwd=r)


def test_put_a_repo_on_github():
    with Desk() as d:
        r = demo.shop(d)
        github(d, r)
        d.git("remote", "remove", "origin", cwd=r)
        d.start(r, wait="Everything is committed")
        d.do("sync")
        d.see("Publish on GitHub")
        d.see("Private")
        d.shot("new-github-repo")
        d.answer("Publish")
        d.see("Pushed")
        args = (d.dir / "home/gh-args").read_text()
        assert "repo\ncreate\n--private\n--description=\n--\ntea-shop\n" in args, args
        assert d.git("remote", "get-url", "origin", cwd=r) == "git@github.com:tea/tea-shop.git\n"
        assert head(d, r) == head(d, d.dir / "server/tea/tea-shop.git", "main")


def picture(path, color, size="240x160"):
    path.parent.mkdir(exist_ok=True)
    subprocess.run(["magick", "-size", size, f"radial-gradient:{color}-#20302a", str(path)], check=True)


def test_side_by_side_and_pictures():
    with Desk() as d:
        r = demo.shop(d)
        picture(r / "public/tea.png", "#7fb069")
        d.git("add", "-A", cwd=r)
        d.git("commit", "-qm", "Add a picture", cwd=r)
        demo.edit(r)
        picture(r / "public/tea.png", "#d9822b", "320x160")
        (r / "public/broken.png").write_bytes(b"\0\1\2 not a picture")
        d.start(r, wait="style.css")
        d.click("cart.ts")
        d.see("Removes everything")
        d.do("side-by-side")
        on = lambda: d.see("Split", role="toggle button", exact=True).get_state_set()
        d.wait(lambda: on().contains(d.Atspi.StateType.PRESSED) or on().contains(d.Atspi.StateType.CHECKED), "two columns")
        d.shot("split")
        # Ticking a line works there too.
        d.click("  /** Removes everything", "Row", dx=None)
        d.click("tea.png")
        d.see("Before, 240")
        d.see("After, 320")
        d.shot("pictures")
        d.click("broken.png")
        d.see("This is not a text file")
        d.do("show-review")
        d.click("tea.png")
        d.see("After, 320")
        d.do("show-history")
        d.see("Add a picture")
        d.see("After, 240")
        # It is remembered.
        d.app.terminate()
        d.app.wait()
        d.start(wait="style.css")
        import json
        assert json.loads((d.dir / "home/.config/headrail/settings.json").read_text())["side_by_side"]


def test_editor_terminal_and_palette():
    import os
    with Desk() as d:
        b = d.dir / "bin"
        b.mkdir()
        for n in ("code", "xdg-terminal-exec"):
            (b / n).write_text(f'#!/bin/sh\nprintf "%s|" {n} "$PWD" "$@" >>"$HOME/started"\necho >>"$HOME/started"\n')
            (b / n).chmod(0o755)
        d.env["PATH"] = f"{b}:{os.environ['PATH']}"
        r = demo.shop(d)
        odd = "it's $(touch hacked); a\tfile.txt"
        (r / odd).write_text("hello\n")
        d.start(r, wait="hacked")
        started = lambda text: d.wait(lambda: text in ((d.dir / "home/started").read_text() if (d.dir / "home/started").exists() else ""), text)
        d.do("open-terminal")
        started(f"xdg-terminal-exec|{r}|\n")
        d.do("open-editor")
        started(f"code|{r}|{r}|\n")
        d.key("ctrl+,")
        d.see("Blue and orange")
        d.shot("settings")
        row = d.wait(lambda: d.find("Editor", role="combo box") or d.find("Editor", role="list item"), "the editor row")
        d.click("Editor", exact=True)
        d.click("Visual Studio Code")
        d.key("esc")
        d.gone("Blue and orange")
        d.do("file-edit")
        started(f"code|{r}|{r}/{odd}|\n")
        assert not list(d.dir.rglob("hacked"))
        # Escape first empties the search, then closes.
        d.key("ctrl+k")
        d.see("Branch, repo, file or action")
        d.type("x")
        d.key("esc")
        d.see("Branch, repo, file or action")
        d.key("esc")
        d.gone("Branch, repo, file or action")
        # The palette finds any action.
        d.key("ctrl+k")
        d.see("Branch, repo, file or action")
        d.shot("palette")
        d.type("history")
        d.key("enter")
        d.see("Explain how to run it")
        d.do("shortcuts")
        d.see("Commit, while writing the message")
        d.shot("shortcuts")
        d.key("esc")
        d.do("about")
        d.see("0.1.1-alpha")
        d.shot("about")
        d.click("Details")
        d.see("Not made by or connected with GitHub")


def test_a_hostile_repo():
    """Names and content made to break or fool the window."""
    with Desk() as d:
        r = demo.shop(d)
        names = ["<b>bold & co.ts", "two\nlines.ts", "$(touch ran).ts", "--help.ts", "evil\u202egnp.ts", "esc\x1b[31m.ts"]
        for n in names:
            (r / n).write_text("export const x = 1;\n")
        # Code made by a program: long lines, and many of them.
        (r / "bundle.min.js").write_text("\n".join("var b='%s';" % ("x" * 9000) for _ in range(500)))
        (r / "normal.js").write_text("\n".join(f"var line{i} = 1; // plain" for i in range(500)))
        d.start(r, wait="<b>bold & co.ts")
        d.see("$(touch ran).ts")
        d.see("--help.ts")
        # A name cannot hide its real order or break the line.
        assert not any("\u202e" in str(n.get_name()) or "two\nlines" in str(n.get_name()) for n in d.all())

        def opens(name, text):
            d.click(name)
            start = time.time()
            d.wait(lambda: d.all(text), text, 30)
            return time.time() - start

        # Compared with a plain file of 500 lines, so a busy computer does not matter.
        plain, long = opens("normal.js", "line3 = 1"), opens("bundle.min.js", "the rest is not shown")
        assert long < 4 * plain + 0.2, f"the window stood still for {long:.1f} s, with a plain file {plain:.1f} s"
        d.click("<b>bold & co.ts")
        d.see("Added line 1, in the commit: export const x = 1;")
        commit(d, "Names")
        d.see("Committed", exact=True)
        assert d.git("status", "--porcelain", cwd=r) == ""
        assert not (r / "ran").exists()

        # The folder goes away while it is open.
        r.rename(r.with_name("moved"))
        d.do("refresh")
        d.do("checkpoint")
        d.do("show-history")
        time.sleep(1)
        assert d.app.poll() is None
        assert not r.exists(), "the folder was made again"
        d.shot("folder-gone")




def own_state(d, r):
    """Without the branches that belong to the workspaces."""
    refs, *rest = repo_state(d, r)
    return [l for l in refs if "/parallel/" not in l], *rest


def test_agents_open_a_file_at_its_change():
    with Desk() as d:
        sample.fake_agents(d)
        r = demo.shop(d)
        lines = [f"line {i}" for i in range(1, 301)]
        demo.write(r, "long.txt", "\n".join(lines) + "\n")
        d.git("add", "-A", cwd=r)
        d.git("commit", "-qm", "A long file", cwd=r)
        d.start(r, wait="No changes")
        d.do("add-agent")
        d.see("Each agent gets its own copy")
        d.answer("Add")
        d.see("No changes yet")
        top = next((d.dir / "home/.local/share/headrail/workspaces").iterdir())
        change = lambda who, n, text: demo.write(top / who, "long.txt", "\n".join(text if i == n else l for i, l in enumerate(lines, 1)) + "\n")
        d.wait(lambda: (top / "codex/long.txt").exists() and (top / "claude/long.txt").exists(), "the copies")
        change("claude", 200, "from claude")
        change("codex", 180, "from codex")
        demo.write(top / "claude", "a.txt", "1\n")
        d.see("a.txt")
        d.click("long.txt", exact=True)
        # Each panel has its own hunk, and stands at the change with some lines above it.
        rows = lambda text: [p for p in d.places() if p[0] == "HeadrailDiffRow" and p[6] == text]
        for change_at, above in (("from codex", "line 178"), ("from claude", "line 198")):
            d.wait(lambda: rows(change_at) and rows(change_at)[0][2] < 400, change_at)
            time.sleep(0.3)
            assert rows(above) and rows(above)[0][2] < rows(change_at)[0][2], "the lines above it"
        # What an agent writes now does not move the page.
        d.x.scroll(900, 400, 1)
        time.sleep(0.6)
        place = rows("line 185")[-1][2]
        change("claude", 195, "from claude again")
        d.see("from claude again")
        time.sleep(1)
        assert abs(rows("line 185")[-1][2] - place) <= 20, "the page moved"


def test_agents_later_change_joins_the_other():
    """The second agent changes the same file only when the first one's diff shows."""
    with Desk() as d:
        sample.fake_agents(d)
        r = demo.shop(d)
        lines = [f"line {i}" for i in range(1, 301)]
        demo.write(r, "long.txt", "\n".join(lines) + "\n")
        d.git("add", "-A", cwd=r)
        d.git("commit", "-qm", "A long file", cwd=r)
        d.start(r, wait="No changes")
        d.do("add-agent")
        d.see("Each agent gets its own copy")
        d.answer("Add")
        d.see("No changes yet")
        top = next((d.dir / "home/.local/share/headrail/workspaces").iterdir())
        change = lambda who, n, text: demo.write(top / who, "long.txt", "\n".join(text if i == n else l for i, l in enumerate(lines, 1)) + "\n")
        d.wait(lambda: (top / "codex/long.txt").exists() and (top / "claude/long.txt").exists(), "the copies")
        change("codex", 180, "from codex")
        rows = lambda text: [p for p in d.places() if p[0] == "HeadrailDiffRow" and p[6] == text]
        d.see("long.txt")
        d.wait(lambda: rows("from codex") and rows("from codex")[0][2] < 400, "from codex")
        time.sleep(0.6)
        # Somebody reads there.
        d.x.scroll(1000, 400, 1)
        time.sleep(0.6)
        place = rows("from codex")[0][2]
        change("claude", 200, "from claude")
        d.wait(lambda: rows("from claude"), "from claude")
        time.sleep(1)
        assert abs(rows("from codex")[0][2] - place) <= 2, "the page moved"
        # Both have 25 lines before their change, so it is at the same height.
        assert abs(rows("from claude")[0][2] - place) <= 2, "not next to the other one"


def test_agents_side_by_side():
    """Small scripts play the agents. Their "terminal" runs them in the folder."""
    with Desk() as d:
        sample.fake_agents(
            d,
            # Changes the same file as the next one, and goes on for a while.
            claude='printf "/* claude */\\n" >>public/style.css; echo new >claude.txt\nwhile [ ! -e "$HOME/finish" ]; do sleep 0.1; done',
            codex='printf "/* codex */\\n" >>public/style.css; git -c user.name=C -c user.email=c@example.com commit -qam "By codex"',
        )
        r = demo.shop(d)
        demo.write(r, ".env", "SECRET=1\n")
        demo.write(r, ".git/info/exclude", ".env\n")
        demo.write(r, "README.md", "my own change\n")
        before = own_state(d, r)
        d.start(r, wait="README.md")
        d.key("ctrl+shift+e")
        d.see("Run two agents on the same task")
        d.press("Add agents", exact=True)
        d.see("Each agent gets its own copy")
        d.see("Your 1 uncommitted change stays here")
        d.see("May hold passwords or keys")
        time.sleep(0.5)
        d.shot("agents-new")
        d.type("Try new colours")
        d.answer("Add")
        d.see("Try new colours", exact=True)
        d.see("not running, changed")
        d.see("1 agent running")
        d.see("1 commit", exact=True)
        head = d.git("rev-parse", "HEAD", cwd=r)[:7]
        d.see(f"main@{head}")
        top = next((d.dir / "home/.local/share/headrail/workspaces").iterdir())
        assert sorted(p.name for p in top.iterdir()) == ["claude", "codex"]
        assert not (top / "claude/.env").exists()
        started = (d.dir / "home/started").read_text().splitlines()
        assert sorted(started) == [f"{top}/claude|claude|", f"{top}/codex|codex|"], started
        # The task is a note for the user, and in none of the files.
        assert not [p for p in top.glob("*/**/*") if p.is_file() and b"Try new colours" in p.read_bytes()]
        # The file that both changed is open, once for each of them.
        d.see("2 of 2 files differ")
        shown = lambda: [p[6] for p in d.places() if p[0] == "HeadrailDiffRow"]
        d.wait(lambda: {"/* claude */", "/* codex */"} <= set(shown()), "both diffs")
        d.see("Only in claude")
        d.shot("agents")
        # It is live.
        demo.write(top / "codex", "more.txt", "1\n")
        d.see("3 of 3 files differ")
        d.see("Only in codex")
        assert own_state(d, r) == before
        d.click("claude.txt", exact=True)
        d.see("codex did not change this file.")
        # What the user opened stays open, whatever the agents do.
        demo.write(top / "codex", "another.txt", "1\n")
        d.see("4 of 4 files differ")
        d.see("codex did not change this file.")
        # One against the other.
        d.click("public/style.css", exact=True)
        d.click("More: codex", exact=True)
        d.click("Compare with claude", exact=True)
        d.see("compared with claude")
        d.wait(lambda: (shown().count("/* claude */"), shown().count("/* codex */")) == (2, 1), "the difference")
        d.shot("agents-direct")
        d.click("More: codex", exact=True)
        d.click("Compare with the start", exact=True)
        d.gone("compared with claude")
        # One that is still at work asks first.
        d.press("Keep: claude", exact=True)
        d.see("Claude Code is running. Keep it already?")
        d.answer("Cancel")
        (d.dir / "home/finish").touch()
        d.gone("1 agent running")
        (top / "codex/another.txt").unlink()
        d.see("3 of 3 files differ")
        d.press("Keep: codex", exact=True)
        d.see("from Codex. Nothing is committed yet")
        d.see("more.txt")
        assert "codex" in (r / "public/style.css").read_text()
        assert (r / "README.md").read_text() == "my own change\n"
        d.shot("agents-kept")
        d.press("Undo", exact=True)
        d.see("Everything is as it was before")
        assert own_state(d, r) == before
        # Removing says what is unfinished, and it comes back whole.
        d.key("ctrl+3")
        d.click("More: claude", exact=True)
        d.click("Remove…", exact=True)
        d.see("Remove Claude Code?")
        d.see("2 changed files")
        d.answer("Remove")
        d.wait(lambda: not (top / "claude").exists(), "the folder to go")
        d.press("Bring back…", exact=True)
        d.see("It comes back in the same place")
        d.answer("claude, removed just now")
        d.wait(lambda: (top / "claude/claude.txt").exists(), "the files")
        d.wait(lambda: d.find("Keep: claude", role="button"), "its panel")
        # All at once, and all of them back.
        files = lambda: {str(p.relative_to(top)): p.read_bytes() for p in top.glob("*/**/*") if p.is_file() and p.name != ".git"}
        had = files()
        d.press("Remove all", exact=True)
        d.see("Remove both agents?")
        d.see("Claude Code: 2 changed files")
        d.answer("Remove")
        d.see("2 agents removed")
        assert files() == {}
        d.see("Run two agents on the same task")
        d.press("Undo", exact=True)
        d.wait(lambda: files() == had, "all files")
        d.see("3 of 3 files differ")
        # A third one: two show, and the others are one click away.
        d.press("Add agent", exact=True)
        d.see("Each agent gets its own copy")
        time.sleep(0.4)
        d.answer("Add")
        d.wait(lambda: (top / "claude-2").exists(), "a third one")
        d.see("Show another agent here")
        assert not d.find("parallel/claude-2")
        d.click("Show another agent here", exact=True)
        d.click("Claude Code 2", exact=True)
        d.see("parallel/claude-2")
        d.press("Add agent", exact=True)
        d.see("Each agent gets its own copy")
        time.sleep(0.4)
        d.key("esc")
        assert own_state(d, r) == before


def test_agents_scroll_together():
    with Desk(size=(1180, 700)) as d:
        sample.fake_agents(d)
        r = demo.shop(d)
        demo.write(r, "long.txt", "".join(f"line {n}\n" for n in range(1, 400)))
        d.git("add", ".", cwd=r)
        d.git("commit", "-qm", "Long", cwd=r)
        d.start(r, wait="No changes")
        d.do("add-agent")
        d.see("Each agent gets its own copy")
        time.sleep(0.4)
        d.answer("Add")
        d.see("2 agents", exact=True)
        top = next((d.dir / "home/.local/share/headrail/workspaces").iterdir())
        for name, at in (("claude", 60), ("codex", 80)):
            text = "".join(f"{name if n % at == 0 else 'line'} {n}\n" for n in range(1, 400))
            (top / name / "long.txt").write_text(text)
        d.see("1 of 1 file differ")
        rows = lambda: [p for p in d.places() if p[0] == "HeadrailDiffRow" and 150 < p[2] < 400]
        middle = 40 + (1180 - 40) * 0.63

        def tops():
            left = [p for p in rows() if p[1] < middle]
            right = [p for p in rows() if p[1] >= middle]
            return left and right and (min(left, key=lambda p: p[2])[6], min(right, key=lambda p: p[2])[6])

        a = d.wait(tops, "both diffs")
        time.sleep(0.5)
        a = tops()
        d.x.scroll(700, 500, 10)
        d.wait(lambda: tops() and tops()[0] != a[0] and tops()[1] != a[1], "both to move")


def test_agents_in_a_narrow_window():
    with Desk(size=(480, 700)) as d:
        sample.fake_agents(d, claude="echo 1 >>README.md", codex="echo 2 >>README.md")
        r = demo.shop(d)
        d.start(r, wait="No changes")
        d.do("add-agent")
        d.see("Each agent gets its own copy")
        time.sleep(0.4)
        d.answer("Add")
        d.see("1 of 1 file differ")
        assert not d.find("Keep: claude")
        d.press("Open Codex, not running")
        d.see("Keep: codex")
        d.press("Back to the list (Esc)")
        d.press("Open Claude Code, not running")
        d.see("Keep: claude")
        assert not d.find("Keep: codex")
        least = next(p[3:5] for p in d.places() if p[0] == "Smallest")
        assert least[0] <= 480, least
        d.key("esc")
        d.see("1 of 1 file differ")
        d.click("README.md", exact=True)
        d.see("Keep: claude")


def test_agent_that_crashes_and_worktrees_of_others():
    with Desk() as d:
        # Killed by a signal, but without a core dump, which desktops report.
        sample.fake_agents(d, claude="echo half >half.txt; kill -KILL $$")
        r = demo.shop(d)
        other = d.dir / "home/other-tool"
        d.git("worktree", "add", "-q", "--detach", str(other), cwd=r)
        demo.write(other, "theirs.txt", "x\n")
        before = own_state(d, r)
        d.start(r, wait="No changes")
        d.do("show-agents")
        d.see("Other worktrees of this repo")
        d.see("other worktree, not running")
        d.see("1 file", exact=True)
        d.press("Add agent", exact=True)
        d.see("Each agent gets its own copy")
        time.sleep(0.4)
        d.answer("Add")
        d.wait(lambda: d.find("Keep: claude", role="button"), "its panel")
        d.see("half.txt")
        d.see("not running, changed")
        time.sleep(0.4)
        d.shot("agents-others")
        # Seen while Headrail is still making it, it does not look like ours yet.
        # That must not stay so.
        first = [l.split() for l in d.git("for-each-ref", "--format=%(refname) %(objectname)", "refs/headrail/checkpoint", cwd=r).splitlines()]
        assert len(first) == 2, first
        d.see("2 agents", exact=True)
        for ref, _ in first:
            d.git("update-ref", "-d", ref, cwd=r)
        d.see("Other worktrees of this repo")
        d.gone("Claude Code", exact=True)
        for ref, oid in first:
            d.git("update-ref", ref, oid, cwd=r)
        d.see("Claude Code", exact=True)
        d.see("2 agents", exact=True)
        # Two are ours, so the other one is a click away.
        d.click("Show another agent here", exact=True)
        d.click("other-tool", exact=True)
        d.click("More: other-tool", exact=True)
        d.click("Remove…", exact=True)
        d.see("Another tool made this one")
        d.answer("Cancel")
        assert (other / "theirs.txt").exists()
        d.click("Show another agent here", exact=True)
        d.click("Claude Code", exact=True)
        # Looking at one opens its own window.
        d.click("More: claude", exact=True)
        d.click("Open in its own window", exact=True)
        d.wait(lambda: d.find("half.txt, New file"), "the other window")
        assert own_state(d, r) == before
        # Its window goes away together with the folder, also with something open in it.
        d.do("settings", window=2)
        d.see("Settings")
        d.do("remove-agents", window=1)
        d.see("Remove both agents?")
        d.answer("Remove")
        windows(d, "tea-shop")
