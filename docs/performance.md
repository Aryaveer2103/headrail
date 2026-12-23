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

Measured by hand on 2026-12-23 with the same computer, scrolling and memory again with the last build, on Hyprland (Wayland) with its own 1920x1080 screen at 144 Hz, scaled to 150%, drawn by the graphics chip in the processor.

| What | Result |
|---|---|
| repo open with its changes listed, warm start, 7 runs | 354 to 406 ms, middle 375 ms |
| the same with the big repo, 3 runs | 447 to 576 ms |
| memory with a small repo (PSS) | 70 MB |
| memory with the big repo, after scrolling diff, history and graph (PSS) | 91 MB |
| refresh in the app, 10,000 files | 28 to 37 ms |
| processor time when idle | 0.0 % |
| 10,000-line diff, scrolling without a pause | 148 fps, 95% of frames within 3.1 ms |
| the same side by side | 143 fps, 95% within 3.8 ms (was 69 fps) |
| history of 50,000, scrolling without a pause | 146 fps, 95% within 3.6 ms, slowest 11 ms (was 76 fps) |
| graph of 50,000 commits with 4,166 merges, the same way | 134 fps, 95% within 5.5 ms, slowest 8.3 ms |

So the lists keep up with a 144 Hz screen, and the graph nearly does. Side by side and the history did not at first. GTK worked out the style of every `box` in every recycled row again, because the theme has rules that depend on the neighbours of a `box`. The boxes in our rows now have another name, so the rows share one style.

## The one target that is missed

On the virtual display the big repo needs 162 MB after scrolling, and the target is 150. That display has no graphics card, so all drawing happens in Perch's own memory. On the real screen the same steps need 91 MB. The other number to know: while the 10,000-line diff opens on the virtual display, one frame took 307 ms. On the real screen the slowest frame was 4 ms while scrolling.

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
| window on the screen, warm start | 308 ms | 500 ms | yes |
| repo open with its changes listed, warm start | 380 ms | 500 ms | yes |
| memory with a normal repo (PSS) | 130 MB | 150 MB | yes |
| memory after 500 switches and refreshes | 130 MB | 150 MB | yes |
| growth between switch 100 and 500 | 1.0 MB | 5 MB | yes |
| processor time when idle | 0.0 % | 1 % | yes |
| open the repo with 10,000 files and 50,000 commits | 186 ms |  |  |
| refresh in the app, 10,000 files | 128 ms | 200 ms | yes |
| 10,000-line diff: frames per second while scrolling | 49 fps |  |  |
| 10,000-line diff: time per frame, 95% of frames | 6.0 ms | 16 ms | yes |
| 10,000-line diff: slowest frame | 307 ms |  |  |
| history of 50,000: frames per second while scrolling | 53 fps |  |  |
| history of 50,000: time per frame, 95% of frames | 5.4 ms | 16 ms | yes |
| history of 50,000: slowest frame | 46 ms |  |  |
| graph of 50,000: frames per second while scrolling | 52 fps |  |  |
| graph of 50,000: time per frame, 95% of frames | 8.1 ms | 16 ms | yes |
| graph of 50,000: slowest frame | 16 ms |  |  |
| memory with the big repo, after scrolling (PSS) | 162 MB | 150 MB | NO |
| engine: status | 75 ms | 200 ms | yes |
| engine: history: first page of 300 | 7.7 ms |  |  |
| engine: history: page at commit 40000 | 30 ms |  |  |
| engine: history: search everything | 450 ms |  |  |
| engine: graph: all branches and tags | 5.4 ms |  |  |
| engine: graph: first page of 300 | 4.7 ms |  |  |
| engine: graph: page at commit 40000 | 26 ms |  |  |
| engine: diff of 10000 lines | 9.9 ms |  |  |
| engine: checkpoint, first one | 130 ms |  |  |
| engine: checkpoint, later ones | 105 ms |  |  |
| engine: what changed since a checkpoint | 68 ms |  |  |
