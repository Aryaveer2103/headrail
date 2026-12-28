# Scope

Researched on 2026-12-23 from public READMEs, docs and source. Other people's features are described from what their own pages say. We did not install or benchmark these apps, so nothing here claims Headrail is faster than any of them.

## The short version

GitHub Desktop has no official Linux version. Issue [desktop/desktop#1525](https://github.com/desktop/desktop/issues/1525) has been open since May 2017 and has about 4,900 reactions. The well-known community fork, [shiftkey/desktop](https://github.com/shiftkey/desktop), last released in February 2025. A newer one, [Desktop Plus](https://github.com/desktop-plus/desktop-plus), is active and had a release for Linux on 2026-12-18.

Headrail aims to be **the simplest native git app on Linux for someone who already knows GitHub Desktop, with a review mode for AI-made changes built in.**

**Native apps already do the everyday git part.** Gitust, Gitte, GitComet and GitFourchette are real, active projects. Headrail is not the first native git app on Linux. Undo and AI review also exist elsewhere, and Headrail did not invent either one.

## What Linux users asked for in #1525

- An official build they can trust and that stays up to date. This is by far the main request.
- Normal packages: AppImage, Flatpak, deb, rpm, AUR.
- To fit in with the desktop. One well-supported comment points to the GNOME and KDE guidelines.
- The same simple workflow they had on Windows or Mac.

## What already exists

| App | Built with | Good at | Different from Headrail |
|---|---|---|---|
| [Gitust](https://github.com/Layfate/Gitust) | Rust, GPUI | The closest match: GitHub Desktop's flow, line staging, plain errors, pull requests | Uses the staging area. We found no checkpoint or reviewed marks in its source |
| [Gitte](https://codeberg.org/ckruse/Gitte) | Rust, GTK 4 | A full GNOME client inspired by Git Tower and Magit | Aimed at people who know git. No review mode found |
| [GitComet](https://github.com/Auto-Explore/GitComet) | Rust, GPUI | Very large repos, merge tools, worktrees | Many features. Agent sessions are in the paid Pro edition |
| [GitFourchette](https://github.com/jorio/gitfourchette) | Python, Qt | Comfortable on KDE, precise staging | No review mode found |
| [Gitnuro](https://github.com/JetpackDuba/Gitnuro) | Kotlin, Compose | Broad feature list | Needs a Java runtime |
| [lazygit](https://github.com/jesseduffield/lazygit) | Go, terminal | Fast for keyboard users | Terminal only |
| [GitDesktop](https://github.com/theBGuy/GitDesktop) | TypeScript, Tauri | Runs agents in worktrees with a checkpoint per turn, AI review, pull requests | Web view. Checkpoints belong to agent sessions it starts |
| [Desktop Plus](https://github.com/desktop-plus/desktop-plus) | TypeScript, Electron | GitHub Desktop itself with more: commit graph, several stashes on a branch, accounts on GitLab, Bitbucket, Codeberg and others. Packages for Linux | A full fork with a web view. No review mode for agents found in its README |
| [GitButler](https://github.com/gitbutlerapp/gitbutler) | Rust, Svelte, Tauri | Undo timeline with snapshots, parallel and stacked branches | Web view. A new way of working with branches, not GitHub Desktop's |
| [revu](https://github.com/eddmann/revu) | TypeScript, Tauri | Comment on a diff and export the notes for an agent | Reviewer first, not a full git client |
| [Diffo](https://github.com/DiffoHQ/diffo) | TypeScript, browser | Talk to the agent on a line. Marks blocks that changed since you read them | Needs Node and an agent. Opens in a browser |
| [Diffity](https://github.com/nilbuild/diffity) | TypeScript, WebKit | Comment on lines and have Claude fix them | Needs an agent for its AI features |
| [DiffCode](https://github.com/ihou/DiffCode) | Rust, native | Side-by-side diffs, undo for most actions, built-in terminal | Closer to an IDE's diff tool |

**diffie:** three searches on GitHub and the web did not find a code review tool with that name. Diffity is the closest name, so we read that instead. This gap is not filled.

## Ideas we take, with thanks

- **GitHub Desktop (MIT):** no staging area to learn, ticks beside files and lines, the shortcuts, and the rules for building a partial commit. Headrail reimplements the behaviour in Rust. No code is copied.
- **GitButler:** save a snapshot before a risky action.
- **Diffo:** a block you have read should say so when it changes again.

## Where Headrail should be better

1. **Familiar in a minute.** Ticks instead of a staging area, as in GitHub Desktop, and the normal git words, on native GTK.
2. **Fewer things to learn.** No staging area and no new branch model. The graph is there only if you switch it on.
3. **Review built in, for any agent or none.** Checkpoint, live view, reviewed marks and plain warnings. No AI calls, keys or accounts.
4. **Help when something went wrong.** Recover looks at the repo, shows the state now and after the fix with the git commands, and can undo it.
5. **Recovery you can see.** Every risky action saves a recovery point first, or does not run.

## Rules for choosing

- When simple and powerful conflict, choose simple.
- Never claim to have invented undo or AI review. Never claim that code is safe.
- Hide a feature that is not solid.

## Not in this version

Rebase onto another branch, blame, stacked branches, line comments sent to agents, GitLab and Bitbucket pull requests, a built-in terminal, AI of any kind.
