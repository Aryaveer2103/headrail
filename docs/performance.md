# Performance

These numbers come from `scripts/bench.py`, which runs the release build on a private virtual display with made-up repos. Run it yourself:

    cargo build --release -p perch
    cargo build --release -p perch-core --example bench
    scripts/bench.py

## How to read them

- **Start** is measured from the first line of the program until the changes of a small repo are on the screen, with everything in the disk cache.
- **Memory** is PSS: the private memory plus a fair share of what is shared with other programs. Without a graphics card on the virtual display, the drawing library works in software, which needs more memory than most desktops would. On your computer the number can be higher or lower.
- **Scrolling** turns the mouse wheel without a pause. The display runs at 60 frames per second, so a frame has 16 ms. The times are the work on the interface thread. We did not measure a real screen.
- **Idle** counts Perch and every git program that it starts. There is no polling while file watching works.
- The big repo has 10,000 files, 50,000 commits, and a file with 10,000 changed lines.
- One computer, one run. Treat small differences as noise.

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
| window on the screen, warm start | 320 ms | 500 ms | yes |
| repo open with its changes listed, warm start | 392 ms | 500 ms | yes |
| memory with a normal repo (PSS) | 126 MB | 150 MB | yes |
| memory after 500 switches and refreshes | 129 MB | 150 MB | yes |
| growth between switch 100 and 500 | 1.6 MB | 5 MB | yes |
| processor time when idle | 0.0 % | 1 % | yes |
| open the repo with 10,000 files and 50,000 commits | 265 ms |  |  |
| refresh in the app, 10,000 files | 102 ms | 200 ms | yes |
| 10,000-line diff: frames per second while scrolling | 54 fps |  |  |
| 10,000-line diff: time per frame, 95% of frames | 9.9 ms | 16 ms | yes |
| 10,000-line diff: slowest frame | 15 ms |  |  |
| history of 50,000: frames per second while scrolling | 53 fps |  |  |
| history of 50,000: time per frame, 95% of frames | 11 ms | 16 ms | yes |
| history of 50,000: slowest frame | 47 ms |  |  |
| memory with the big repo, after scrolling (PSS) | 148 MB | 150 MB | yes |
| engine: status | 53 ms | 200 ms | yes |
| engine: history: first page of 300 | 8.2 ms |  |  |
| engine: history: page at commit 40000 | 22 ms |  |  |
| engine: history: search everything | 426 ms |  |  |
| engine: diff of 10000 lines | 12 ms |  |  |
| engine: checkpoint, first one | 127 ms |  |  |
| engine: checkpoint, later ones | 96 ms |  |  |
| engine: what changed since a checkpoint | 76 ms |  |  |
