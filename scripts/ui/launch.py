#!/usr/bin/python3
"""Makes the pictures and the demo video in docs/launch.  Usage: launch.py [pictures] [video]

Everything runs on a private virtual display with a made-up repo. The "agent" is
demo.agent_steps, a script that edits four files, so the video is the same each time."""

import concurrent.futures, math, pathlib, re, shutil, signal, subprocess, sys, time

sys.path.insert(0, str(pathlib.Path(__file__).parent))
import cases, demo
from drive import ROOT, Desk

OUT = ROOT / "docs/launch"
FONT = "Adwaita Sans"


def save(d, name):
    raw = d.shot(str(ROOT / f".scratch/launch/{name}.png"))
    subprocess.run(["magick", str(raw), "-shave", "10x10", "-strip", "-colors", "255", "-define", "png:compression-level=9", str(OUT / f"{name}.png")], check=True)


def away(d):
    """Takes the pointer off everything, so that no hint covers the picture."""
    d.x.move(d.size[0] - 4, d.size[1] - 4)
    time.sleep(0.6)


def review(name="review", scheme="light"):
    with Desk(size=(2400, 1500), scale=2, scheme=scheme) as d:
        r = demo.shop(d)
        d.start(r, wait="Everything is committed")
        d.do("checkpoint")
        d.do("show-review")
        demo.agent(r)
        d.see("0 of 4 reviewed")
        d.click("package.json")
        d.do("mark-reviewed")
        d.see("1 of 4 reviewed")
        d.click("cart.test.ts")
        d.see("1 test was removed")
        time.sleep(4)
        away(d)
        save(d, name)


def changes():
    with Desk(size=(2400, 1500), scale=2) as d:
        r = demo.shop(d)
        demo.edit(r)
        d.start(r, wait="cart.ts")
        d.click("cart.ts")
        d.see("Removes everything")
        cases.tick(d, "coupon.ts")
        d.see("Commit 2 files to main")
        # The first block and one changed line stay out of this commit.
        d.click("Lines 5", dx=-20)
        for line in ("let sum = Money.zero(this.currency);", 'let sum = Money.zero("EUR");'):
            d.click(line, "Row", dx=8)
        d.do("commit-message")
        d.type("Empty the cart after an order")
        away(d)
        save(d, "changes")


def busy_shop(d):
    """The shop with three more branches, two of them merged."""
    r = demo.shop(d)
    work = {
        "gift-wrap": ("main~2", ["Wrap a gift", "Choose the paper"]),
        "search": ("main~1", ["Search by name", "Search by price"]),
        "faster-start": ("main", ["Load pictures later"]),
    }
    for n, (start, subjects) in work.items():
        d.git("switch", "-qc", n, start, cwd=r)
        for i, subject in enumerate(subjects):
            demo.write(r, f"src/{n}-{i}.ts", f"export const {n.replace('-', '_')}{i} = true;\n")
            d.git("add", "-A", cwd=r)
            d.git("commit", "-qm", subject, cwd=r)
    d.git("switch", "-q", "main", cwd=r)
    for n in ("gift-wrap", "search"):
        d.git("merge", "-q", "--no-ff", "-m", f"Merge {n}", n, cwd=r)
    return r


def graph():
    with Desk(size=(2400, 1500), scale=2, scheme="dark") as d:
        r = busy_shop(d)
        d.start(r, wait="Everything is committed")
        d.do("show-history")
        d.see("All branches")
        d.do("all-branches")
        d.click("Merge gift-wrap", exact=True)
        d.see("joins two branches")
        away(d)
        save(d, "graph-dark")


def two_commits(d, r):
    """On main, where they do not belong."""
    demo.write(r, "src/gift.ts", "export const giftCard = { value: 2500 };\n")
    d.git("add", "-A", cwd=r)
    d.git("commit", "-qm", "Add gift cards", cwd=r)
    demo.write(r, "src/gift.test.ts", 'test("a gift card has a value", () => {});\n')
    d.git("add", "-A", cwd=r)
    d.git("commit", "-qm", "Test gift cards", cwd=r)


def oh_no():
    with Desk(size=(2400, 1500), scale=2) as d:
        r = demo.shop(d)
        two_commits(d, r)
        d.start(r, wait="Everything is committed")
        d.do("oh-no")
        d.click("I committed to the wrong branch")
        d.see("What Perch will do")
        time.sleep(0.6)
        d.type("gift-vouchers")
        away(d)
        save(d, "oh-no")


CLAUDE = """sleep 1.2
printf '\\nexport function empty(cart) {\\n  cart.lines = [];\\n}\\n' >>src/cart.ts
sleep 1.4; printf 'test("an empty cart costs nothing", () => {});\\n' >>tests/cart.test.ts
sleep 1.2; printf '\\nThe cart is empty after an order.\\n' >>README.md
sleep 600"""
CODEX = """sleep 1.8
printf '\\nexport const empty = () => new Cart();\\n' >>src/cart.ts
sleep 1.6; printf 'export const API_KEY = "sk-KEY";\\n' >src/checkout.ts
sleep 600""".replace("KEY", "live4f9a2c7be81d4e60" * 2)


def parallel():
    with Desk(size=(2100, 1240), scale=2) as d:
        cases.fake_agents(d, claude=CLAUDE, codex=CODEX)
        r = demo.shop(d)
        d.start(r, wait="Everything is committed")
        d.do("parallel")
        d.see("New workspaces")
        time.sleep(0.6)
        d.press("Make them", exact=True)
        d.see("3 files changed")
        d.see("1 warning")
        away(d)
        save(d, "parallel")
        d.press("Compare\u2026", exact=True)
        d.see("Both changed this file")
        away(d)
        save(d, "compare")


def dark():
    review("review-dark", "dark")


W, H, BAR = 2560, 1296, 144


class Film:
    """Records the screen while something happens. `say` puts a line below it."""

    def __init__(self, d, name, repo):
        self.d, self.name, self.repo, self.says = d, name, repo, []
        self.at = [W * 0.62, H * 0.8]
        # Draws the way a normal desktop does. The simple renderer leaves specks behind.
        d.env |= {"XCURSOR_THEME": "Adwaita", "XCURSOR_SIZE": "32", "GSK_RENDERER": "gl"}

    def __enter__(self):
        d = self.d
        d.x.arrow(64)
        d.x.move(*map(int, self.at))
        time.sleep(0.5)
        work = ROOT / ".scratch/launch" / self.name
        work.mkdir(parents=True, exist_ok=True)
        self.work, self.raw = work, work / "raw.mkv"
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
            finish(self.work, self.raw, self.says, self.start, end, self.name)

    def glide(self, x, y, seconds=0.45):
        steps = int(seconds * 60)
        x0, y0 = self.at
        begin = time.time()
        for i in range(1, steps + 1):
            k = (1 - math.cos(math.pi * i / steps)) / 2
            self.d.x.glide(x0 + (x - x0) * k, y0 + (y - y0) * k)
            time.sleep(max(0, begin + seconds * i / steps - time.time()))
        self.at[:] = x, y

    def to(self, text, kind=None, dy=0.5, seconds=0.45, **k):
        x, y, w, h = self.d.spot(text, kind, **k)
        self.glide((x + w // 2) * 2, (y + h * dy) * 2, seconds)

    def click(self, text, kind=None, **k):
        self.to(text, kind, **k)
        time.sleep(0.15)
        self.d.x.click(int(self.at[0]), int(self.at[1]))

    def press(self, name):
        """A button without a text of its own."""
        n = self.d.wait(lambda: self.d.find(name, role="button"), name)
        e = n.get_extents(self.d.Atspi.CoordType.WINDOW)
        self.glide((e.x + e.width / 2) * 2, (e.y + e.height / 2) * 2)
        time.sleep(0.15)
        self.d.x.click(int(self.at[0]), int(self.at[1]))

    def type(self, text):
        for c in text:
            self.d.x.char(c)
            time.sleep(0.05)

    def say(self, text):
        self.says.append((time.time() - self.start, text))

    def rest(self):
        self.glide(W * 0.6, H * 0.93)


def wrong_branch(f, slow=True):
    d = f.d
    f.say("Oh no: two commits on main. They belong on a branch")
    if slow:
        f.to("Send 2 commits (push)")
    time.sleep(1.0 if slow else 0.3)
    f.click_help()
    d.see("This fits what Perch sees here")
    f.say("Perch looks at the repo and puts what fits at the top")
    time.sleep(1.3)
    f.click("I committed to the wrong branch")
    d.see("What Perch will do")
    f.say("It says what it will do, and what it leaves alone")
    time.sleep(0.8)
    f.type("gift-vouchers")
    time.sleep(0.5)
    f.click("Move the commits", exact=True)
    d.gone("What Perch will do")
    d.wait(lambda: d.git("branch", "--show-current", cwd=f.repo).strip() == "gift-vouchers", "the new branch")
    f.say("Done. Main is clean, and there is an Undo")
    if slow:
        f.rest()
    time.sleep(1.6)


def help_button(self):
    x, y, w, h = next(p[1:5] for p in self.d.places() if p[0] == "Button" and "lifebuoy" in p[6].lower() or p[6].startswith("Oh no! Something"))
    self.glide((x + w / 2) * 2, (y + h / 2) * 2)
    time.sleep(0.15)
    self.d.x.click(int(self.at[0]), int(self.at[1]))


Film.click_help = help_button


def two_agents(f, compare=True):
    d = f.d
    d.do("parallel", pause=0)
    f.say("Give two agents the same task, each in a copy of the repo")
    d.see("New workspaces")
    time.sleep(0.9)
    f.click("Make them", exact=True)
    d.see("Claude Code is running")
    f.say("One screen shows what each of them does")
    d.see("3 files changed")
    d.see("1 warning")
    time.sleep(1.0)
    if compare:
        f.click("Compare\u2026", exact=True)
        d.see("Both changed this file")
        f.say("Compare them file by file")
        time.sleep(1.8)
        d.key("esc")
        time.sleep(0.5)
    f.say("Keep the better one")
    # The first card is the first agent.
    f.click("Keep this one", exact=True)
    d.see("Keep it already?")
    time.sleep(0.4)
    f.click("Keep it", exact=True, last=True)
    d.see("Nothing is committed yet")
    f.say("Its work is in your folder now, as changes to read. Nothing is committed")
    f.rest()
    time.sleep(1.8 if compare else 1.0)


def film_oh_no():
    with Desk(size=(W, H), scale=2) as d:
        r = demo.shop(d)
        two_commits(d, r)
        f = Film(d, "oh-no", r)
        d.start(r, wait="Everything is committed")
        with f:
            wrong_branch(f)


def film_agents():
    with Desk(size=(W, H), scale=2) as d:
        cases.fake_agents(d, claude=CLAUDE, codex=CODEX)
        r = demo.shop(d)
        f = Film(d, "two-agents", r)
        d.start(r, wait="Everything is committed")
        with f:
            two_agents(f)


def three_commits(d):
    r = demo.shop(d)
    for n, subject in (("wrap", "Add gift wrap"), ("cards", "Add gift cards"), ("typo", "Fix a typo in gift wrap")):
        demo.write(r, f"src/{n}.ts", f"export const {n} = true;\n")
        d.git("add", "-A", cwd=r)
        d.git("commit", "-qm", subject, cwd=r)
    return r


def clean_up():
    with Desk(size=(2400, 1500), scale=2) as d:
        r = three_commits(d)
        d.start(r, wait="Everything is committed")
        d.do("show-history")
        d.see("Fix a typo in gift wrap")
        d.drag("Fix a typo in gift wrap", "Add gift wrap", at=0.5)
        d.see("Make one commit of two")
        away(d)
        save(d, "clean-up")


def film_clean_up():
    with Desk(size=(W, H), scale=2) as d:
        r = three_commits(d)
        f = Film(d, "clean-up", r)
        d.start(r, wait="Everything is committed")
        d.do("show-history")
        d.see("Fix a typo in gift wrap")
        with f:

            def drag(text, onto, dy):
                x, y, w, h = d.spot(onto, exact=True)
                f.to(text, exact=True)
                time.sleep(0.3)
                d.x.hold(True)
                f.glide((x + 40) * 2, (y + h * dy) * 2, 0.9)
                time.sleep(0.5)
                d.x.hold(False)

            f.say("Three commits that nobody has seen yet")
            time.sleep(1.3)
            f.say("Drag one to move it")
            drag("Add gift cards", "Fix a typo in gift wrap", 0.15)
            d.see("Your files are the same")
            time.sleep(1.2)
            f.say("Drop one onto another to combine them")
            drag("Fix a typo in gift wrap", "Add gift wrap", 0.9)
            d.see("Make one commit of two")
            time.sleep(1.2)
            f.click("Combine", exact=True)
            d.wait(lambda: d.git("rev-list", "--count", "origin/main..", cwd=r).strip() == "2", "two commits")
            f.say("Two clean commits. The files are the same, and there is an Undo")
            f.rest()
            time.sleep(1.8)


def video():
    """The long one: the button for trouble first, then the two agents."""
    with Desk(size=(W, H), scale=2) as d:
        # Twice as fast as in the clip of their own.
        quick = lambda script: re.sub(r"sleep (\d\.\d)", lambda m: f"sleep {float(m[1]) / 2}", script)
        cases.fake_agents(d, claude=quick(CLAUDE), codex=quick(CODEX))
        r = demo.shop(d)
        two_commits(d, r)
        f = Film(d, "demo", r)
        d.start(r, wait="Everything is committed")
        with f:
            wrong_branch(f, slow=False)
            two_agents(f, compare=False)


def finish(work, raw, says, start, end, name):
    """Adds the line of text below the app and a last card."""
    stamp = lambda s: f"{int(s // 3600)}:{int(s // 60) % 60:02d}:{s % 60:05.2f}"
    last = 1.4 if name == "demo" else 2.0
    ass = work / "says.ass"
    lines = [
        "[Script Info]", "PlayResX: 1920", "PlayResY: 1080", "[V4+ Styles]",
        "Format: Name, Fontname, Fontsize, PrimaryColour, BackColour, Bold, Alignment, MarginL, MarginR, MarginV, BorderStyle, Outline, Shadow",
        f"Style: Say,{FONT},42,&H00FFFFFF,&H00000000,1,1,48,48,33,1,0,0",
        f"Style: Note,{FONT},24,&H00D5E8E2,&H00000000,0,3,48,48,42,1,0,0",
        f"Style: End,{FONT},84,&H00FFFFFF,&H00000000,1,5,48,48,0,1,0,0",
        "[Events]", "Format: Start, End, Style, Text",
    ]
    for i, (t, text) in enumerate(says):
        until = says[i + 1][0] if i + 1 < len(says) else end
        lines.append(f"Dialogue: {stamp(t)},{stamp(until)},Say,{text}")
    if name in ("demo", "two-agents"):
        lines.append(f"Dialogue: {stamp(0)},{stamp(end)},Note,The agents are simulated by scripts")
    lines.append(f"Dialogue: {stamp(end)},{stamp(end + last)},End," + r"{\pos(960,600)}Perch{\fs42\b0}\N\NA native git app for Linux\N{\fs30}Early alpha, free software")
    ass.write_text("\n".join(lines) + "\n")
    icon = work / "icon.png"
    subprocess.run(["rsvg-convert", "-w", "260", str(ROOT / "data/icons/scalable/apps/perch.svg"), "-o", str(icon)], check=True)
    mp4 = OUT / f"{name}.mp4"
    # The recording has the time of day in it, so the texts can be put in the right place.
    first = subprocess.run(["ffprobe", "-v", "error", "-show_entries", "format=start_time", "-of", "csv=p=0", str(raw)], capture_output=True, text=True, check=True)
    skip = max(0, start - float(first.stdout))
    graph = (
        f"[0:v]setpts=PTS-STARTPTS,trim={skip:.2f}:{skip + end:.2f},setpts=PTS-STARTPTS,pad={W}:{H + BAR}:0:0:0x0b4f49,scale=1920:1080:flags=lanczos,fps=30,format=yuv420p[app];"
        f"color=0x0b4f49:s=1920x1080:r=30:d={last}[card];[card][1:v]overlay=(W-w)/2:190:shortest=0,format=yuv420p[close];"
        f"[app][close]concat=n=2:v=1[all];[all]ass={ass.name}[v]"
    )
    subprocess.run(
        ["ffmpeg", "-y", "-loglevel", "error", "-i", raw.name, "-i", icon.name, "-filter_complex", graph, "-map", "[v]"]
        + ["-c:v", "libx264", "-preset", "slow", "-crf", "20", "-pix_fmt", "yuv420p", "-movflags", "+faststart", "-t", f"{end + last:.2f}", str(mp4)],
        cwd=work, check=True,
    )
    if name == "demo":
        subprocess.run(
            ["ffmpeg", "-y", "-loglevel", "error", "-i", str(mp4), "-filter_complex", "fps=10,scale=960:-1:flags=lanczos,split[a][b];[a]palettegen=max_colors=160:stats_mode=diff[p];[b][p]paletteuse=dither=none:diff_mode=rectangle", str(OUT / "demo.gif")],
            check=True,
        )
    print(f"video: {end + last:.1f} s")


PICTURES = {"review": review, "changes": changes, "graph": graph, "dark": dark, "oh-no": oh_no, "parallel": parallel, "clean-up": clean_up}
VIDEOS = {"demo": video, "film-oh-no": film_oh_no, "film-agents": film_agents, "film-clean-up": film_clean_up}
JOBS = PICTURES | VIDEOS

if __name__ == "__main__":
    want = sys.argv[1:] or ["pictures", "video"]
    if want[:1] == ["--one"]:
        JOBS[want[1]]()
        sys.exit()
    # The clicking needs a hook that only debug builds have.
    subprocess.run(["cargo", "build", "-q", "-p", "perch"], cwd=ROOT, check=True)
    assert shutil.which("ffmpeg"), "ffmpeg is needed"
    OUT.mkdir(exist_ok=True)
    names = [n for w in want for n in {"pictures": PICTURES, "video": VIDEOS}.get(w, [w])]
    bad = 0
    # The videos last and one at a time, so that they do not stutter.
    with concurrent.futures.ThreadPoolExecutor(4) as pool:
        run = lambda n: subprocess.run([sys.executable, __file__, "--one", n], capture_output=True, text=True)
        pictures = [n for n in names if n in PICTURES]
        for n, r in [*zip(pictures, pool.map(run, pictures)), *((n, run(n)) for n in names if n in VIDEOS)]:
            print(n, "ok" if r.returncode == 0 else "FAILED", (r.stdout + r.stderr)[-1500:] if r.returncode or n in VIDEOS else "")
            bad += r.returncode != 0
    sys.exit(bad > 0)
