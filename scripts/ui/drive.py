#!/usr/bin/python3
"""Runs Headrail on its own virtual display with its own HOME, and uses it like a
person would: through the screen, the keyboard and the accessibility tree."""

import ctypes, fcntl, os, pathlib, shutil, signal, subprocess, sys, tempfile, time

ROOT = pathlib.Path(__file__).resolve().parents[2]
APP_ID = "io.github.aryaveer2103.Headrail"


class Desk:
    """A private display, session bus and home folder."""

    def __init__(self, size=(1180, 760), scheme="light", binary=None, home=None, scale=1):
        self.size, self.scale = size, scale

        self.dir = pathlib.Path(home or tempfile.mkdtemp(prefix="headrail-ui-")).resolve()
        # Headrail looks for a repo in the folders above too, so never work inside one.
        assert not any((p / ".git").exists() for p in [self.dir, *self.dir.parents]), "the test folder is inside a repo"
        self.binary = binary or ROOT / "target/debug/headrail"
        self.display = self._xvfb()
        home = self.dir / "home"
        for d in ("home", "run", "home/.config", "home/code"):
            (self.dir / d).mkdir(parents=True, exist_ok=True)
        os.chmod(self.dir / "run", 0o700)
        (home / ".gitconfig").write_text(
            "[user]\n\tname = Sam Doe\n\temail = sam@example.com\n[init]\n\tdefaultBranch = main\n[protocol \"file\"]\n\tallow = always\n"
        )
        keep = ("PATH", "LANG", "TERM")
        self.env = {k: os.environ[k] for k in keep if k in os.environ} | {
            "HOME": str(home), "XDG_CONFIG_HOME": str(home / ".config"), "XDG_STATE_HOME": str(home / ".local/state"),
            "XDG_DATA_HOME": str(home / ".local/share"), "XDG_CACHE_HOME": str(home / ".cache"), "XDG_RUNTIME_DIR": str(self.dir / "run"),
            "DISPLAY": self.display, "GDK_BACKEND": "x11", "GSK_RENDERER": os.environ.get("HEADRAIL_UI_RENDERER", "cairo"), "GDK_SCALE": str(scale),
            "GIT_CONFIG_NOSYSTEM": "1", "HEADRAIL_TEST_PLACES": str(self.dir / "places"), "GTK_A11Y": "atspi", "NO_AT_BRIDGE": "0", "ADW_DISABLE_PORTAL": "1", "GDK_DEBUG": "no-portals",
            "GSETTINGS_BACKEND": "memory", "LANG": "C.UTF-8", "LC_ALL": "C.UTF-8", "TZ": "UTC",
        }
        self.scheme = scheme
        out = subprocess.run(["dbus-daemon", "--session", "--fork", "--print-address=1", "--print-pid=1"], env=self.env, capture_output=True, text=True, check=True).stdout.split()
        self.env["DBUS_SESSION_BUS_ADDRESS"], self.bus = out[0], int(out[1])
        self.app = None
        # systemd would start these on the real desktop, so start our own here.
        lib = next(p for p in ("/usr/lib", "/usr/libexec", "/usr/lib/at-spi2-core") if os.path.exists(p + "/at-spi-bus-launcher"))
        quiet = {"stdout": subprocess.DEVNULL, "stderr": subprocess.DEVNULL}
        self.helpers = [subprocess.Popen([lib + "/at-spi-bus-launcher", "--launch-immediately"], env=self.env, **quiet)]
        for _ in range(100):
            r = subprocess.run(["gdbus", "call", "--session", "-d", "org.a11y.Bus", "-o", "/org/a11y/bus", "-m", "org.a11y.Bus.GetAddress"], env=self.env, capture_output=True, text=True)
            if r.returncode == 0:
                break
            time.sleep(0.05)
        self.helpers.append(subprocess.Popen([lib + "/at-spi2-registryd"], env=self.env, **quiet))
        time.sleep(0.2)
        os.environ.update({k: self.env[k] for k in ("DISPLAY", "DBUS_SESSION_BUS_ADDRESS", "XDG_RUNTIME_DIR")})
        self.x = X(self.display)

    def _xvfb(self):
        # Each run keeps its own display number for as long as it lives.
        for n in range(90, 190):
            self.number = open(pathlib.Path(tempfile.gettempdir()) / f"headrail-ui-{n}.lock", "w")
            try:
                fcntl.flock(self.number, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except BlockingIOError:
                continue
            if os.path.exists(f"/tmp/.X11-unix/X{n}"):
                continue
            size = f"{self.size[0]}x{self.size[1]}x24"
            self.server = subprocess.Popen(["Xvfb", f":{n}", "-screen", "0", size, "-nolisten", "tcp", "-noreset"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            for _ in range(100):
                if os.path.exists(f"/tmp/.X11-unix/X{n}"):
                    return f":{n}"
                time.sleep(0.05)
            # A forgotten one would live on after the test.
            self.server.kill()
            self.server.wait()
        raise SystemExit("Xvfb did not start")

    def git(self, *args, cwd):
        env = self.env | {"GIT_AUTHOR_DATE": getattr(self, "date", ""), "GIT_COMMITTER_DATE": getattr(self, "date", "")} if getattr(self, "date", "") else self.env
        return subprocess.run(["git", *args], cwd=cwd, env=env, capture_output=True, text=True, check=True).stdout

    def config(self, **values):
        import json
        f = self.dir / "home/.config/headrail/settings.json"
        f.parent.mkdir(parents=True, exist_ok=True)
        old = json.loads(f.read_text()) if f.exists() else {}
        w, h = self.size
        f.write_text(json.dumps({"width": w, "height": h, "theme": self.scheme} | old | values))

    def start(self, *args, wait=None, config=True):
        if config:
            self.config()
        self.log = open(self.dir / "log", "a")
        self.app = subprocess.Popen([str(self.binary), *map(str, args)], env=self.env, stdout=self.log, stderr=self.log)
        self.wait(lambda: self.find(role="frame"), "the window")
        # There is no window manager here, so place and focus the window by hand.
        self.x.fill(*self.size)
        if wait:
            self.wait(lambda: self.find(wait), wait)
        time.sleep(0.4)
        return self

    def stop_app(self):
        """Closes the app as a person would, so that it saves its settings."""
        self.do("quit")
        self.wait_end()

    def stop(self):
        if self.app and self.app.poll() is None:
            self.app.terminate()
            self.app.wait(5)
        for p in reversed(self.helpers):
            p.terminate()
            p.wait()
        self.server.terminate()
        self.server.wait()
        os.kill(self.bus, signal.SIGTERM)
        text = (self.dir / "log").read_text() if (self.dir / "log").exists() else ""
        shutil.rmtree(self.dir, ignore_errors=True)
        return text

    def __enter__(self):
        return self

    def __exit__(self, *e):
        if e and e[0] and issubclass(e[0], AssertionError) and self.app and self.app.poll() is None:
            self.shot("fail-" + sys.argv[-1])
        text = self.stop()
        known = ["gdk_frame_timings_submitted"]
        if subprocess.run(["pkg-config", "--modversion", "gtk4"], capture_output=True, text=True).stdout.startswith("4.18."):
            # Debian 13: libadwaita's own label for the heading of a question
            # says this when it breaks into two lines. It looks right.
            known.append("Trying to measure GtkLabel")
            # And GTK, sometimes, after a click on an entry of a menu. The entry works.
            known.append("Broken accounting of active state for widget")
        bad = [l for l in text.splitlines() if not any(k in l for k in known) and any(w in l for w in ("CRITICAL", "WARNING", "panicked", "ERROR", "headrail:"))]
        if bad:
            print("app log:", *dict.fromkeys(bad), sep="\n  ")

    # ---------------------------------------------------------------- actions

    # The window that clicks and actions go to. Without a window manager the
    # newest window covers the others, so only that one can be clicked.
    window = 1

    def do(self, action, pause=0.25, window=None):
        """Runs a window action, as a menu item or shortcut would."""
        window = window or self.window
        path = "/" + APP_ID.replace(".", "/") + f"/window/{window}"
        r = subprocess.run(["gdbus", "call", "--session", "-d", APP_ID, "-o", path, "-m", "org.gtk.Actions.Activate", action, "[]", "{}"], env=self.env, capture_output=True, text=True)
        assert r.returncode == 0, r.stderr
        time.sleep(pause)

    def again(self, *args):
        """Starts Headrail once more while it runs, like a click in a file manager."""
        subprocess.run([str(self.binary), *map(str, args)], env=self.env, check=True, timeout=10, stdout=self.log, stderr=self.log)

    def wait_end(self):
        self.app.wait(8)

    def titles(self):
        return sorted(n.get_name() for n in self.all(role="frame"))

    def shot(self, name):
        time.sleep(0.35)
        out = pathlib.Path(name)
        if not out.is_absolute():
            out = ROOT / ".scratch/shots" / f"{name}.png"
        out.parent.mkdir(parents=True, exist_ok=True)
        subprocess.run(["import", "-window", "root", "-display", self.display, str(out)], env=self.env, check=True)
        return out

    # ---------------------------------------------------------- accessibility

    def _root(self):
        import gi
        gi.require_version("Atspi", "2.0")
        from gi.repository import Atspi
        self.Atspi = Atspi
        d = Atspi.get_desktop(0)
        for i in range(d.get_child_count()):
            a = d.get_child_at_index(i)
            if a and a.get_process_id() == self.app.pid:
                a.clear_cache()
                return a

    def all(self, name=None, role=None, shown=True, exact=False):
        root = self._root()
        out = []

        def walk(n):
            try:
                st = n.get_state_set()
                if shown and n.get_role_name() not in ("application",) and not st.contains(self.Atspi.StateType.SHOWING):
                    return
                t = n.get_name() or ""
                r = n.get_role_name()
                if (role is None or r == role) and (name is None or (t == name if exact else name.lower() in t.lower())):
                    out.append(n)
                for i in range(n.get_child_count()):
                    c = n.get_child_at_index(i)
                    if c:
                        walk(c)
            except Exception:
                return

        if root:
            walk(root)
        return out

    def find(self, name=None, role=None, **k):
        v = self.all(name, role, **k)
        return v[0] if v else None

    def tree(self):
        root = self._root()

        def walk(n, d):
            st = n.get_state_set()
            if n.get_role_name() != "application" and not st.contains(self.Atspi.StateType.SHOWING):
                return
            print("  " * d + n.get_role_name(), repr(n.get_name()))
            for i in range(n.get_child_count()):
                c = n.get_child_at_index(i)
                if c:
                    walk(c, d + 1)

        walk(root, 0)

    def wait(self, test, what="something", seconds=15):
        # Long, because a hot laptop or a small server can be five times slower.
        end = time.time() + seconds
        while time.time() < end:
            if self.app.poll() is not None:
                raise SystemExit(f"the app ended with {self.app.returncode}\n" + (self.dir / "log").read_text())
            r = test()
            if r:
                return r
            time.sleep(0.05)
        self.shot("fail-" + sys.argv[-1])
        raise SystemExit(f"waited too long for {what} (see .scratch/shots/fail-*.png)\n" + (self.dir / "log").read_text())

    def text_of(self, name):
        # GTK 4.18 (Debian 13) gives nothing back for -1 as the end.
        n = self.see(name)
        return self.Atspi.Text.get_text(n, 0, self.Atspi.Text.get_character_count(n))

    def see(self, text, **k):
        return self.wait(lambda: self.find(text, **k), repr(text))

    def gone(self, text, **k):
        return self.wait(lambda: not self.find(text, **k), f"{text!r} to go away")

    def places(self):
        """(type, x, y, w, h, usable, text) of everything on the screen."""
        f = self.dir / "places"
        f.unlink(missing_ok=True)
        self.do("test-places", pause=0)
        self.wait(f.exists, "the list of places")
        out = []
        for l in f.read_text().splitlines():
            kind, x, y, w, h, on, text = l.split("\t", 6)
            assert kind != "Missing", f"no icon is called {text}"
            out.append((kind, int(x), int(y), int(w), int(h), on == "1", text))
        return out

    def spot(self, text, kind=None, last=False, exact=False):
        """Where a text is, as (x, y, w, h)."""
        def look():
            # A new row has no height until it is laid out, and is not at its place yet.
            v = [p for p in self.places() if (p[6] == text if exact else text.lower() in p[6].lower()) and (kind is None or kind in p[0]) and p[3] > 0 and p[4] > 0]
            return v and v[-1 if last else 0][1:5]
        return self.wait(look, f"{text!r} on the screen")

    def click(self, text, kind=None, button=1, dx=None, **k):
        """Clicks the middle, or `dx` pixels from the left edge."""
        x, y, w, h = self.spot(text, kind, **k)
        self.x.click((x + (w // 2 if dx is None else dx)) * self.scale, (y + h // 2) * self.scale, button)
        time.sleep(0.25)

    def drag(self, text, onto, at=0.5, shot=None):
        """Drags the row with one text onto the row with another. `at` is the
        height in that row: 0 is its top edge, 1 its bottom edge."""
        x, y, w, h = self.spot(text, exact=True)
        _, y2, _, h2 = self.spot(onto, exact=True)
        # A row is 26 pixels high, and the text fills it.
        high = 26
        top = y2 + h2 // 2 - high // 2
        k = self.scale
        self.x.drag((x + 20) * k, (y + h // 2) * k, (x + 24) * k, round((top + high * at) * k), lambda: shot and self.shot(shot))
        time.sleep(0.3)

    def press(self, node, **k):
        """Uses the control the way a screen reader does."""
        if isinstance(node, str):
            name, last = node, k.pop("last", False)
            find = lambda: [n for n in self.all(name, "button", **k) if n.get_n_actions()]
            node = self.wait(lambda: (find() or [None])[-1 if last else 0], repr(name))
        node.do_action(0)
        time.sleep(0.2)

    def answer(self, text):
        """Presses a button of the question or form that is open."""
        def button():
            # By role, as other nodes may be gone again by now.
            asks = [n for r in ("alert", "dialog") for n in self.all(role=r)]
            for a in reversed(asks):
                found = self._below(a, lambda n: n.get_role_name() in ("button", "push button") and n.get_name() == text and n.get_n_actions())
                if found:
                    return found[-1]
        self.wait(button, f"the answer {text!r}").do_action(0)
        time.sleep(0.2)

    def _below(self, top, test):
        out = []

        def walk(n):
            if test(n):
                out.append(n)
            for i in range(n.get_child_count()):
                if c := n.get_child_at_index(i):
                    walk(c)

        walk(top)
        return out

    def key(self, keys):
        self.x.key(keys)
        time.sleep(0.12)

    def type(self, text):
        for c in text:
            self.x.char(c)
        time.sleep(0.15)


class X:
    """Just enough of Xlib and XTest to click and type."""

    NAMES = {"ctrl": 0xFFE3, "shift": 0xFFE1, "alt": 0xFFE9, "enter": 0xFF0D, "esc": 0xFF1B, "tab": 0xFF09, "space": 0x20, "up": 0xFF52, "down": 0xFF54, "left": 0xFF51, "right": 0xFF53, "pagedown": 0xFF56, "pageup": 0xFF55, "home": 0xFF50, "end": 0xFF57, "backspace": 0xFF08, "delete": 0xFFFF, "f5": 0xFFC2, "f2": 0xFFBF, "f1": 0xFFBE, "menu": 0xFF67}

    def __init__(self, display):
        self.l = ctypes.CDLL("libX11.so.6")
        self.t = ctypes.CDLL("libXtst.so.6")
        self.l.XOpenDisplay.restype = ctypes.c_void_p
        self.l.XDefaultRootWindow.restype = ctypes.c_ulong
        self.l.XKeysymToKeycode.argtypes = [ctypes.c_void_p, ctypes.c_ulong]
        for f in ("XDefaultRootWindow", "XFlush"):
            getattr(self.l, f).argtypes = [ctypes.c_void_p]
        self.l.XSync.argtypes = [ctypes.c_void_p, ctypes.c_int]
        self.d = self.l.XOpenDisplay(display.encode())
        u, i, p = ctypes.c_uint, ctypes.c_int, ctypes.c_void_p
        self.t.XTestFakeKeyEvent.argtypes = [p, u, i, ctypes.c_ulong]
        self.t.XTestFakeButtonEvent.argtypes = [p, u, i, ctypes.c_ulong]
        self.t.XTestFakeMotionEvent.argtypes = [p, i, i, i, ctypes.c_ulong]
        self.l.XMoveResizeWindow.argtypes = [p, ctypes.c_ulong, i, i, u, u]
        self.l.XSetInputFocus.argtypes = [p, ctypes.c_ulong, i, ctypes.c_ulong]
        self.l.XQueryTree.argtypes = [p, ctypes.c_ulong] + [ctypes.POINTER(ctypes.c_ulong)] * 2 + [ctypes.POINTER(ctypes.POINTER(ctypes.c_ulong)), ctypes.POINTER(u)]
        self.l.XKeycodeToKeysym.restype = ctypes.c_ulong
        self.l.XKeycodeToKeysym.argtypes = [p, ctypes.c_ubyte, i]
        self.l.XGetGeometry.argtypes = [p, ctypes.c_ulong, ctypes.POINTER(ctypes.c_ulong), ctypes.POINTER(i), ctypes.POINTER(i), ctypes.POINTER(u), ctypes.POINTER(u), ctypes.POINTER(u), ctypes.POINTER(u)]

    def drag(self, x1, y1, x2, y2, before_drop):
        move = lambda x, y: (self.t.XTestFakeMotionEvent(self.d, -1, x, y, 0), self.l.XSync(self.d, 0), time.sleep(0.02))
        move(x1, y1)
        self.t.XTestFakeButtonEvent(self.d, 1, 1, 0)
        for i in range(1, 16):
            move(x1 + (x2 - x1) * i // 15, y1 + (y2 - y1) * i // 15)
        move(x2 + 1, y2)
        time.sleep(0.3)
        before_drop()
        self.t.XTestFakeButtonEvent(self.d, 1, 0, 0)
        self.l.XSync(self.d, 0)

    def arrow(self, size):
        """Gives the bare display a normal pointer instead of a small cross."""
        c = ctypes.CDLL("libXcursor.so.1")
        p = ctypes.c_void_p
        c.XcursorSetTheme.argtypes = [p, ctypes.c_char_p]
        c.XcursorSetDefaultSize.argtypes = [p, ctypes.c_int]
        c.XcursorLibraryLoadCursor.argtypes = [p, ctypes.c_char_p]
        c.XcursorLibraryLoadCursor.restype = ctypes.c_ulong
        self.l.XDefineCursor.argtypes = [p, ctypes.c_ulong, ctypes.c_ulong]
        c.XcursorSetTheme(self.d, b"Adwaita")
        c.XcursorSetDefaultSize(self.d, size)
        self.l.XDefineCursor(self.d, self.l.XDefaultRootWindow(self.d), c.XcursorLibraryLoadCursor(self.d, b"left_ptr"))
        self.l.XFlush(self.d)

    def windows(self):
        r, par, n = ctypes.c_ulong(), ctypes.c_ulong(), ctypes.c_uint()
        kids = ctypes.POINTER(ctypes.c_ulong)()
        self.l.XQueryTree(self.d, self.l.XDefaultRootWindow(self.d), r, par, kids, n)
        return [kids[i] for i in range(n.value)]

    def fill(self, w, h, edge=0):
        """Puts the window over the whole display, and its frame outside."""
        for win in self.windows():
            r, x, y, ww, hh, b, dep = ctypes.c_ulong(), ctypes.c_int(), ctypes.c_int(), ctypes.c_uint(), ctypes.c_uint(), ctypes.c_uint(), ctypes.c_uint()
            self.l.XGetGeometry(self.d, win, r, x, y, ww, hh, b, dep)
            if ww.value > 100 and hh.value > 100:
                self.l.XMoveResizeWindow(self.d, win, -edge, -edge, w + 2 * edge, h + 2 * edge)
                self.l.XSetInputFocus(self.d, win, 1, 0)
        self.l.XSync(self.d, 0)

    def move(self, x, y):
        self.t.XTestFakeMotionEvent(self.d, 0, int(x), int(y), 0)
        self.l.XSync(self.d, 0)
        time.sleep(0.05)

    def click(self, x, y, button=1):
        self.move(x - 1, y)
        self.move(x, y)
        for down in (1, 0):
            self.t.XTestFakeButtonEvent(self.d, button, down, 0)
            self.l.XSync(self.d, 0)
            time.sleep(0.04)

    def glide(self, x, y):
        """Like move, without a pause."""
        self.t.XTestFakeMotionEvent(self.d, 0, int(x), int(y), 0)
        self.l.XSync(self.d, 0)

    def hold(self, down):
        """Presses the button and keeps it, or lets go."""
        self.t.XTestFakeButtonEvent(self.d, 1, int(down), 0)
        self.l.XSync(self.d, 0)

    def scroll(self, x, y, n):
        self.move(x, y)
        for _ in range(abs(n)):
            for down in (1, 0):
                self.t.XTestFakeButtonEvent(self.d, 5 if n > 0 else 4, down, 0)
        self.l.XSync(self.d, 0)

    def _key(self, sym, down):
        self.t.XTestFakeKeyEvent(self.d, self.l.XKeysymToKeycode(self.d, sym), down, 0)

    def key(self, keys):
        syms = [self.NAMES.get(k) or ord(k) for k in keys.lower().split("+")]
        for s in syms:
            self._key(s, 1)
        for s in reversed(syms):
            self._key(s, 0)
        self.l.XSync(self.d, 0)

    def char(self, c):
        sym = {"\n": 0xFF0D}.get(c, ord(c))
        code = self.l.XKeysymToKeycode(self.d, sym)
        shift = self.l.XKeycodeToKeysym(self.d, code, 0) != sym
        if shift:
            self._key(self.NAMES["shift"], 1)
        self._key(sym, 1)
        self._key(sym, 0)
        if shift:
            self._key(self.NAMES["shift"], 0)
        self.l.XSync(self.d, 0)
        time.sleep(0.012)
