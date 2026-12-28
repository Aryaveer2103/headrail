# Changelog

## 0.1.0-alpha (2026-12-28)

First public test version.

- **Changes:** see what changed with syntax colours, unified or split, pictures too. Commit files, hunks or single lines. Amend, undo the last commit, discard with a way back. Settle conflicts for each hunk.
- **Review:** checkpoints, live changes, reviewed marks, warnings, restore. A checkpoint can be saved by itself whenever Claude Code or Codex starts, with `perch-git checkpoint --agent NAME` for others.
- **Agents:** two to four copies of one repo with an agent in each, on one screen. Compare the same file side by side and keep the better result, with undo.
- **History:** a table with a graph of one or all branches, search by message, author, hash or file. Revert, cherry-pick, tags. Reorder, squash, reword and split commits that are not pushed, with undo.
- **Recover:** thirteen kinds of mistakes, what fits the repo first. Shows now, after and the git commands. With undo.
- **Pull requests** through GitHub's `gh` tool, with their checks.
- **Stashes** with a name, of only some files, hunks or lines. Look inside, apply or pop them on any branch.
- Fetch, pull, push and publish, with progress, cancel, and errors in plain words.
- Create, rename, delete, merge and switch branches. Bring your changes along or stash them.
- Open, clone and create repos. Several repos at once, each in its own window. `Ctrl+K` finds everything.
