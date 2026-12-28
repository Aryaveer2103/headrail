#!/usr/bin/python3
"""Makes the pictures and films in docs/launch.  Usage: launch.py [pictures] [films] [name...]

Everything runs on a private virtual display with a made-up shop. The agents are
scripts, so a film is the same each time, and the films say so."""

import concurrent.futures, math, pathlib, shutil, signal, subprocess, sys, time

sys.path.insert(0, str(pathlib.Path(__file__).parent))
import sample
from drive import ROOT, Desk
from sample import begin

OUT = ROOT / "docs/launch"
WORK = ROOT / ".scratch/launch"
PICTURES = {"changes": [], "changes-light": ["--light"], "review": [], "agents": [], "history": [], "recover": []}

# The app gets 1280 x 648, and one line of text goes below it.
W, H, BAR = 2560, 1296, 144
FONT, BACK = "Adwaita Sans", "0x0b0c0e"


def picture(name):
    scene = name.removesuffix("-light")
    subprocess.run([sys.executable, str(ROOT / "scripts/ui/look.py"), str(WORK), scene, *PICTURES[name]], check=True)
    subprocess.run(["magick", str(WORK / f"{name}.png"), "-strip", "-colors", "255", "-define", "png:compression-level=9", str(OUT / f"{name}.png")], check=True)


class Film:
    """Records the screen while something happens. `say` puts a line below it."""

    def __init__(self, d, name, repo):
        self.d, self.name, self.repo, self.says = d, name, repo, []
        self.at = [W * 0.62, H * 0.86]

    def __enter__(self):
        d = self.d
        d.x.arrow(64)
        d.x.move(*map(int, self.at))
        time.sleep(0.5)
        self.work = WORK / self.name
        self.work.mkdir(parents=True, exist_ok=True)
        self.raw = self.work / "raw.mkv"
        self.raw.unlink(missing_ok=True)
        self.ff = subprocess.Popen(
            ["ffmpeg", "-y", "-loglevel", "error", "-use_wallclock_as_timestamps", "1", "-f", "x11grab", "-framerate", "30", "-video_size", f"{W}x{H}", "-i", d.display]
            + ["-c:v", "libx264", "-preset", "ultrafast", "-qp", "12", "-pix_fmt", "yuv420p", "-copyts", str(self.raw)],
            stdin=subprocess.PIPE,
        )
        while not self.raw.exists() or self.raw.stat().st_size == 0:
            time.sleep(0.02)
        self.start = time.time()
        return self

    def __exit__(self, kind, *a):
        end = time.time() - self.start
        self.ff.send_signal(signal.SIGINT)
        self.ff.wait()
        if not kind:
            finish(self, end)

    def glide(self, x, y, seconds=0.45):
        steps = int(seconds * 60)
        x0, y0 = self.at
        begin = time.time()
        for i in range(1, steps + 1):
            k = (1 - math.cos(math.pi * i / steps)) / 2
            self.d.x.glide(x0 + (x - x0) * k, y0 + (y - y0) * k)
            time.sleep(max(0, begin + seconds * i / steps - time.time()))
        self.at[:] = x, y

    def tap(self):
        time.sleep(0.12)
        self.d.x.click(int(self.at[0]), int(self.at[1]))

    def to(self, text, kind=None, dx=None, seconds=0.45, **k):
        x, y, w, h = self.d.spot(text, kind, **k)
        self.glide((x + (w // 2 if dx is None else dx)) * 2, (y + h // 2) * 2, seconds)

    def click(self, text, kind=None, **k):
        self.to(text, kind, **k)
        self.tap()

    def button(self, name, last=False):
        """The button with this text, not a label that says the same."""

        def look():
            v = self.d.places()
            boxes = [b[1:5] for b in v if b[0] == "GtkButton" and b[5]]
            inside = lambda p: any(x <= p[1] and y <= p[2] and p[1] + p[3] <= x + w and p[2] + p[4] <= y + h for x, y, w, h in boxes)
            return [p for p in v if p[6] == name and p[3] > 0 and inside(p)]

        p = self.d.wait(look, name)[-1 if last else 0]
        self.glide((p[1] + p[3] / 2) * 2, (p[2] + p[4] / 2) * 2)
        self.tap()

    def type(self, text, pause=0.022):
        for c in text:
            self.d.x.char(c)
            time.sleep(pause)
        time.sleep(0.15)

    def say(self, text):
        self.says.append((time.time() - self.start, text))

    def drag(self, text, onto, at):
        x, y, w, h = self.d.spot(onto, exact=True)
        self.to(text, exact=True, dx=60)
        time.sleep(0.25)
        self.d.x.hold(True)
        self.glide((x + 60) * 2, (y + h * at) * 2, 0.9)
        time.sleep(0.5)
        self.d.x.hold(False)


def desk(**k):
    d = Desk(size=(W, H), scale=2, scheme="dark")
    # Draws the way a normal desktop does. The simple renderer leaves specks behind.
    d.env |= {"XCURSOR_THEME": "Adwaita", "XCURSOR_SIZE": "32", "GSK_RENDERER": "gl"}
    return d, sample.shop(d, **k)


def off_main(f, branch="gift-cards"):
    """Recover moves what is on main by mistake to a branch."""
    d = f.d
    f.click("Recover", exact=True)
    x, y, w, h = d.spot("New branch", exact=True)
    f.glide((x + 60) * 2, (y + h + 20) * 2)
    f.tap()
    f.type(branch)


def moved(f, branch="gift-cards"):
    d = f.d
    d.wait(lambda: d.git("branch", "--show-current", cwd=f.repo).strip() == branch, "the new branch")


def two(f, task="Add gift cards to the checkout"):
    """Two agents get the same task. They stop when a file says so."""
    d = f.d
    f.type(task)
    f.button("Add")
    d.see("No changes yet")
    top = next((d.dir / "home/.local/share/headrail/workspaces").iterdir())
    d.wait(lambda: (top / "codex/src").exists() and (top / "claude/src").exists(), "the copies")
    f.say("Each works in its own copy. You see both, live")
    sample.codex(top / "codex")
    time.sleep(0.7)
    sample.claude(top / "claude")
    d.see("3 of 4 files differ")
    return top


WAIT = 'while [ -e "$HOME" ] && [ ! -e "$HOME/enough" ]; do sleep 0.1; done'


def demo():
    """The main one: two agents, one deleted a test, keep the other, and off main again."""
    d, r = desk(gifts=False)
    with d:
        sample.fake_agents(d, claude=WAIT, codex=WAIT)
        begin(d, r, "No changes")
        d.do("add-agent")
        d.see("Each agent gets its own copy")
        with Film(d, "demo", r) as f:
            f.say("Give two coding agents the same task")
            two(f)
            time.sleep(1.0)
            f.say("One of them deleted a test")
            (d.dir / "home/enough").touch()
            f.click("tests/cart.test.ts")
            time.sleep(1.9)
            d.see("not running")
            f.say("Keep the other one")
            f.button("Keep")
            d.see("4 changed files")
            f.say("Its work is in your folder now. You read it, you commit it")
            time.sleep(0.6)
            f.click("Summary")
            f.type("Add gift cards")
            f.button("Commit 4 to main")
            d.see("Everything is committed.")
            f.say("Wrong branch? Recover shows now, after, and the git commands")
            off_main(f)
            time.sleep(0.9)
            f.button("Move 1 commit")
            moved(f)
            d.see("1 commit moved")
            f.say("Fixed. And there is an Undo")
            f.glide(W * 0.5, H * 0.9)
            time.sleep(1.0)


def film_changes():
    d, r = desk()
    with d:
        sample.edits(r)
        begin(d, r, "4 changed files")
        with Film(d, "film-changes", r) as f:
            f.say("Everything you changed. The ticks are what goes into the commit")
            time.sleep(1.2)
            f.click("src/coupon.ts", dx=-14)
            time.sleep(0.4)
            f.click("src/cart.ts")
            d.see("@@ -5,6 +5,8 @@")
            time.sleep(0.6)
            f.say("Leave out a hunk, or single lines")
            f.click("@@ -5,6 +5,8 @@", dx=-14)
            time.sleep(0.6)
            for line in ('    let sum = Money.zero("EUR");', "    let sum = Money.zero(this.currency);"):
                row = [p for p in d.places() if p[0] == "HeadrailDiffRow" and p[6] == line][-1]
                f.glide((row[1] + 90) * 2, (row[2] + row[4] // 2) * 2, 0.35)
                f.tap()
            time.sleep(0.6)
            f.click("Summary")
            f.type("Empty the cart after an order")
            f.say("Commit. The rest stays in your files, untouched")
            d.key("ctrl+enter")
            d.see("Committed", exact=True)
            f.glide(W * 0.5, H * 0.9)
            time.sleep(2)


def film_review():
    d, r = desk()
    with d:
        begin(d, r, "No changes")
        d.do("show-review")
        time.sleep(0.5)
        with Film(d, "film-review", r) as f:
            f.say("Save a checkpoint before an agent starts")
            d.do("checkpoint")
            d.see("Nothing has changed since the checkpoint")
            time.sleep(1.4)
            f.say("Then see what it changed, while it works")
            sample.agent(r)
            d.see("0 of 4 reviewed")
            time.sleep(1.6)
            f.click("tests/cart.test.ts")
            d.see("is gone. A missing test")
            f.say("Simple rules point at what is easy to miss: a deleted test")
            time.sleep(2.2)
            f.click("Restore file")
            d.see("Restored 1 file")
            f.say("Put one file back, or everything")
            time.sleep(1.3)
            f.click("src/discount.ts")
            f.say("Or a key in the code")
            f.glide(W * 0.6, H * 0.9)
            time.sleep(2)


def film_agents():
    d, r = desk(gifts=False)
    with d:
        sample.fake_agents(d, claude=WAIT, codex=WAIT)
        begin(d, r, "No changes")
        d.do("add-agent")
        d.see("Each agent gets its own copy")
        with Film(d, "film-agents", r) as f:
            f.say("Two agents, the same task, each in a copy of the repo")
            two(f)
            time.sleep(1.0)
            f.say("The same file, side by side")
            time.sleep(1.8)
            f.click("src/gift.ts")
            time.sleep(1.0)
            f.click("tests/cart.test.ts")
            f.say("One of them deleted a test")
            time.sleep(2.0)
            (d.dir / "home/enough").touch()
            d.see("not running")
            f.button("Keep")
            d.see("4 changed files")
            f.say("Keep the better one. It arrives as changes, nothing is committed")
            f.glide(W * 0.6, H * 0.9)
            time.sleep(2.2)


def film_history():
    d, r = desk(gifts=False)
    with d:
        for n, subject in (("wrap", "Add gift bags"), ("cards", "Add gift cards"), ("typo", "Fix a typo in gift bags")):
            sample.write(r, f"src/{n}-new.ts", f"export const {n} = true;\n")
            d.git("add", "-A", cwd=r)
            d.git("commit", "-qm", subject, cwd=r)
        begin(d, r, "No changes")
        d.do("show-history")
        d.see("Fix a typo in gift bags")
        with Film(d, "film-history", r) as f:
            f.say("Three commits that are not pushed yet")
            time.sleep(1.3)
            f.say("Drag one to move it")
            f.drag("Add gift cards", "Fix a typo in gift bags", 0.05)
            d.see("Commit moved. Your files are the same.")
            time.sleep(1.2)
            f.say("Drop one onto another to squash them")
            f.drag("Fix a typo in gift bags", "Add gift bags", 0.5)
            d.see("Squash two commits")
            time.sleep(1.4)
            f.button("Squash", last=True)
            d.wait(lambda: d.git("rev-list", "--count", "origin/main..", cwd=r).strip() == "2", "two commits")
            f.say("Two clean commits. The files are the same, and there is an Undo")
            f.glide(W * 0.5, H * 0.9)
            time.sleep(2)


def film_recover():
    d, r = desk()
    with d:
        begin(d, r, "No changes")
        with Film(d, "film-recover", r) as f:
            f.say("Two commits on main. They belong on a branch")
            time.sleep(1.4)
            f.say("Recover looks at the repo and lists what fits")
            off_main(f)
            f.say("Now, after, what stays the same, and the git commands")
            time.sleep(2.4)
            f.button("Move 2 commits")
            moved(f)
            f.say("Done. Main is clean, and there is an Undo")
            f.glide(W * 0.5, H * 0.9)
            time.sleep(2.2)


def finish(f, end):
    """Adds the line of text below the app and a last card."""
    stamp = lambda s: f"{int(s // 3600)}:{int(s // 60) % 60:02d}:{s % 60:05.2f}"
    last = 1.4 if f.name == "demo" else 1.8
    simulated = f.name in ("demo", "film-agents", "film-review")
    lines = [
        "[Script Info]", "PlayResX: 1920", "PlayResY: 1080", "[V4+ Styles]",
        "Format: Name, Fontname, Fontsize, PrimaryColour, BackColour, Bold, Alignment, MarginL, MarginR, MarginV, BorderStyle, Outline, Shadow",
        f"Style: Say,{FONT},42,&H00F2F2F2,&H00000000,1,1,36,48,33,1,0,0",
        f"Style: Note,{FONT},23,&H009A948F,&H00000000,0,3,48,36,42,1,0,0",
        f"Style: End,{FONT},84,&H00F2F2F2,&H00000000,1,5,48,48,0,1,0,0",
        "[Events]", "Format: Start, End, Style, Text",
    ]
    for i, (t, text) in enumerate(f.says):
        until = f.says[i + 1][0] if i + 1 < len(f.says) else end
        lines.append(f"Dialogue: {stamp(t)},{stamp(until)},Say,{text}")
    if simulated:
        lines.append(f"Dialogue: {stamp(0)},{stamp(end)},Note,Agents simulated by scripts")
    lines.append(f"Dialogue: {stamp(end)},{stamp(end + last)},End," + r"{\pos(960,610)}Headrail{\fs40\b0}\N\NA native git app for Linux\N{\fs28\c&H9A948F&}Alpha, GPL")
    (f.work / "says.ass").write_text("\n".join(lines) + "\n")
    subprocess.run(["rsvg-convert", "-w", "220", str(ROOT / "data/icons/scalable/apps/headrail.svg"), "-o", str(f.work / "icon.png")], check=True)
    mp4 = OUT / f"{f.name}.mp4"
    # The recording has the time of day in it, so the texts can be put in the right place.
    first = subprocess.run(["ffprobe", "-v", "error", "-show_entries", "format=start_time", "-of", "csv=p=0", str(f.raw)], capture_output=True, text=True, check=True)
    skip = max(0, f.start - float(first.stdout))
    graph = (
        f"[0:v]setpts=PTS-STARTPTS,trim={skip:.2f}:{skip + end:.2f},setpts=PTS-STARTPTS,pad={W}:{H + BAR}:0:0:{BACK},scale=1920:1080:flags=lanczos,fps=30,format=yuv420p[app];"
        f"color={BACK}:s=1920x1080:r=30:d={last}[card];[card][1:v]overlay=(W-w)/2:230:shortest=0,format=yuv420p[close];"
        f"[app][close]concat=n=2:v=1[all];[all]ass=says.ass[v]"
    )
    subprocess.run(
        ["ffmpeg", "-y", "-loglevel", "error", "-i", "raw.mkv", "-i", "icon.png", "-filter_complex", graph, "-map", "[v]"]
        + ["-c:v", "libx264", "-preset", "slow", "-crf", "20", "-pix_fmt", "yuv420p", "-movflags", "+faststart", "-t", f"{end + last:.2f}", str(mp4)],
        cwd=f.work, check=True,
    )
    if f.name == "demo":
        subprocess.run(
            ["ffmpeg", "-y", "-loglevel", "error", "-i", str(mp4), "-filter_complex", "fps=10,scale=1200:-1:flags=lanczos,split[a][b];[a]palettegen=max_colors=128:stats_mode=diff[p];[b][p]paletteuse=dither=none:diff_mode=rectangle", str(OUT / "demo.gif")],
            check=True,
        )
    print(f"{end + last:.1f} s")


FILMS = {"demo": demo, "film-changes": film_changes, "film-review": film_review, "film-agents": film_agents, "film-history": film_history, "film-recover": film_recover}

if __name__ == "__main__":
    want = sys.argv[1:] or ["pictures", "films"]
    if want[:1] == ["--one"]:
        FILMS[want[1]]() if want[1] in FILMS else picture(want[1])
        sys.exit()
    # The clicking needs a hook that only debug builds have.
    subprocess.run(["cargo", "build", "-q", "-p", "headrail"], cwd=ROOT, check=True)
    assert shutil.which("ffmpeg"), "ffmpeg is needed"
    OUT.mkdir(exist_ok=True)
    WORK.mkdir(parents=True, exist_ok=True)
    names = [n for w in want for n in {"pictures": PICTURES, "films": FILMS}.get(w, [w])]
    run = lambda n: subprocess.run([sys.executable, __file__, "--one", n], capture_output=True, text=True)
    bad = 0
    # The films last and one at a time, so that they do not stutter.
    with concurrent.futures.ThreadPoolExecutor(3) as pool:
        pictures = [n for n in names if n in PICTURES]
        for n, r in [*zip(pictures, pool.map(run, pictures)), *((n, run(n)) for n in names if n in FILMS)]:
            print(n, "ok" if r.returncode == 0 else "FAILED", (r.stdout + r.stderr)[-1500:] if r.returncode or n in FILMS else "", flush=True)
            bad += r.returncode != 0
    sys.exit(bad > 0)
