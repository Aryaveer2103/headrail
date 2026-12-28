# Headrail

**A native git app for Linux that shows what changed, compares the work of coding agents, and helps when a git command went wrong.**

[![CI](https://github.com/Aryaveer2103/headrail/actions/workflows/ci.yml/badge.svg)](https://github.com/Aryaveer2103/headrail/actions/workflows/ci.yml) [![License: GPL-3.0-or-later](https://img.shields.io/badge/license-GPL--3.0--or--later-blue)](LICENSE)

![Two simulated agents get the same task. One of them deleted a test, so the other one is kept and committed. The commit landed on main by mistake, and Recover moves it to a branch](docs/launch/demo.gif)

> [!WARNING]
> **This is an alpha.** It has many tests, but few people have used it. Try it on a copy of a repo first.

Written in Rust with GTK 4 and libadwaita. No web view, no account, no telemetry, no AI inside.

## Why

- **GitHub Desktop has no official Linux version.** There are [community forks](#how-it-compares) of it. Headrail is not a fork but a small native app, and it keeps the simplest idea: tick what goes into the commit. There is no staging area to learn.
- **Agents change many files quickly.** A deleted test is easy to miss in a long diff. Headrail shows what changed since a checkpoint and points at things like that.
- **The hard part of git is after a mistake.** Headrail looks at the repo, shows the state now and after the fix, and the git commands for it.

## Install

You need git, GTK 4.16 and libadwaita 1.6 or newer: Debian 13, Fedora 41, Ubuntu 24.10, Arch, or anything newer.

**Tarball**, for x86_64, without root. Get it from the [releases](https://github.com/Aryaveer2103/headrail/releases):

```sh
tar xf headrail-0.1.1-alpha-x86_64-linux.tar.gz
cd headrail-0.1.1-alpha-x86_64-linux
./install.sh
```

It goes into `~/.local`, and `./install.sh --uninstall` removes it again. The command is `headrail`.

**From Perch:** version 0.1.0-alpha had that name. Headrail takes over its settings at the first start and still shows its checkpoints, deleted branches and agents' copies. Nothing is moved or deleted. If Perch saved checkpoints for your agent, Review tells you to switch them over once. `./install.sh --remove-perch` removes the old program.

**From source**, with Rust 1.92 or newer ([rustup.rs](https://rustup.rs) if your system has an older one):

```sh
# Arch: sudo pacman -S --needed git gcc gtk4 libadwaita
# Fedora: sudo dnf install git gcc gtk4-devel libadwaita-devel
# Debian, Ubuntu: sudo apt install git gcc libgtk-4-dev libadwaita-1-dev
git clone https://github.com/Aryaveer2103/headrail
cd headrail
cargo run --release -p headrail
```

There is a [PKGBUILD](packaging/PKGBUILD) for Arch. A Flatpak file exists but was never built.

Pull requests need the [GitHub CLI](https://cli.github.com) (`gh auth login`). Everything else works without it, with any git server.

## What it does

### Changes

Tick files, hunks or single lines, and commit them. The rest stays in your files. Stash or discard a file or a hunk, or stash only the lines you ticked. Conflicts are settled here too, for each hunk: ours, theirs, or in your editor.

![Changes: some hunks and lines are ticked for the commit](docs/launch/changes.png)

### Review

Save a checkpoint before an agent starts. It includes new files and does not touch your branch. Headrail then shows what changed since, live, while your place in the diff stays. Mark files or hunks as reviewed. If one changes again, its mark goes away. Restore one file, or everything.

Simple rules point at deleted or skipped tests, possible secrets, new dependencies, changed CI files and large deletions. They miss things: **no warning does not mean the code is safe.**

![Review: an agent deleted a test, and Headrail points at it](docs/launch/review.png)

Headrail can set up a hook for Claude Code and Codex that saves the checkpoint by itself. It works with any other agent too, because it only looks at files.

### Agents

Give two to four agents the same task, each in its own copy of the repo (a git worktree). See the same file from two of them side by side. *Keep* puts the work of one into your folder as uncommitted changes. You read it, you commit it.

![Agents: the same file from two agents, side by side](docs/launch/agents.png)

Headrail starts the plain agent in your terminal and never adds options, so it asks for permission as always. Ignored files such as `.env` are copied only if you tick them.

### History

Search by message, author, hash or file. See one branch or all of them as a graph. Commits that are not pushed yet can be moved by dragging, squashed by dropping one on another, reworded and split. Your files stay the same.

![History: a graph of all branches, with the details of a commit below](docs/launch/history.png)

### Recover

Committed to the wrong branch, forgot a file, lost changes, deleted a branch, push was rejected, stuck in a merge, a password in a commit. What fits your repo is at the top. You see now, after, and the git commands, then press one button. Nearly every fix has an Undo, and Headrail says so when one has not.

![Recover: two commits move from main to a new branch](docs/launch/recover.png)

### And

Fetch, pull, push and publish. Branches, merge, tags, revert, cherry-pick. Stashes with a name, of only some files, hunks or lines. Pull requests on GitHub with their checks. Pictures and side-by-side diffs. Several windows. Dark, light, and blue and orange instead of green and red. `Ctrl+K` finds every action.

Short films: [Changes](docs/launch/film-changes.mp4), [Review](docs/launch/film-review.mp4), [Agents](docs/launch/film-agents.mp4), [History](docs/launch/film-history.mp4), [Recover](docs/launch/film-recover.mp4). The agents in them are scripts.

## How it keeps your code safe

- Before a discard, a reset, a revert, a switch with changes or a stopped merge, Headrail saves a recovery point. If that fails, it does not go on.
- A partial commit does not touch your files.
- Force push needs your OK, and stops if someone pushed since you last looked (`--force-with-lease`).
- Opening a repo runs nothing from it. If its settings could start programs, Headrail asks first.
- It uses the git on your computer, with a list of arguments and never through a shell.
- It uses the network only for what you ask: git, and `gh` for pull requests. Your login stays with them.

The tests stop the engine in the middle of its work, fill the disk, and let a script write files the whole time, and check that nothing is lost. [One file of tests](crates/headrail-core/tests/it/hostile.rs) plays a repo that wants to do harm. The reasons behind the choices are in [DECISIONS.md](DECISIONS.md).

## Limits

- No rebase onto another branch, no blame, no line comments.
- Only commits that are not pushed and are not merges can be moved, squashed, reworded or split.
- Agents start from your last commit, without uncommitted changes, ignored files or installed packages.
- Pull requests are for GitHub only, and you can't push back to someone else's fork.
- Changes inside a submodule are not shown, only that it moved. A repo inside your repo is not part of a checkpoint.
- A renamed file shows as deleted and new until it is committed.
- Checkpoints are kept in the repo under `refs/headrail`, those of Perch under `refs/perch`. `git log --all` and `git push --mirror` include them.
- If another program writes to a file in the few milliseconds while Headrail discards it, that last write can be lost.
- If Headrail is killed while it restores files, a small file named `.headrail-….tmp` can stay in your folder. You can delete it.
- All tests pass on Arch, Debian 13, Fedora 45 and Ubuntu 26.04. On a real screen it was only used on Arch with Hyprland.
- English only.

## Numbers

Release build on a laptop (Core i5-12450H) with its own 144 Hz screen. How it was measured, and the rest: [docs/performance.md](docs/performance.md).

| | |
|---|---|
| Start until your changes are on the screen | 0.32 s |
| Memory with a small repo | 69 MB |
| Memory with 10,000 files, 50,000 commits and a 10,000-line diff | 97 MB |
| Refresh with 10,000 files | 0.03 s |
| Processor use when idle | 0 % |

I did not measure other apps, so I don't claim to be faster than any.

## How it compares

Headrail is not the first native git app on Linux, and it did not invent undo, worktrees or review for agents.

- [GitHub Desktop](https://github.com/desktop/desktop) does much that Headrail does not, but it has no official Linux version. A [commit graph](https://github.com/desktop/desktop/issues/9452), [several windows](https://github.com/desktop/desktop/issues/3606), [stashing only some files](https://github.com/desktop/desktop/issues/11531) and [more than one stash on a branch](https://github.com/desktop/desktop/issues/12699) were open requests there on 2026-12-28. Headrail has them.
- Two community forks bring GitHub Desktop to Linux. [Desktop Plus](https://github.com/desktop-plus/desktop-plus) is active, and has a commit graph, several stashes on a branch and accounts on many services. [shiftkey/desktop](https://github.com/shiftkey/desktop) is the well-known one; its last release is from February 2025. If you want GitHub Desktop itself, take one of these.
- [GitFourchette](https://github.com/jorio/gitfourchette) is a mature Qt app with precise staging.
- [Gitte](https://codeberg.org/ckruse/Gitte) is a GNOME app for people who know git well. [Gitust](https://github.com/Layfate/Gitust) is close to GitHub Desktop and uses the staging area.
- [GitButler](https://github.com/gitbutlerapp/gitbutler) has an undo timeline and its own way of working with branches.
- [Diffo](https://github.com/DiffoHQ/diffo) and [revu](https://github.com/eddmann/revu) let you write comments for an agent on a diff. Headrail does not.

More in [docs/scope.md](docs/scope.md).

## Built with Claude Code

I am a student. I decided what Headrail should be and which rules it must keep. Claude Code wrote most of the code and the tests. Please judge it by the tests and by trying it, and tell me when something is wrong.

## Contributing

Start with [CONTRIBUTING.md](CONTRIBUTING.md) and the [good first issues](https://github.com/Aryaveer2103/headrail/labels/good%20first%20issue). If Headrail ever loses your work, please open an issue: that comes before everything else.

[GPL-3.0-or-later](LICENSE). Headrail is not made by or connected with GitHub, Anthropic or OpenAI.
