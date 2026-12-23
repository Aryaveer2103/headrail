# Performance

These numbers come from `scripts/bench.py`, which runs the release build on a private virtual display with made-up repos. Run it yourself:

    cargo build --release -p perch
    cargo build --release -p perch-core --example bench
    scripts/bench.py

## How to read them

- **Start** is measured from the first line of the program until the changes of a small repo are on the screen, with everything in the disk cache.
- **Memory** is PSS: the private memory plus a fair share of what is shared with other programs. Without a graphics card on the virtual display, the drawing library works in software, which needs more memory than most desktops would. On your computer the number can be higher or lower.
- **Scrolling** turns the mouse wheel without a pause. The display runs at 60 frames per second, so a frame has 16 ms. The times are the work on the interface thread.
- **Idle** counts Perch and every git program that it starts. There is no polling while file watching works.
- The big repo has 10,000 files, 50,000 commits, and a file with 10,000 changed lines.
- One computer, one run. Treat small differences as noise.

## On a real screen

Measured by hand on 2026-12-23 with the same computer, on Hyprland (Wayland) with its own 1920x1080 screen at 144 Hz, scaled to 150%, drawn by the graphics chip in the processor.

| What | Result |
|---|---|
| repo open with its changes listed, warm start, 7 runs | 354 to 406 ms, middle 375 ms |
| the same with the big repo, 3 runs | 447 to 576 ms |
| memory with a small repo (PSS) | 68 MB |
| memory with the big repo, after scrolling (PSS) | 96 MB |
| refresh in the app, 10,000 files | 28 to 37 ms |
| processor time when idle | 0.0 % |
| 10,000-line diff, scrolling without a pause | 148 fps, 95% of frames within 2.9 ms |
| the same side by side | 145 fps, 95% within 3.6 ms (was 69 fps) |
| history of 50,000, scrolling without a pause | 146 fps, 95% within 3.7 ms, slowest 9.3 ms (was 76 fps) |

So all lists keep up with a 144 Hz screen. Side by side and the history did not at first. GTK worked out the style of every `box` in every recycled row again, because the theme has rules that depend on the neighbours of a `box`. The boxes in our rows now have another name, so the rows share one style.

## How it stays small

- Lists hold only the rows on the screen. History is read in pages of 300.
- Syntax colours are worked out only for visible lines.
- Git output is streamed, and work for a file that you have already left is cancelled.
- File changes come from inotify in batches. If the system runs out of watches, Perch looks every 5 seconds while its window is active, and says nothing about it.
- Caches have a size limit.

## Checkpoints when an agent starts
`perch checkpoint` as the agent sees it, 15 times each, on 2026-12-23. The target is 300 ms on a normal repo.

| Repo | Something changed | Nothing changed |
|---|---|---|
| 300 files | 81 ms (slowest 117) | 58 ms (slowest 63) |
| 10,000 files | 201 ms (slowest 297) | 141 ms (slowest 195) |

## More than one window
All windows live in one process, so they share almost everything. Measured on 2026-12-23 with small repos (PSS): one window 104 MB, and each further window about 6 MB more (six windows: 134 MB).

Closing a window frees everything that Perch made for it; a test checks that. About 0.4 MB per window stays with GTK, seen by opening and closing one 32 times. Someone who opens 50 windows a day would keep about 20 MB until Perch is closed.

<!-- numbers -->
Measured on 2026-12-23 with 12th Gen Intel(R) Core(TM) i5-12450H, Linux 7.3.6-17-omarchy, git version 2.56.1, drawing with `gl` on a virtual display.

| What | Result | Target | Met |
|---|---|---|---|
| window on the screen, warm start | 305 ms | 500 ms | yes |
| repo open with its changes listed, warm start | 386 ms | 500 ms | yes |
| memory with a normal repo (PSS) | 117 MB | 150 MB | yes |
| memory after 500 switches and refreshes | 119 MB | 150 MB | yes |
| growth between switch 100 and 500 | 0.3 MB | 5 MB | yes |
| processor time when idle | 0.0 % | 1 % | yes |
| open the repo with 10,000 files and 50,000 commits | 216 ms |  |  |
| refresh in the app, 10,000 files | 68 ms | 200 ms | yes |
| 10,000-line diff: frames per second while scrolling | 49 fps |  |  |
| 10,000-line diff: time per frame, 95% of frames | 9.0 ms | 16 ms | yes |
| 10,000-line diff: slowest frame | 300 ms |  |  |
| history of 50,000: frames per second while scrolling | 53 fps |  |  |
| history of 50,000: time per frame, 95% of frames | 11 ms | 16 ms | yes |
| history of 50,000: slowest frame | 39 ms |  |  |
| memory with the big repo, after scrolling (PSS) | 151 MB | 150 MB | no |
| engine: status | 26 ms | 200 ms | yes |
| engine: history: first page of 300 | 7.2 ms |  |  |
| engine: history: page at commit 40000 | 21 ms |  |  |
| engine: history: search everything | 410 ms |  |  |
| engine: diff of 10000 lines | 9.8 ms |  |  |
| engine: checkpoint, first one | 130 ms |  |  |
| engine: checkpoint, later ones | 100 ms |  |  |
| engine: what changed since a checkpoint | 74 ms |  |  |
