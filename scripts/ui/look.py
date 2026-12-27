#!/usr/bin/python3
"""Pictures of the screens with the sample shop, to compare with the design.

    scripts/ui/look.py FOLDER [changes review ...] [--size 1440x900] [--scale 2] [--light]
"""

import argparse, pathlib, subprocess, sys, time

sys.path.insert(0, str(pathlib.Path(__file__).parent))
import sample
from drive import Desk

ap = argparse.ArgumentParser()
ap.add_argument("folder")
ap.add_argument("names", nargs="*")
ap.add_argument("--size", default="1440x900")
ap.add_argument("--scale", type=int, default=2)
ap.add_argument("--light", action="store_true")
a = ap.parse_args()
size = tuple(int(n) * a.scale for n in a.size.split("x"))


# The frame that GTK draws when there is no compositor.
FRAME = 5


def begin(d, root, wait):
    # Like a tiled window: no frame, and only the button to close it.
    f = d.dir / "home/.config/gtk-4.0/settings.ini"
    f.parent.mkdir(parents=True, exist_ok=True)
    f.write_text("[Settings]\ngtk-decoration-layout=:close\ngtk-font-rendering=manual\ngtk-hint-font-metrics=false\n")
    d.start(root, wait=wait)
    d.x.fill(*d.size, edge=FRAME * d.scale)
    time.sleep(0.5)


def left(d, text, dx):
    """Clicks left (or right) of where a text starts."""
    x, y, w, h = d.spot(text, exact=True)
    d.x.click((x + dx) * d.scale, (y + h // 2) * d.scale)
    time.sleep(0.4)


def changes(d, root):
    sample.edits(root)
    begin(d, root, "4 changed files")
    left(d, "src/coupon.ts", 2)
    d.click("src/cart.ts")
    d.see("@@ -5,6 +5,8 @@")
    left(d, "@@ -5,6 +5,8 @@", -14)
    for line in ("", "    const left = this.items.filter((i) => i.count > 0);", "    return left.length === 0;"):
        rows = [p for p in d.places() if p[0] == "PerchDiffRow" and p[6] == line]
        _, x, y, w, h, *_ = rows[-1]
        d.x.click((x + 90) * d.scale, (y + h // 2) * d.scale)
        time.sleep(0.2)
    if d.size[0] < 860 * d.scale:
        d.press("Back to the list (Esc)")
    d.click("Summary")
    d.type("Empty the cart after an order")
    d.x.move(620 * d.scale, 700 * d.scale)
    time.sleep(0.6)


def plain(d, root):
    """Changes as they are at the start."""
    sample.edits(root)
    begin(d, root, "4 changed files")
    time.sleep(0.5)


def opened(d, root):
    plain(d, root)
    d.click("src/cart.ts")
    time.sleep(0.6)


def clean(d, root):
    begin(d, root, "No changes")


def long(d, root):
    sample.edits(root)
    deep = "packages/checkout-with-gift-cards/src/components/very-long-folder-name/PaymentMethodSelectionDialogue.test.tsx"
    sample.write(root, deep, "export const x = 1;\n" + "const words = '" + "long line " * 60 + "';\n")
    d.git("switch", "-qc", "feature/a-branch-name-that-says-everything-about-the-change-inside", cwd=root)
    begin(d, root, "5 changed files")
    d.click("PaymentMethod")
    time.sleep(0.6)


def conflict(d, root):
    d.git("switch", "-qc", "cheaper", "HEAD~2", cwd=root)
    p = root / "src/cart.ts"
    p.write_text(p.read_text().replace("item.price.times(item.count)", "item.price.times(item.count * 0.9)"))
    d.git("commit", "-qam", "Ten percent off", cwd=root)
    d.git("switch", "-q", "main", cwd=root)
    p.write_text(p.read_text().replace("item.price.times(item.count)", "item.price.times(Math.max(0, item.count))"))
    d.git("commit", "-qam", "Never count below zero", cwd=root)
    subprocess.run(["git", "merge", "-q", "cheaper"], cwd=root, env=d.env, capture_output=True)
    begin(d, root, "src/cart.ts")
    d.click("src/cart.ts")
    time.sleep(0.6)


def review(d, root):
    sample.agent(root)
    # The checkpoint is from before the agent, so take its work away again first.
    d.git("stash", "-q", "-u", cwd=root)
    begin(d, root, "No changes")
    d.do("checkpoint")
    d.see("Nothing has changed since the checkpoint")
    d.git("stash", "pop", "-q", cwd=root)
    d.see("0 of 4 reviewed")
    back = lambda: d.size[0] < 860 * d.scale and (d.press("Back to the list (Esc)"), time.sleep(0.3))
    d.click("package.json", exact=True)
    d.see("Adds zod")
    d.click("Mark reviewed", exact=True)
    time.sleep(0.4)
    back()
    d.see("1 of 4 reviewed")
    d.click("tests/cart.test.ts")
    d.see("is gone. A missing test")
    d.x.move(620 * d.scale, 700 * d.scale)
    time.sleep(0.6)


def agents(d, root):
    # They would go on for ever, but end with the folder of this test.
    wait = 'while [ -e "$HOME" ]; do sleep 0.5; done'
    sample.fake_agents(d, claude=wait, codex=wait)
    sample.edits(root)
    begin(d, root, "4 changed files")
    d.do("add-agent")
    d.see("Each agent gets its own copy")
    time.sleep(0.5)
    d.shot(out / f"agents-form{'-light' if a.light else ''}{'' if a.size == '1440x900' else '-' + a.size}.png")
    d.type("Add gift cards to the checkout")
    d.answer("Add")
    d.see("No changes yet")
    top = next((d.dir / "home/.local/share/perch/workspaces").iterdir())
    d.wait(lambda: (top / "codex/src").exists(), "the copies")
    time.sleep(1)
    sample.codex(top / "codex")
    time.sleep(2)
    sample.claude(top / "claude")
    d.see("3 of 4 files differ")
    if d.size[0] < 860 * d.scale:
        d.shot(out / f"agents-list-{a.size}.png")
        d.click("src/checkout.ts")
        d.see("import { redeem }")
    d.x.move(1200 * d.scale, 860 * d.scale)
    time.sleep(1.5)


def history(d, root):
    sample.edits(root)
    begin(d, root, "4 changed files")
    d.do("show-history")
    d.see("Fix a typo in gift wrap")
    d.click("All branches", exact=True)
    d.see("branch search")
    d.click("Add gift cards", exact=True)
    d.see("A card can pay for a part")
    d.click("src/gift.ts")
    if d.size[0] < 860 * d.scale:
        time.sleep(0.6)
        d.shot(out / f"history-commit-{a.size}.png")
        d.press("Back to the list (Esc)")
    d.x.move(1200 * d.scale, 860 * d.scale)
    time.sleep(0.8)


def recover(d, root):
    sample.edits(root)
    begin(d, root, "4 changed files")
    d.do("show-recover")
    d.see("Committed to the wrong branch")
    if d.size[0] < 860 * d.scale:
        time.sleep(0.6)
        d.shot(out / f"recover-list-{a.size}.png")
        d.click("Committed to the wrong branch", exact=True)
    d.see("New branch")
    x, y, w, h = d.spot("New branch", exact=True)
    d.x.click((x + 60) * d.scale, (y + h + 20) * d.scale)
    d.type("gift-vouchers")
    # The cursor would blink in the picture.
    left(d, "Now", 0)
    time.sleep(0.8)


def pulls(d, root):
    from cases import github
    sample.edits(root)
    github(d, root)
    begin(d, root, "4 changed files")
    d.do("show-pulls")
    d.see("Sell gift cards")
    if d.size[0] < 860 * d.scale:
        time.sleep(0.6)
        d.shot(out / f"pulls-list-{a.size}.png")
        d.click("Sell gift cards", exact=True)
    d.see("deploy preview")
    d.spot("src/gift.ts")
    time.sleep(0.8)


def stashes(d, root):
    sample.edits(root)
    d.git("stash", "push", "-qu", "-m", "Gift cards at the till", cwd=root)
    p = root / "src/cart.ts"
    p.write_text(p.read_text().replace("const", "let", 1))
    d.git("stash", "push", "-q", cwd=root)
    d.git("stash", "apply", "-q", "stash@{1}", cwd=root)
    begin(d, root, "4 changed files")
    d.do("show-stashes")
    d.click("Gift cards at the till", exact=True)
    if d.size[0] >= 860 * d.scale:
        d.click("src/cart.ts")
    d.see("Apply")
    time.sleep(0.8)


def first(d, root):
    """The first page with repos from before, and the page for one that is gone."""
    import json
    f = d.dir / "home/.config/perch/settings.json"
    f.parent.mkdir(parents=True, exist_ok=True)
    more = []
    for n in ("tea-shop", "notes", "website", "dotfiles"):
        p = d.dir / "home/code" / n
        p.mkdir(parents=True, exist_ok=True)
        more.append(str(p))
    f.write_text(json.dumps({"repos": more}))
    d.start()
    d.see("A folder on this computer")
    time.sleep(0.6)


def menus(d, root):
    """The pickers and small dialogs."""
    sample.edits(root)
    begin(d, root, "4 changed files")
    end = ("-light" if a.light else "") + ("" if a.size == "1440x900" else "-" + a.size)
    for name, see in [("switch-repo", "Find a repo"), ("switch-branch", "Find a branch"), ("palette", "Branch, repo, file or action"), ("settings", "Name and email"), ("shortcuts", "Commit, while"), ("new-branch", "It starts at"), ("clone-repo", "Paste the address"), ("discard-all", "Your files go back"), ("stash", "Stash changes"), ("saved-states", "Your own checkpoints"), ("about", "Details")]:
        d.do(name)
        d.see(see)
        time.sleep(0.5)
        d.shot(out / f"menu-{name}{end}.png")
        d.key("esc")
        d.key("esc")
        time.sleep(0.4)


def big(d, root):
    """Every screen with 10,000 files and 50,000 commits. PERCH_BIG is a repo from bench.py."""
    import os, shutil
    r = d.dir / "home/code/big"
    shutil.copytree(os.environ["PERCH_BIG"], r)
    # Copied files have new inodes, and git would read each one again and again.
    subprocess.run(["git", "status"], cwd=r, env=d.env, stdout=subprocess.DEVNULL)
    d.start(r, wait="7 changed files")
    d.do("checkpoint")
    d.see("Nothing has changed since the checkpoint")
    (r / "src/part07/file0007.rs").write_text("let changed = 1;\n")
    d.see("0 of 1 reviewed")
    for name, see in [("changes", "big.txt"), ("review", "file0007"), ("agents", ""), ("history", "Change number"), ("pulls", "not on GitHub"), ("stashes", "No stashes"), ("recover", "Everything else")]:
        d.do("show-" + name)
        see and d.see(see)
        time.sleep(1.2)
        d.shot(out / f"big-{name}.png")


def desk(name):
    scheme = "light" if a.light else "dark"
    d = Desk(size=size, scheme=scheme, scale=a.scale)
    root = sample.shop(d, gifts=name != "agents")
    return d, root


out = pathlib.Path(a.folder)
out.mkdir(parents=True, exist_ok=True)
names = a.names or ["changes"]
if len(names) > 1:
    # The accessibility library can follow only one display in a process.
    me = [sys.executable, __file__, a.folder, "--size", a.size, "--scale", str(a.scale)] + ["--light"] * a.light
    jobs = [subprocess.Popen([*me, n]) for n in names]
    sys.exit(max(j.wait() for j in jobs))
d, root = desk(names[0])
with d:
    globals()[names[0]](d, root)
    d.shot(out / f"{names[0]}{'-light' if a.light else ''}{'' if a.size == '1440x900' else '-' + a.size}.png")
