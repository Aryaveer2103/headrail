# Ten good first issues

Ready to paste into GitHub. Each one is small, has a clear end, and names the place to start.

### 1. Let people add their own editor
Headrail only knows the editors in `EDITORS` in `crates/headrail/src/tools.rs`. Add a way in Settings to choose any installed app through GIO's list of apps. It must still start without a shell.
**Done when:** an app that is not in the list can be chosen, is remembered, and opens a file whose name has spaces and quotes.

### 2. Build and test the Flatpak
`packaging/io.github.aryaveer2103.Headrail.yml` was written but never built. Build it, fix what is wrong, and write down what does not work inside the sandbox, such as hooks.
**Done when:** the README can list the build steps, with their limits.

### 3. More languages in the syntax colours
`crates/headrail/src/highlight.rs` colours by simple rules for each language. Pick one that is missing or weak, for example Zig, Elixir or Haskell.
**Done when:** the language has a test like the ones at the end of that file.

### 4. Fold long runs of unchanged lines, and unfold them
The diff shows three lines around each change. Let people click to see ten more above or below.
**Done when:** the scroll position stays, and ticks on lines are kept.

### 5. A warning rule for database migrations
Add a rule to `crates/headrail-core/src/warnings.rs` for changed files in `migrations/` folders. Changing an old migration is worse than adding a new one, so say which it is.
**Done when:** both cases have a test, and the explanation fits in two sentences.

### 6. Remember the height of the details in History
The divider between the list of commits and the details below goes back to its default each time.
**Done when:** its position is saved in `settings.rs` like the width of the file list.

### 7. Show who wrote a commit with a small coloured circle
Two letters on a colour made from the name. No pictures from the internet, because Headrail asks no server for them.
**Done when:** it is readable in light and dark, and a screen reader does not read the letters.

### 8. Translations
All texts are in the code in English. Set up gettext, move the texts of one view, and translate it to one language that you speak.
**Done when:** `LANG=xx headrail` shows that view translated, and CONTRIBUTING explains how to add a language.

### 9. Say when file watching is incomplete
If the system runs out of inotify watches, Headrail looks every five seconds instead. It should say so once, and link to an explanation of `fs.inotify.max_user_watches`.
**Done when:** a small note shows up in that case only. `Watcher::is_partial` knows it.

### 10. Search inside the shown diff
Ctrl+F filters the file list. People expect it to search the diff when the diff has the focus.
**Done when:** Enter goes to the next match, Escape closes the search, and a 10,000-line diff stays smooth.
