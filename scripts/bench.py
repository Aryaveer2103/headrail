#!/usr/bin/python3
"""Measures the release build and compares it with the targets.

    cargo build --release -p headrail && cargo build --release -p headrail-core --example bench
    scripts/bench.py [--quick] [--write]      # --write updates docs/performance.md

Everything runs on a private virtual display with made-up repos."""

import datetime, os, pathlib, platform, re, statistics, subprocess, sys, time

ROOT = pathlib.Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "scripts/ui"))
import demo
from drive import APP_ID, Desk

QUICK = "--quick" in sys.argv
BIN = ROOT / "target/release/headrail"
CORE = ROOT / "target/release/examples/bench"
results = []


def report(name, value, unit, target=None):
    ok = "" if target is None else ("yes" if value <= target else "NO")
    results.append((name, f"{value:.0f} {unit}" if value >= 10 else f"{value:.1f} {unit}", "" if target is None else f"{target} {unit}", ok))
    print(f"  {name}: {results[-1][1]}" + (f"  (target {target}, {'ok' if ok == 'yes' else 'MISSED'})" if target else ""), flush=True)


def log(d):
    return (d.dir / "log").read_text() if (d.dir / "log").exists() else ""


def notes(d, what):
    return [[float(x) for x in l.split()[2:]] for l in log(d).splitlines() if l.startswith(f"timing: {what} ")]


def wait_notes(d, what, n, seconds=20):
    end = time.time() + seconds
    while len(notes(d, what)) < n:
        assert time.time() < end, f"no {what}\n{log(d)}"
        assert d.app.poll() is None, log(d)
        time.sleep(0.01)
    return notes(d, what)


def pss(d):
    t = pathlib.Path(f"/proc/{d.app.pid}/smaps_rollup").read_text()
    return int(re.search(r"^Pss:\s+(\d+)", t, re.M)[1]) / 1024


def cpu(d):
    f = pathlib.Path(f"/proc/{d.app.pid}/stat").read_text().rsplit(")", 1)[1].split()
    # The app itself, and the git programs that it started.
    return sum(map(int, f[11:15])) / os.sysconf("SC_CLK_TCK")


class Bus:
    """Quick calls to the app, without starting a program for each."""

    def __init__(self, d):
        from gi.repository import Gio, GLib
        self.GLib, self.Gio = GLib, Gio
        self.c = Gio.DBusConnection.new_for_address_sync(d.env["DBUS_SESSION_BUS_ADDRESS"], Gio.DBusConnectionFlags.AUTHENTICATION_CLIENT | Gio.DBusConnectionFlags.MESSAGE_BUS_CONNECTION, None, None)
        self.id = APP_ID
        self.path = "/" + self.id.replace(".", "/")

    def do(self, action):
        self.c.call_sync(self.id, self.path + "/window/1", "org.gtk.Actions", "Activate", self.GLib.Variant("(sava{sv})", (action, [], {})), None, 0, 5000, None)

    def open(self, folder):
        """In the first window, not in one of its own."""
        v = self.GLib.Variant("(sava{sv})", ("timing-open", [self.GLib.Variant("s", str(folder))], {}))
        self.c.call_sync(self.id, self.path + "/window/1", "org.gtk.Actions", "Activate", v, None, 0, 5000, None)


def fast_import(root, blocks):
    root.mkdir(parents=True)
    env = {"HOME": str(root.parent), "PATH": os.environ["PATH"], "GIT_CONFIG_NOSYSTEM": "1"}
    subprocess.run(["git", "init", "-qb", "main", str(root)], env=env, check=True)
    p = subprocess.Popen(["git", "-C", str(root), "fast-import", "--quiet"], stdin=subprocess.PIPE, env=env)
    for b in blocks:
        p.stdin.write(b)
    p.stdin.close()
    assert p.wait() == 0
    subprocess.run(["git", "-C", str(root), "reset", "-q", "--hard"], env=env, check=True)
    subprocess.run(["git", "-C", str(root), "repack", "-adq"], env=env, check=True)
    subprocess.run(["git", "-C", str(root), "commit-graph", "write"], env=env, check=True, stderr=subprocess.DEVNULL)


def data(b):
    return b"data %d\n%s\n" % (len(b), b)


def big_repo(root):
    """10,000 files, and 50,000 commits that each change one of them, on six
    branches that are merged into main again and again."""
    now = int(time.time())

    def blocks():
        yield b"commit refs/heads/main\nmark :1\ncommitter A Person <a@example.com> %d +0000\n" % (now - 50_000 * 600) + data(b"Start")
        for i in range(10_000):
            yield b"M 644 inline src/part%02d/file%04d.rs\n" % (i % 100, i) + data(b"".join(b"let value_%d = %d;\n" % (n, n * i) for n in range(40)))
        yield b"M 644 inline big.txt\n" + data(b"".join(b"line %d of a long file\n" % n for n in range(12_000)))
        last = [1] * 6
        for i in range(1, 50_000):
            lane = i % 6
            name = b"side%d" % lane if lane else b"main"
            yield b"commit refs/heads/%s\nmark :%d\ncommitter Person %d <p%d@example.com> %d +0000\n" % (name, i + 1, i % 40, i % 40, now - (50_000 - i) * 600)
            yield data(b"Change number %d in part %d" % (i, i % 100)) + b"from :%d\n" % last[lane]
            last[lane] = i + 1
            if i % 12 == 0:
                side = i // 12 % 5 + 1
                yield b"merge :%d\n" % last[side]
                last[side] = i + 1
            yield b"M 644 inline src/part%02d/file%04d.rs\n" % (i % 100, i % 10_000) + data(b"let value = %d;\n" % i)

    fast_import(root, blocks())
    # A diff with 10,000 changed lines, and a few ordinary changes.
    p = root / "big.txt"
    p.write_text("".join(f"line {n} of a longer file\n" if n < 5000 else f"line {n} of a long file\n" for n in range(12_000)))
    for i in range(5):
        (root / f"src/part00/file{i * 100:04d}.rs").write_text("let changed = true;\n")
    (root / "new.txt").write_text("new\n")


def scroll(d, bus, x, y, seconds):
    """Turns the mouse wheel without pause, and returns the frame numbers."""
    bus.do("timing")
    n = len(wait_notes(d, "frames", 1))
    end = time.time() + seconds
    while time.time() < end:
        d.x.scroll(x, y, 1)
        time.sleep(0.008)
    bus.do("timing")
    return wait_notes(d, "frames", n + 1)[-1]


def main():
        # What a normal desktop uses, though without a graphics card here.
    renderer = os.environ.setdefault("HEADRAIL_UI_RENDERER", "gl")
    print(f"drawing with {renderer}")
    with Desk(binary=BIN) as d:
        # Reading the screen for tests costs memory, so it is off here.
        d.env |= {"HEADRAIL_TIMING": "1", "GTK_A11Y": "none"}
        d.wait = lambda test, what="", seconds=5: time.sleep(0.3)
        code = d.dir / "home/code"
        small = [demo.shop(d, f"shop-{i}") for i in range(3)]
        demo.edit(small[0])
        big = code / "big"
        big_repo(big)

        print("start")
        starts = []
        for i in range(4 if QUICK else 8):
            (d.dir / "log").unlink(missing_ok=True)
            d.start(small[0])
            starts.append((wait_notes(d, "first-frame", 1)[0][0], wait_notes(d, "usable", 1)[0][0]))
            d.app.terminate()
            d.app.wait()
            if i == 0:
                starts.clear()  # the first one reads everything from the disk
        report("window on the screen, warm start", statistics.median(s[0] for s in starts), "ms", 500)
        
        report("repo open with its changes listed, warm start", statistics.median(s[1] for s in starts), "ms", 500)

        print("memory")
        (d.dir / "log").unlink(missing_ok=True)
        d.start(small[0])
        bus = Bus(d)
        time.sleep(1.5)
        report("memory with a normal repo (PSS)", pss(d), "MB", 150)
        n = 0
        rounds = 100 if QUICK else 500
        marks = []
        for i in range(rounds):
            bus.open(small[(i + 1) % 3])
            n += 1
            wait_notes(d, "repo-shown", n + 1)
            bus.do("refresh")
            if i + 1 in (rounds // 5, rounds):
                time.sleep(1)
                marks.append(pss(d))
        report(f"memory after {rounds} switches and refreshes", marks[1], "MB", 150)
        report(f"growth between switch {rounds // 5} and {rounds}", max(0, marks[1] - marks[0]), "MB", 5)

        print("idle")
        time.sleep(2)
        a, span = cpu(d), 5 if QUICK else 15
        time.sleep(span)
        report("processor time when idle", (cpu(d) - a) / span * 100, "%", 1)

        print("big repo")
        before = len(notes(d, "repo-shown"))
        bus.open(big)
        opened = wait_notes(d, "repo-shown", before + 1)[-1][0]
        report("open the repo with 10,000 files and 50,000 commits", opened, "ms")
        time.sleep(1)
        seen = len(notes(d, "refreshed"))
        for i in range(9):
            bus.do("refresh")
            wait_notes(d, "refreshed", seen + i + 1)
        report("refresh in the app, 10,000 files", statistics.median(x[0] for x in notes(d, "refreshed")[seen:]), "ms", 200)
        # big.txt comes first in the list, so its diff is on the screen.
        time.sleep(0.5)
        f = scroll(d, bus, 800, 400, 4)
        report("10,000-line diff: frames per second while scrolling", f[0] / 4, "fps")
        report("10,000-line diff: time per frame, 95% of frames", f[2], "ms", 16)
        report("10,000-line diff: slowest frame", f[3], "ms")
        bus.do("show-history")
        time.sleep(1.5)
        f = scroll(d, bus, 600, 250, 6)
        report("history of 50,000: frames per second while scrolling", f[0] / 6, "fps")
        report("history of 50,000: time per frame, 95% of frames", f[2], "ms", 16)
        report("history of 50,000: slowest frame", f[3], "ms")
        bus.do("all-branches")
        time.sleep(1.5)
        f = scroll(d, bus, 600, 250, 6)
        report("graph of 50,000: frames per second while scrolling", f[0] / 6, "fps")
        report("graph of 50,000: time per frame, 95% of frames", f[2], "ms", 16)
        report("graph of 50,000: slowest frame", f[3], "ms")
        bus.do("all-branches")
        report("memory with the big repo, after scrolling (PSS)", pss(d), "MB", 150)

        print("engine")
        out = subprocess.run([str(CORE), str(big)], env=d.env, capture_output=True, text=True)
        assert out.returncode == 0, out.stderr
        for l in out.stdout.splitlines():
            name, ms = l.split("\t")
            report("engine: " + name, float(ms), "ms", 200 if name == "status" else None)

    if "--write" in sys.argv:
        cpu_name = re.search(r"model name\s*:\s*(.*)", pathlib.Path("/proc/cpuinfo").read_text())[1]
        f = ROOT / "docs/performance.md"
        head = f.read_text().split("<!-- numbers -->")[0]
        rows = "\n".join(f"| {a} | {b} | {c} | {o} |" for a, b, c, o in results)
        f.write_text(f"{head}<!-- numbers -->\nMeasured on {datetime.date.today()} with {cpu_name}, Linux {platform.release()}, {subprocess.run(['git', '--version'], capture_output=True, text=True).stdout.strip()}, drawing with `{renderer}` on a virtual display.\n\n| What | Result | Target | Met |\n|---|---|---|---|\n{rows}\n")
    sys.exit(any(r[3] == "NO" for r in results))


if __name__ == "__main__":
    main()
