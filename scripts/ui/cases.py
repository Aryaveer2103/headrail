"""What a person does with Perch, step by step, and what must be true after."""

import pathlib, subprocess, time

import demo
from drive import Desk


def row(d, name):
    return d.wait(lambda: next(iter(d.all(name, "list item")), None), name)


def tick(d, name):
    x, y, w, h = d.spot(name, "Label", exact=True)
    d.x.click(34, y + h)
    time.sleep(0.25)


def commit(d, text):
    d.do("commit-message")
    d.type(text)
    d.key("ctrl+enter")


def test_open_first_repo_and_see_a_diff():
    with Desk() as d:
        d.start()
        d.see("Open a folder")
        d.see("Clone from a link")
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
            d.click(text, "Row", dx=8)
        d.see("Added line 7, not in the commit")
        commit(d, "Round the corners")
        d.see("Committed just now: Round the corners")
        assert d.git("show", "HEAD:public/style.css", cwd=r) == "body {\n  font-family: system-ui;\n  color: #1c2330;\n}\n\n.cart {\n  padding: 12px;\n  border-radius: 8px;\n}\n"
        assert d.git("show", "--name-only", "--format=", "HEAD", cwd=r).split() == ["public/style.css"]
        assert before == {p: (r / p).read_bytes() for p in before}, "working files must not change"
        # Undo brings the message and the changes back.
        d.press("Undo commit")
        d.see("The commit was taken back")
        assert d.text_of("Summary of the commit") == "Round the corners"
        assert "border-radius" not in d.git("show", "HEAD:public/style.css", cwd=r)
        assert before == {p: (r / p).read_bytes() for p in before}


def test_amend():
    with Desk() as d:
        r = demo.shop(d, server=False)
        d.start(r, wait="No changes")
        demo.write(r, "a.txt", "1\n")
        d.see("a.txt")
        d.click("Change the last commit (amend)", dx=10)
        d.see("Change the last commit", role="label", exact=True)
        assert d.text_of("Summary of the commit") == "Explain how to run it"
        d.do("commit-message")
        d.key("end")
        d.type(" and stop it")
        n = d.git("rev-list", "--count", "HEAD", cwd=r)
        d.key("ctrl+enter")
        d.see("The last commit was changed")
        assert d.git("log", "-1", "--format=%s", cwd=r).strip() == "Explain how to run it and stop it"
        assert d.git("rev-list", "--count", "HEAD", cwd=r) == n


def test_discard_and_undo():
    with Desk() as d:
        r = demo.shop(d)
        demo.edit(r)
        d.start(r, wait="style.css")
        css, new = (r / "public/style.css").read_bytes(), (r / "src/coupon.ts").read_bytes()
        d.press("Discard block")
        d.press("Discard", exact=True)
        d.see("Changes discarded")
        d.gone("style.css", role="list item")
        assert b"#223" in (r / "public/style.css").read_bytes()
        d.press("Undo")
        d.see("Restored 1 file")
        assert (r / "public/style.css").read_bytes() == css
        d.do("discard-all")
        d.see("New files are deleted.")
        d.shot("discard-dialog")
        d.press("Discard", exact=True)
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
        rows = lambda: [p for p in d.places() if "DiffRow" in p[0] and p[2] > 130]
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
        d.click("Create a new repo")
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
        d.see("What git said")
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
        d.start(r, wait="Check for news (fetch)")
        d.shot("sync-fetch")
        demo.write(r, "a.txt", "mine\n")
        d.see("a.txt")
        commit(d, "Mine")
        d.see("Send 1 commit (push)")
        d.shot("sync-push")
        d.click("Send 1 commit (push)")
        d.see("Everything is on the server now")
        assert head(d, r) == head(d, server, "main")
        friend(d, lambda f: demo.write(f, "b.txt", "theirs\n"), "Theirs")
        d.click("Check for news (fetch)")
        d.see("1 new commit to get")
        d.click("Get 1 commit (pull)")
        d.see("Got the new commits")
        assert (r / "b.txt").read_text() == "theirs\n"
        # Both sides move on. A push explains itself and offers to pull.
        friend(d, lambda f: demo.write(f, "c.txt", "theirs\n"), "More")
        demo.write(r, "d.txt", "mine\n")
        d.see("d.txt")
        commit(d, "Also mine")
        d.click("Send 1 commit (push)")
        d.see("The server has commits that you do not have")
        d.shot("push-diverged")
        d.press("Get them (pull)")
        d.see("Got the new commits")
        d.do("push")
        d.see("Everything is on the server now")
        assert head(d, r) == head(d, server, "main")


def test_publish_and_force_push():
    with Desk() as d:
        r = demo.shop(d, server=False)
        server = d.dir / "new.git"
        d.git("init", "-q", "--bare", str(server), cwd=d.dir)
        d.start(r, wait="Put it on a server (publish)")
        d.click("Put it on a server (publish)")
        d.see("Address")
        d.type(str(server))
        d.press("Send it there")
        d.see("Everything is on the server now")
        assert head(d, r) == head(d, server, "main")
        d.git("commit", "--amend", "-qm", "Rewritten", cwd=r)
        d.see("Get 1 commit (pull)")
        d.do("force-push")
        d.see("Replace the server's version?")
        d.shot("force-push")
        d.press("Replace it")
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
        d.see("Committed just now")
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
        d.see("Put aside: 1 set of changes")
        assert (r / "public/style.css").read_bytes() != css and not (r / "src/coupon.ts").exists()
        d.do("stashes")
        d.see("Changes on gift-cards")
        d.press("Bring them back")
        d.see("Your changes are back")
        assert (r / "public/style.css").read_bytes() == css and (r / "src/coupon.ts").exists()


def test_review_an_agent():
    with Desk() as d:
        r = demo.shop(d)
        demo.write(r, "notes.txt", "my own notes, never committed\n")
        d.start(r, wait="notes.txt")
        d.do("show-review")
        d.see("The last commit")
        d.shot("review-start")
        status = d.git("status", "--porcelain", "-uall", cwd=r)
        d.press("Save checkpoint")
        d.see("Checkpoint saved")
        d.see("Nothing has changed since the checkpoint")
        d.shot("review-waiting")
        assert d.git("status", "--porcelain", "-uall", cwd=r) == status
        demo.agent(r)
        d.see("0 of 4 reviewed")
        d.see("New dependency: Adds zod")
        d.shot("review-dependency")
        d.click("cart.test.ts")
        d.see("Tests deleted: 1 test was removed")
        d.see("Deleting a test can make a problem disappear without fixing it")
        d.shot("review-deleted-test")
        d.click("discount.ts")
        d.see("Possible secret: A secret API key")
        d.shot("review-secret")
        # Mark a file, and see it come back when the agent touches it again.
        d.click("package.json")
        d.see("New dependency: Adds zod")
        d.click("Mark as reviewed")
        d.see("1 of 4 reviewed")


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
        d.see("Tests deleted")
        d.do("restore-file")
        d.see("It becomes exactly how it was then")
        d.press("Put it back")
        d.see("Restored 1 file")
        assert (r / "tests/cart.test.ts").read_bytes() == before["tests/cart.test.ts"]
        assert (r / "src/discount.ts").exists()
        d.do("restore-all")
        d.see("Go back to")
        d.shot("restore-all")
        d.press("Restore all", exact=True)
        d.see("Nothing has changed since the checkpoint")
        assert files() == before
        d.press("Undo", exact=True)
        d.see("discount.ts")
        assert (r / "src/discount.ts").exists() and (r / "notes.txt").exists()
        d.do("saved-states")
        d.see("Saved by you on main")
        d.shot("saved-states")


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
        d.see("not on the server yet")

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
    d.see("2 files could not be combined")


def test_conflict_settle():
    with Desk() as d:
        r = demo.shop(d)
        make_conflict(d, r)
        d.start(r, wait="Everything is committed")
        merge(d)
        d.click("style.css")
        d.see("deleted this file, but main (yours) changed it")
        d.shot("conflict-deleted")
        d.press("Use main (yours)")
        d.see("1 file could not be combined")
        d.press("Undo", exact=True)
        d.see("2 files could not be combined")
        d.click("style.css")
        d.press("Use main (yours)")
        d.see("1 file could not be combined")
        d.click("money.ts")
        d.see("Both sides changed the same place")
        d.shot("conflict")
        d.press("It is settled")
        d.see("There are still conflict marks in this file")
        d.press("Cancel", exact=True)
        d.press("Use fix-rounding (theirs)")
        d.see("The merge is ready")
        d.press("Finish the merge")
        d.see("Done")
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
        d.press("Stop it")
        d.see("Everything is committed")
        assert head(d, r) == h and "Math.trunc" in (r / "src/money.ts").read_text()
        assert not d.git("status", "--porcelain", cwd=r)
