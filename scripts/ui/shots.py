#!/usr/bin/python3
"""Pictures of every screen, to look at.  Usage: shots.py [<look>[:<scene>] ...], for example dark or light:files
They end up in .scratch/shots/<look>/."""

import concurrent.futures, pathlib, subprocess, sys

sys.path.insert(0, str(pathlib.Path(__file__).parent))
import cases, demo
from drive import ROOT, Desk

LOOKS = {
    "light": dict(size=(1180, 760), scheme="light"),
    "dark": dict(size=(1180, 760), scheme="dark"),
    "narrow": dict(size=(700, 900), scheme="light"),
    "huge": dict(size=(3840, 2160), scheme="dark", scale=2),
}


def tour(look):
    with Desk(**LOOKS[look]) as d:
        n = [0]

        def shot(name):
            n[0] += 1
            d.shot(str(ROOT / f".scratch/shots/{look}/{n[0]:02d}-{name}.png"))

        def close():
            d.key("esc")
            d.x.move(d.size[0] - 5, d.size[1] - 5)

        d.start(wait="Open a folder")
        shot("welcome")
        d.do("clone-repo")
        shot("clone")
        close()
        d.do("new-repo")
        shot("create")
        close()
        d.app.terminate()
        d.app.wait()
        r = demo.shop(d)
        cases.github(d, r)
        demo.shop(d, "recipe-book", server=False)
        d.config(repos=[str(d.dir / "home/code/recipe-book")])
        d.start(r, wait="Everything is committed")
        shot("clean")
        d.do("checkpoint")
        d.see("saved")
        d.do("show-review")
        shot("review-empty")
        demo.agent(r)
        d.see("0 of 4 reviewed")
        shot("review")
        d.click("cart.test.ts")
        d.see("1 test was removed")
        shot("review-deleted-test")
        d.do("mark-reviewed")
        d.see("1 of 4 reviewed")
        shot("review-one-done")
        d.do("saved-states")
        shot("saved-states")
        close()
        d.do("restore-all")
        shot("restore-all")
        close()
        d.do("show-changes")
        d.click("cart.ts")
        shot("changes")
        d.do("side-by-side")
        d.config()
        shot("changes-split")
        d.do("side-by-side")
        d.do("discard-all")
        shot("discard-all")
        close()
        d.do("switch-repo")
        shot("repos")
        close()
        d.do("switch-branch")
        shot("branches")
        close()
        d.do("merge")
        shot("merge")
        close()
        d.do("show-history")
        d.see("Explain how to run it")
        d.click("Count money")
        shot("history")
        d.do("pull-requests")
        d.see("Sell gift cards")
        shot("pull-requests")
        close()
        close()
        d.do("palette")
        shot("palette")
        close()
        d.do("settings")
        shot("settings")
        close()
        d.do("show-changes")
        d.do("commit-message")
        d.type("Add discounts")
        shot("ready-to-commit")
        d.key("ctrl+enter")
        d.see("Undo commit")
        shot("committed")



def pictures(look, scene):
    """Numbers the pictures of one scene."""
    n = [0]

    def shot(d, name):
        n[0] += 1
        d.shot(str(ROOT / f".scratch/shots/{look}-states/{scene}-{n[0]:02d}-{name}.png"))

    return shot


def merging(look):
    shot = pictures(look, "merging")
    with Desk(**LOOKS[look]) as d:
        r = demo.shop(d)
        cases.make_conflict(d, r)
        d.start(r, wait="Everything is committed")
        cases.merge(d)
        d.click("style.css")
        shot(d, "conflict-deleted")
        d.press("Use main (yours)")
        d.see("1 file could not be combined")
        d.click("money.ts")
        d.see("Both sides changed")
        shot(d, "conflict")
        d.press("Use fix-rounding (theirs)")
        d.see("The merge is ready")
        shot(d, "conflict-ready")
        d.do("abort")
        shot(d, "abort")
        d.press("Stop it")
        d.see("Everything is committed")
        d.do("show-history")
        d.see("not on the server yet")
        shot(d, "history-unsent")
        d.do("tag")
        shot(d, "tag")
        d.key("esc")
        d.do("shortcuts")
        shot(d, "shortcuts")
        d.key("esc")
        d.do("about")
        shot(d, "about")


def files(look):
    shot = pictures(look, "files")
    with Desk(**LOOKS[look]) as d:
        r = demo.shop(d)
        subprocess.run(["magick", "-size", "240x160", "gradient:#0f766e-#f2a33a", str(r / "tea.png")], check=True)
        d.git("add", "-A", cwd=r)
        d.git("commit", "-qm", "Add a picture", cwd=r)
        subprocess.run(["magick", "-size", "320x200", "gradient:#f2a33a-#123", str(r / "tea.png")], check=True)
        demo.edit(r)
        (r / "data.bin").write_bytes(bytes(range(256)) * 40)
        (r / "big.json").write_text("[\n" + "".join(f'  {{"id": {i}, "name": "tea {i}"}},\n' for i in range(260000)) + "]\n")
        (r / "public/style.css").unlink()
        (r / "a very long file name that somebody made without thinking about other people.md").write_text("Hello\n")
        d.config(other_colors=True)
        d.start(r, wait="cart.ts")
        d.click("cart.ts")
        d.see("Removes everything")
        shot(d, "blue-orange")
        d.click("tea.png")
        d.see("After, 320")
        shot(d, "picture")
        d.click("data.bin")
        d.see("not a text file")
        shot(d, "binary")
        d.click("big.json")
        d.see("Show it anyway")
        shot(d, "big-file")
        d.click("style.css")
        shot(d, "deleted-file")
        d.do("filter")
        d.type("zzz")
        d.see("No file matches")
        shot(d, "filter-nothing")
        d.key("ctrl+a")
        d.key("backspace")
        d.do("commit-message")
        d.type("A summary that is much longer than seventy two characters, which git tools cut off")
        shot(d, "long-summary")
        d.do("switch-branch")
        d.see("gift-cards")
        d.type("gift")
        d.key("enter")
        d.see("You have changes in")
        shot(d, "switch-with-changes")
        d.press("Leave them here")
        d.see("Put aside")
        shot(d, "put-aside")
        d.do("stashes")
        shot(d, "stashes")
        d.key("esc")
        d.do("new-branch")
        shot(d, "new-branch")
        d.key("esc")
        d.do("clone-repo")
        d.type(str(d.dir / "server/nothing.git"))
        d.press("Clone", exact=True)
        d.see("There is no repo at this address")
        shot(d, "clone-error")


def server(look):
    shot = pictures(look, "server")
    with Desk(**LOOKS[look]) as d:
        r = demo.shop(d)
        cases.friend(d, lambda f: demo.write(f, "theirs.txt", "theirs\n"), "Theirs")
        (r / "mine.txt").write_text("mine\n")
        d.git("add", "-A", cwd=r)
        d.git("commit", "-qm", "Mine", cwd=r)
        d.start(r, wait="Send 1 commit")
        d.click("Send 1 commit (push)")
        d.see("The server has commits that you do not have")
        shot(d, "push-rejected")
        d.press("Get them (pull)")
        d.see("Got the new commits")
        shot(d, "ahead")
        d.do("force-push")
        shot(d, "force-push")
        d.key("esc")
        (d.dir / "home/.gitconfig").write_text("")
        (r / "mine.txt").write_text("mine too\n")
        d.see("mine.txt")
        d.do("commit-message")
        d.type("More")
        d.key("ctrl+enter")
        shot(d, "who-are-you")
        d.key("esc")
        d.git("checkout", "-q", "HEAD~1", cwd=r)
        d.see("mine.txt")
        shot(d, "no-branch")
        d.app.terminate()
        d.app.wait()
        d.git("config", "core.fsmonitor", "/tmp/x", cwd=r)
        d.start(r, wait="core.fsmonitor")
        shot(d, "trust")
        d.app.terminate()
        d.app.wait()
        (d.dir / "home/plain").mkdir()
        d.start(d.dir / "home/plain")
        shot(d, "not-a-repo")
        d.app.terminate()
        d.app.wait()
        e = d.dir / "home/code/empty"
        e.mkdir()
        d.git("init", "-q", cwd=e)
        d.start(e)
        d.do("show-history")
        shot(d, "empty-history")
        d.do("show-review")
        shot(d, "empty-review")


SCENES = {"tour": tour, "merging": merging, "files": files, "server": server}

if __name__ == "__main__":
    want = sys.argv[1:] or [f"{look}:{s}" for look in LOOKS for s in SCENES if look != "huge" or s == "tour"]
    if want[:1] == ["--one"]:
        look, _, scene = want[1].partition(":")
        SCENES[scene or "tour"](look)
        sys.exit()
    # A process can only watch one desk, so every scene gets its own.
    bad = 0
    with concurrent.futures.ThreadPoolExecutor(5) as pool:
        run = lambda w: subprocess.run([sys.executable, __file__, "--one", w], capture_output=True, text=True)
        for w, r in zip(want, pool.map(run, want)):
            print(w, "ok" if r.returncode == 0 else "FAILED\n" + (r.stdout + r.stderr)[-1500:])
            bad += r.returncode != 0
    sys.exit(bad > 0)
