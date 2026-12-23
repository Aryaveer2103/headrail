# Perch

**GitHub Desktop never came to Linux, so I built a native one.** It also shows you what a coding agent changed, and puts back what you don't want.

![Perch in Review mode: a coding agent deleted a test, and Perch points at it](docs/launch/review.png)

Perch is a simple git app for Linux, written in Rust with GTK 4 and libadwaita. If you know GitHub Desktop, you know Perch: a list of changed files, ticks for what goes into the commit, one button to commit and one to push. There is no staging area to learn, no account, no telemetry and no web page in a window.

> **This is an alpha (v0.1.0-alpha).** It has many tests, but few people have used it yet. Try it on a copy of a repo first.

## Install

You need git, GTK 4.16 and libadwaita 1.6 or newer. Debian 13, Fedora 41 and Ubuntu 24.10 or newer have them. The tarball also needs glibc 2.39, which those have too. All tests pass on Arch, Debian 13, Fedora 45 and Ubuntu 26.04. On a real screen it has only been used on Arch so far, with Hyprland.

**From the tarball**, without root:

```sh
tar xf perch-0.1.0-alpha-x86_64-linux.tar.gz
cd perch-0.1.0-alpha-x86_64-linux
./install.sh
```

It goes into `~/.local`. `./install.sh --uninstall` removes it again.

**From source**, with Rust 1.92 or newer. Many systems have an older one, so get it from [rustup.rs](https://rustup.rs) if `cargo --version` says less. In the folder with the source:

```sh
# Arch: sudo pacman -S --needed git gcc gtk4 libadwaita
# Fedora: sudo dnf install git gcc gtk4-devel libadwaita-devel
# Debian, Ubuntu: sudo apt install git gcc libgtk-4-dev libadwaita-1-dev
cargo run --release -p perch
```

There is a [PKGBUILD](packaging/PKGBUILD) for Arch. A Flatpak file exists but is not tested yet.

Pull requests need the [GitHub CLI](https://cli.github.com) (`gh auth login`). Everything else works without it, with any git server.

## What it does

![Changes: tick files, blocks or single lines](docs/launch/changes.png)

- **Commit what you mean.** Whole files, blocks or single lines. Amend, or take the last commit back.
- **Branches, merge and stash.** If you switch with unfinished work, Perch asks whether it comes along or waits.
- **Get and send.** Fetch, pull, push and publish. If the server has news, Perch says what to do.
- **Conflicts.** Choose a side, edit it yourself, or stop and go back.
- **History.** Search, look at any commit, revert it, copy it to another branch, or tag it.
- **Pull requests.** See them with their checks, switch to one, open a new one.
- **Pictures and side by side** views, dark mode, and blue and orange instead of green and red.
- **The keyboard does everything.** `Ctrl+K` finds any action.

## Review mode

If an agent deletes a failing test, everything passes. That is easy to miss in a long diff.

1. **Save a checkpoint** before the agent starts. It includes new files and does not touch your branch.
2. **Watch.** Files show up while the agent edits them, and your place in the diff stays.
3. **Read and tick.** Mark files or blocks as reviewed. If one changes again, its mark goes away.
4. **Look at the warnings.** Simple rules point at deleted or skipped tests, possible secrets, new dependencies, changed CI files and big deletions.
5. **Put it back.** One file, or everything since the checkpoint. You can undo that too.

It works with any agent, because it only looks at files. There is no AI in Perch and no key to enter. The rules are simple and miss things: **no warning does not mean the code is safe.**

## How it keeps your code safe

- Before a discard, a reset, a revert, a branch switch with changes or a stopped merge, Perch saves a recovery point. If saving fails, it does not go on. You find them under *Checkpoints and recovery*.
- A partial commit does not touch your files.
- A repo that says its files are in some other folder, such as your home folder, is not opened.
- Force push needs your OK, and stops if someone pushed since you last looked (`--force-with-lease`).
- Opening a repo runs nothing from it. If its settings could start programs, Perch asks first.
- It uses the git on your computer, with arguments and never through a shell.
- It uses the network only for what you ask: git, and `gh` for pull requests. Your login stays with them.

The tests crash the engine halfway through a restore and through a commit, and check that nothing is lost. [One file of tests](crates/perch-core/tests/it/hostile.rs) plays a repo that wants to do harm. The reasons behind these choices are in [DECISIONS.md](DECISIONS.md).

## Numbers

Measured with the release build on a laptop (Core i5-12450H) with a 144 Hz screen. How, and all the rest: [docs/performance.md](docs/performance.md).

| | |
|---|---|
| Start until your changes are on the screen | 0.38 s |
| Memory with a small repo | 68 MB |
| Memory with 10,000 files, 50,000 commits and a 10,000-line diff | 96 MB |
| Refresh with 10,000 files | 0.04 s |
| Processor use when idle | 0 % |

I did not measure other apps, so I don't claim to be faster than any.

## What it can't do

- No rebase, blame, commit graph or worktree management.
- Pull requests are for GitHub only.
- Changes inside a submodule are not shown, only that it moved.
- A renamed file shows as deleted and new until it is committed.
- A repo inside your repo is not part of a checkpoint.
- You can't push back to someone else's fork from a pull request.
- Perch keeps its checkpoints in the repo under `refs/perch`. `git log --all` and `git push --mirror` include them.
- A merge can't be taken back with *Undo commit*. Revert it in History instead.
- If another program writes to a file in the few milliseconds while Perch is discarding it, that last write can be lost.
- English only.

## Other apps

Perch is not the first native git app on Linux, and it did not invent undo or review for agents.

- [Gitust](https://github.com/Layfate/Gitust) is close to GitHub Desktop too, and uses git's staging area.
- [Gitte](https://codeberg.org/ckruse/Gitte) is a GNOME app for people who know git well.
- [GitFourchette](https://github.com/jorio/gitfourchette) feels at home on KDE.
- [GitButler](https://github.com/gitbutlerapp/gitbutler) has an undo timeline and its own way of working with branches.
- [Diffo](https://github.com/DiffoHQ/diffo) and [revu](https://github.com/eddmann/revu) let you write comments for an agent on a diff.

Perch is for people who want the simple one, with review built in. A longer comparison is in [docs/scope.md](docs/scope.md).

## Built with Claude Code

I decided what Perch should be and which rules it must keep. Claude Code wrote most of the code and the tests. Please judge it by the tests and by trying it, and tell me when something is wrong.

## Help

Start with [CONTRIBUTING.md](CONTRIBUTING.md) and the [good first issues](docs/issues.md). If Perch ever loses your work, please open an issue: that comes before everything else.

[GPL-3.0-or-later](LICENSE). Perch is not made by or connected with GitHub.
