# Decisions

Newest last. Each entry: what, and why.

- 2026-12-23: Toolchain found: Rust 1.100.1, GTK 4.24.2, libadwaita 1.10.0, GtkSourceView 5.22.0, git 2.56.1, gh 2.106.0.
- 2026-12-23: Missing: xdotool, flatpak-builder, valgrind, a window manager for Xvfb. So the app is driven under Xvfb by other means, and the Flatpak manifest cannot be built here. That must be stated wherever the manifest is mentioned.
- 2026-12-23: Perch wants to be the simplest native git app on Linux for someone who knows GitHub Desktop, with review of AI changes built in. When simple and powerful conflict, simple wins. Undo and AI review already exist elsewhere, so we never claim to have invented them.
- 2026-12-23: Research result: Gitust and Gitte already cover the everyday workflow natively. Focus goes to simplicity and Review mode. No tool called "diffie" was found in three tries; docs/scope.md says so.
- 2026-12-23: No staging area in the UI, as in GitHub Desktop. Perch compares HEAD with the working files.
- 2026-12-23: Commits are built in a temporary copy of the index and made with the normal `git commit`, so hooks and signing work and a failed commit leaves the real index alone.
- 2026-12-23: Partial commits build the new file content from the old blob plus the chosen lines, instead of using `git apply`. The result is exact and never fuzzy.
- 2026-12-23: Checkpoints and recovery points are commits under refs/perch/. They store raw file bytes with no filters, so mixed line endings come back exactly. The refs keep them safe from git gc.
- 2026-12-23: Background reads turn off hooks, fsmonitor, external diff and textconv. A repo whose own config defines filters or other programs is not opened until the user says they trust it.
- 2026-12-23: Status does not look inside submodules, because that would use the submodule's own config. Perch shows that a submodule points at a new commit, and says it does not show edits inside it.
- 2026-12-23: Syntax colours use a small line lexer of our own, not syntect or GtkSourceView. Less memory and start-up work, and it only runs on visible lines.
- 2026-12-23: Diffs use a virtualised GtkListView, one accessible row per line. It keeps the scroll position when lines are inserted above.
- 2026-12-23: Status shows a rename as one deleted and one new file until it is committed. History detects renames.
- 2026-12-23: Test runs found and fixed three git traps: (1) `git switch`, `merge` and friends silently overwrite ignored files, so Perch passes --no-overwrite-ignore. (2) A copied index needs its old timestamp, or edits from the same clock tick are missed. (3) --literal-pathspecs is inherited by hooks and by `git stash`, so it is only used for Perch's own commands.
- 2026-12-23: When neighbouring lines changed together, a partial choice puts the kept old lines before the new ones, exactly like `git add --patch`.
- 2026-12-23: Deleted branches and dropped stashes are kept under refs/perch-deleted/ so they can come back.
- 2026-12-23: Recovery points older than 60 days are removed, but the newest 20 always stay. Checkpoints are only deleted by the user.
- 2026-12-23: Test programs run side by side with scripts/test-core.sh. It fails if no test program was built, because an empty list once looked like success.
- 2026-12-23: Messages replace each other instead of queueing. Otherwise "Undo" could belong to an older action.
- 2026-12-23: When a file changes while only some lines are ticked, the ticks move along and new lines stay out, because nobody has seen them yet.
- 2026-12-23: Click-through tests run in the system temp folder and refuse to start inside any repo.
- 2026-12-23: The app ID is io.github.perch_git.Perch, a placeholder. scripts/set-id.sh will change it everywhere.
- 2026-12-23: Review marks are kept separately for each checkpoint. "Mark as reviewed" marks what is on the screen, never a newer version that arrived a moment ago.
- 2026-12-23: Review compares with a checkpoint that the user picks, or with the last commit. Commits made by an agent do not hide anything.
- 2026-12-23: Conflicts are settled inside the Changes view, not in a separate window. Choosing a version can be undone: git remembers the versions of a conflict until the merge is over.
- 2026-12-23: Copying a commit (cherry-pick) starts from "Other branch" in History, because copying a commit that is already here does nothing.
- 2026-12-23: Perch asks `gh` for pull requests and never touches its login. It fetches with git itself instead of `gh pr checkout`, so switching saves a recovery point like every other switch.
- 2026-12-23: A pull request from a fork becomes the local branch `pr-<number>`. It only moves forwards, so own commits on it are never lost.
- 2026-12-23: Pictures are opened only if their header says a sane size (at most 50 million pixels), because a tiny file can unpack to gigabytes.
- 2026-12-23: Editors and terminals come from a fixed list and are started directly. There is no free text command, because that would need a shell or our own quoting rules.
