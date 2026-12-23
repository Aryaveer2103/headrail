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
| 10,000-line diff, scrolling without a pause | 147 fps, 95% of frames within 3.1 ms |
| the same side by side | 69 fps, 95% within 11.5 ms |
| history of 50,000, scrolling without a pause | 76 fps, 95% within 9.8 ms, slowest 20 ms |

So the diff keeps up with a 144 Hz screen. Side by side and the history do not when you scroll very fast, but they stay above 60 fps.

## How it stays small

- Lists hold only the rows on the screen. History is read in pages of 300.
- Syntax colours are worked out only for visible lines.
- Git output is streamed, and work for a file that you have already left is cancelled.
- File changes come from inotify in batches. If the system runs out of watches, Perch looks every 5 seconds while its window is active, and says nothing about it.
- Caches have a size limit.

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
