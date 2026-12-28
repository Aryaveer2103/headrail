# Contributing

Thank you for looking. Small fixes are welcome without asking first. For something bigger, please open an issue so we can agree on it before you spend a weekend.

## Build and run

You need Rust 1.92 or newer, git, and the development files of GTK 4.16 and libadwaita 1.6 or newer.

    cargo run -p headrail

Please do not test on a repo that you care about. This makes a harmless one:

    git clone --depth 50 https://github.com/octocat/Hello-World /tmp/hello

## Check your change

    scripts/check.sh

It runs the formatter, clippy, all tests, and then uses the real app on virtual displays. The last part needs `Xvfb`, `at-spi2-core`, `python-gobject` and ImageMagick. If you only touch the engine, `cargo test -p headrail-core` is enough while you work.

## Where things are

- `crates/headrail-core`: everything about git and reviewing. No interface code. Start with `git.rs`, which runs git, and `snapshot.rs`, which saves checkpoints.
- `crates/headrail`: the app. `window.rs` holds the open repo and the list of actions. Each view has its own file.
- `scripts/ui`: click-through tests in Python. Each function in `cases.py` is one story.
- `DECISIONS.md`: why things are the way they are.

## Rules that matter here

1. **Never lose someone's code.** Anything that can overwrite or remove work saves a recovery point first, and stops if that fails.
2. **Every action that changes a repo has a test**, including what happens when it fails or is cancelled.
3. **No shell.** Programs are started with a list of arguments, and `--` stands before paths.
4. **The interface never waits for git.** Slow work goes through `ui::blocking`.
5. **Plain words.** Buttons use the normal git words: Fetch, Stash, Squash. Dialogs, hints and errors explain them for someone who has used git for a week.
6. **Simple beats powerful.** `docs/scope.md` lists what we leave out on purpose.

You may use AI tools. Read what they wrote, run the checks, and be ready to explain your change. Most of Headrail was written with Claude Code, and the same rules apply to it.

Headrail is under the GPL, version 3 or later. By sending a change you agree to publish it under that licence.
