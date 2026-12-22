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
