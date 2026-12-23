#!/usr/bin/python3
"""Click-through tests. Each one gets its own display, home and repos, so
several can run side by side.  Usage: run.py [part of a name ...]"""

import concurrent.futures, faulthandler, os, pathlib, subprocess, sys, time

sys.path.insert(0, str(pathlib.Path(__file__).parent))
import cases

NAMES = [n for n in dir(cases) if n.startswith("test_")]


def one(name):
    t = time.time()
    try:
        r = subprocess.run([sys.executable, __file__, "--one", name], capture_output=True, text=True, timeout=150)
    except subprocess.TimeoutExpired as e:
        said = b"".join(filter(None, (e.stdout, e.stderr))).decode(errors="replace")
        return name, False, f"{said}\nstopped after 150 seconds", 150
    out = (r.stdout + r.stderr).strip()
    # Anything the app complains about is a failure too.
    return name, r.returncode == 0 and "app log:" not in out, out, time.time() - t


if __name__ == "__main__":
    if sys.argv[1:2] == ["--one"]:
        # Says where it stands before it is stopped.
        faulthandler.dump_traceback_later(140)
        getattr(cases, sys.argv[2])()
        # The test is over and the app has ended. Python itself seemed to hang
        # now and then while it cleaned up, so leave without that.
        sys.stdout.flush()
        sys.stderr.flush()
        os._exit(0)
    want = [n for n in NAMES if not sys.argv[1:] or any(a in n for a in sys.argv[1:])]
    if not want:
        sys.exit("no test has that name")
    bad = 0
    with concurrent.futures.ThreadPoolExecutor(int(os.environ.get("JOBS", 5))) as pool:
        for name, ok, out, t in pool.map(one, want):
            print(f"{'ok  ' if ok else 'FAIL'} {name} ({t:.1f} s)")
            if not ok:
                bad += 1
                print("     " + "\n     ".join(out.splitlines()[-25:]))
    print(f"{len(want) - bad} of {len(want)} passed")
    sys.exit(bad > 0)
