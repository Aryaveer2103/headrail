#!/usr/bin/python3
"""Makes the pictures and the demo video in docs/launch.  Usage: launch.py [pictures] [video]

Everything runs on a private virtual display with a made-up repo. The "agent" is
demo.agent_steps, a script that edits four files, so the video is the same each time."""

import concurrent.futures, math, pathlib, shutil, signal, subprocess, sys, time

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


def history():
    with Desk(size=(2400, 1500), scale=2, scheme="dark") as d:
        r = demo.shop(d)
        d.start(r, wait="Everything is committed")
        d.do("show-history")
        d.click("Test the cart")
        d.see("The negative total happened to a real customer")
        away(d)
        save(d, "history-dark")


def dark():
    review("review-dark", "dark")


W, H, BAR = 2560, 1296, 144


def video():
    work = ROOT / ".scratch/launch"
    work.mkdir(parents=True, exist_ok=True)
    says = []
    with Desk(size=(W, H), scale=2) as d:
        at = [W * 0.62, H * 0.8]

        def glide(x, y, seconds=0.45):
            steps = int(seconds * 60)
            x0, y0 = at
            for i in range(1, steps + 1):
                k = (1 - math.cos(math.pi * i / steps)) / 2
                d.x.move(int(x0 + (x - x0) * k), int(y0 + (y - y0) * k))
                time.sleep(seconds / steps)
            at[:] = x, y

        def click(text, kind=None, **k):
            x, y, w, h = d.spot(text, kind, **k)
            glide((x + w // 2) * 2, (y + h // 2) * 2)
            time.sleep(0.15)
            d.x.click(at[0], at[1])

        def say(text):
            says.append((time.time() - start, text))

        r = demo.shop(d)
        # Draws the way a normal desktop does. The simple renderer leaves specks behind.
        d.env |= {"XCURSOR_THEME": "Adwaita", "XCURSOR_SIZE": "32", "GSK_RENDERER": "gl"}
        d.start(r, wait="Everything is committed")
        d.x.arrow(64)
        d.do("show-review")
        d.see("Check what your agent did")
        d.x.move(*map(int, at))
        time.sleep(0.5)
        raw = work / "raw.mkv"
        ff = subprocess.Popen(
            ["ffmpeg", "-y", "-loglevel", "error", "-use_wallclock_as_timestamps", "1", "-f", "x11grab", "-framerate", "30", "-video_size", f"{W}x{H}", "-i", d.display]
            + ["-c:v", "libx264", "-preset", "ultrafast", "-qp", "12", "-pix_fmt", "yuv420p", "-copyts", str(raw)],
            stdin=subprocess.PIPE,
        )
        while not raw.exists() or raw.stat().st_size == 0:
            time.sleep(0.02)
        start = time.time()
        say("Before the agent starts: save a checkpoint")
        time.sleep(0.7)
        click("Save checkpoint")
        d.see("Nothing has changed since the checkpoint")
        # Off the button, or its hint covers the list.
        glide(W * 0.55, H * 0.8)
        time.sleep(0.2)
        for name, step in demo.agent_steps(r):
            say(f"Simulated agent: editing {name}")
            step()
            time.sleep(0.75)
        d.see("0 of 4 reviewed")
        time.sleep(0.4)
        say("Perch marks what deserves a second look")
        click("cart.test.ts")
        d.see("1 test was removed")
        time.sleep(1.5)
        say("The agent deleted a test. One click puts it back")
        click("Put back")
        d.see("Restored 1 file")
        time.sleep(1.2)
        say("It also left what looks like a secret key in the code")
        click("discount.ts")
        d.see("Possible secret")
        time.sleep(2.0)
        end = time.time() - start
        ff.send_signal(signal.SIGINT)
        ff.wait()
    finish(work, raw, says, start, end)


def finish(work, raw, says, start, end):
    """Adds the line of text below the app and a last card."""
    stamp = lambda s: f"{int(s // 3600)}:{int(s // 60) % 60:02d}:{s % 60:05.2f}"
    last = 2.0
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
    lines.append(f"Dialogue: {stamp(0)},{stamp(end)},Note,The agent is simulated by a script")
    lines.append(f"Dialogue: {stamp(end)},{stamp(end + last)},End," + r"{\pos(960,600)}Perch{\fs42\b0}\N\NA native git app for Linux\N{\fs30}Early alpha, free software")
    ass.write_text("\n".join(lines) + "\n")
    icon = work / "icon.png"
    subprocess.run(["rsvg-convert", "-w", "260", str(ROOT / "data/icons/scalable/apps/perch.svg"), "-o", str(icon)], check=True)
    mp4 = OUT / "demo.mp4"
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
    subprocess.run(
        ["ffmpeg", "-y", "-loglevel", "error", "-i", str(mp4), "-filter_complex", "fps=10,scale=960:-1:flags=lanczos,split[a][b];[a]palettegen=max_colors=160:stats_mode=diff[p];[b][p]paletteuse=dither=none:diff_mode=rectangle", str(OUT / "demo.gif")],
        check=True,
    )
    print(f"video: {end + last:.1f} s")


JOBS = {"review": review, "changes": changes, "history": history, "dark": dark, "video": video}

if __name__ == "__main__":
    want = sys.argv[1:] or ["pictures", "video"]
    if want[:1] == ["--one"]:
        JOBS[want[1]]()
        sys.exit()
    # The clicking needs a hook that only debug builds have.
    subprocess.run(["cargo", "build", "-q", "-p", "perch"], cwd=ROOT, check=True)
    assert shutil.which("ffmpeg"), "ffmpeg is needed"
    OUT.mkdir(exist_ok=True)
    names = [n for w in want for n in (["review", "changes", "history", "dark"] if w == "pictures" else [w])]
    bad = 0
    # The video last and alone, so that it does not stutter.
    with concurrent.futures.ThreadPoolExecutor(4) as pool:
        run = lambda n: subprocess.run([sys.executable, __file__, "--one", n], capture_output=True, text=True)
        pictures = [n for n in names if n != "video"]
        for n, r in [*zip(pictures, pool.map(run, pictures)), *((n, run(n)) for n in names if n == "video")]:
            print(n, "ok" if r.returncode == 0 else "FAILED", (r.stdout + r.stderr)[-1500:] if r.returncode or n == "video" else "")
            bad += r.returncode != 0
    sys.exit(bad > 0)
