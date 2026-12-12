# Changelog

## Unreleased

### Added
- `revu web`: **Preview** (`p`) opens the decisions so far in a new tab as a page for people: counts, the overall
  note, the files with their status, then the hunks with changes requested, the undecided ones (with comments and
  diffs) and the accepted ones. Nothing is written, and there is no wording meant for the agent.
- `revu web`: line buttons for the mouse. Hovering a diff line shows ✓ ✗ ○ ↻ 💬 (accept, reject, reset, improve, comment) for
  that line, or for the selected lines when it is one of them; dragging over line numbers selects lines. `b` hides
  them (remembered by the browser).
- `revu web`: **Back to files** (`f` or `Esc`) after a written review or the past reviews.

### Fixed
- `revu web`: **Write review** could be pressed again after a review was written, or from another view, and the
  hunks left to improve kept their decisions and the note, so a second review repeated the first. After writing, the
  review starts over on what is left; Write review works on the files only, once something changed.

## 0.8.4

### Added
- `revu web`: **Export JSON** and **Export HTML** buttons on a written review (after Write review, and in past
  reviews, `i`) open it in a new tab, as `revu export --format json|html` would write it. The tab's link holds a
  short-lived random code (10 minutes, read-only), never the session token.

## 0.8.3

### Fixed
- Pressing `t` crashed on the "Visual Studio Dark+" theme, which the bundled theme set no longer has. `t` now only
  cycles themes that exist (Catppuccin Mocha and Latte took its place).
- A crash left the terminal sending mouse escape codes to the shell; the panic hook now turns mouse capture and
  bracketed paste off too.
- Colors were garbled in terminals without 24-bit color (Terminal.app on macOS). revu now uses the nearest of the
  256 standard colors unless `COLORTERM` is `truecolor` or `24bit`; `REVU_COLORS=256` or `REVU_COLORS=truecolor`
  overrides the guess.

## 0.8.2

### Added
- Reject to improve: `m` rejects a hunk but leaves it in the working tree, unstaged, and asks for a note (`M`: the
  whole file; in the file list `m` / `M` for the file / its directory). The review lists it under **Changes to
  improve (left in place)** with the note and the diff, so the agent edits the code that is there instead of writing
  it again. `r` still rejects and discards (reverts). Also in `revu web` (Improve, Save and improve, `m` `M`), in the
  draft, the HTML/JSON export (`counts.improve`, comments flagged **To improve.**), `revu status` and the JSON of
  `revu status` / `revu web`.

## 0.8.1

### Fixed
- Two revu commands computing the working tree's fingerprint at once (the `revu web` watcher, the agent's
  `revu feedback`, a submit) collided on one temp git index and failed with `fingerprint.index.lock: File exists`.
  Each call now has its own.
- The fingerprint missed an edit made in the same second as the last `git add` when the file kept its size (the
  temp index got a new mtime, which hid git's "racy" check).
- `revu web`: Ctrl-C stops at once with a page open (it waited up to 25 s); a second Ctrl-C quits right away.
- `revu web`: the browser opens a private `.revu/web-launch.html` instead of the link, so the launch code is not on
  a command line other accounts can read. The server stops if the link is not opened in time.
- `revu web`: the page watches the working tree with `git status` and file stats instead of `git add -A` every 2 s.
- `revu web`: big files: highlighting is computed once, a decision sends back only its hunk, and keys pressed while a
  request runs apply in order (pressing `a` five times decides five hunks).
- `revu web`: themes are set by name only (a path read any file); comments and whole-file decisions refuse a file
  changed on disk, and "rest of the review" skips such files and lists them; a wrong launch code is reported as such.
- `revu web`: the page keeps retrying after a network drop instead of giving up; `>` and `s` no longer fail in the
  Reviews view.
- The review lock uses `flock`: released when the process ends, however it ends, and never taken by two processes.

## 0.8.0

### Added
- `revu export --format html`: the review as one self-contained HTML page (diffs, comments, the agent's replies, light
  and dark) to share or attach to a pull request.
- `revu export --format json`: the review as a JSON document with a `schema_version`, described by
  `docs/review.schema.json` (`revu export --schema`). Both take `--id` for an earlier review and `-o FILE`.
- `revu web`: a local web server for the review, on 127.0.0.1 by default, with a single-use launch link,
  a session token, Host and Origin checks and a strict Content-Security-Policy. `--host`, `--port`,
  `--allow-remote` (needed for a non-loopback address) and `--no-open`; defaults under `[web]` in the personal
  config only.
- In the browser: highlighted diffs with the agent's notes; accept, reject or reset hunks or selected lines, whole
  files or the rest of a file or review; comments on hunks and lines; the overall note; undo; reload; Write review,
  which applies and records the review as the TUI's `w` does. The draft is shared with the TUI.
- The TUI and `revu web` take a lock: one interactive review per repository at a time.
- `revu web` watches the working tree and offers to reload when the agent edits files, shows past reviews with the
  agent's replies (Reopen puts one back for the agent), has a side by side view (`s`), cycles color themes (`t`), copies a review as Markdown (Copy report), and stops on Ctrl-C or after
  30 minutes without the page open.

### Changed
- `revu mcp` runs its tools in its own process instead of starting `revu ... --json` for each call; the answers are
  the same.
- Internal: a shared core (`ops`) now does the work of the agent commands for the CLI, MCP and the web UI.

## 0.7.0

### Added
- The key help (`F1`) ends with the version, the copyright and the license (MIT).
- `F1` (as well as `?`) opens the key help, now grouped by section, in two columns on wide terminals and
  scrollable with `j` / `k` on short ones.
- Mouse: click a file or a line, scroll with the wheel. `mouse = false` turns it off.
- Hunks count as seen once the cursor has been on them: the top bar shows `12/40 seen` and the file list shows files
  not seen in full in bold.
- `snippets = [...]` in the config: Tab in an empty comment inserts the next one.
- `revu --watch` rings (bell and OSC 9 notification) when the agent's edits have stopped for 8 seconds.
- `+` / `-` show 5 more / fewer lines of the file around the current hunk (display only).
- The file list is a tree when files are in several directories; there, `A` / `R` / `U` decide every file of the
  current file's directory.
- `revu mcp`: an MCP server (stdin/stdout) exposing status, list_hunks, show_hunks, accept, reject, annotate,
  feedback, reply and done as tools.
- `revu pr <n>`: fetches a GitHub pull request with git, switches to a local `pr-<n>` branch and reviews it against its
  base; `revu export --pr <n>` then posts the review.
- `revu check`: exits 1 when staged changes were not accepted in revu, for a pre-commit hook.
- Homebrew (`brew tap zzareb/revu https://github.com/Zzareb/revu && brew install revu`), updated by each release, and
  `cargo binstall` metadata.

### Changed
- `install.sh` asks before installing the Claude Code plugin and offers to register `revu mcp` as an MCP server for
  all projects (`claude mcp add --scope user`), skipping it when already there. `--yes` answers yes to both,
  `--no-mcp` skips the server; without a terminal it installs the plugin as before and prints the MCP command.
- Dependencies: ratatui 0.30, toml 1.2, two-face 0.5 (bat 0.27 syntaxes and themes), md-5 0.11.
- GitHub Actions are pinned by commit SHA and kept up to date by Dependabot, with the Rust dependencies.

## 0.6.0

### Security
- Changes under review can no longer hide themselves: `.revu.toml` is read as committed in the base of the review,
  not from the working tree, and `.revu.toml` and `.gitattributes` are never ignored nor accepted in advance.
- Text files marked binary by `.gitattributes` (`-diff`) are shown as text, and textconv filters are not run.
- Large new files (over 512 KB) show their first 2,000 lines instead of nothing.
- `revu undo` refuses entries whose paths leave the repository, and `revu undo`/`revu clean` skip files in `.revu/`
  that revu did not write.
- Release archives carry signed build provenance; `install.sh` verifies it when `gh` is signed in. CI runs with a
  read-only token.
- `revu export` ignores a `GH_TOKEN`/`GITHUB_TOKEN` with characters a GitHub token never has.

### Added
- `revu undo`: puts back the files of the last accept, reject or write, in the working tree and the index. Refuses
  when they were edited since unless `--force` (their content is copied to `.revu/trash/` first). `--list` shows
  what can be undone.
- Decide lines, not just hunks: press `v` on a line, move, then `a`, `r` or `u` to decide only the selected lines.
  The hunk shows `BY LINE` and each changed line its own mark; writing stages and reverts exactly those lines.
- Comments on several lines: `v`, move, then `c`.
- Numbered review items and agent replies: `revu reply <n> "what I did"` answers an item; the reviewer shows the
  answers (press `i`), as do `revu feedback`, `revu feedback --id` and `revu history`.
- `.revu.toml` (and `~/.config/revu/config.toml`): `theme`, `context`, `ignore` (files never shown nor changed;
  `--no-ignore` shows them) and `accept` (files accepted in advance in the reviewer).
- The reviewer notices files changing on disk (the agent still at work) and offers `L` to reload them, keeping your
  decisions and comments on hunks that did not change; `revu --watch` reloads by itself.
- Search with `/` (Enter again finds the next match); in the file list, `/` filters files and `h` hides the ones
  already decided.
- Side-by-side view: `s` shows the old and new lines next to each other.
- `revu annotate <id> "why"`: the agent explains a hunk; the note shows above it in the reviewer, in `revu show` and
  in `revu list` (`note` in JSON), until the hunk's lines change.
- Edited lines show what changed in them: the differing part of a removed line and of the added line that replaces
  it gets a stronger background, in both views.
- `e` opens the file at the cursor's line in `$VISUAL` / `$EDITOR`, then reloads the review.
- Your own themes: `.tmTheme` files in `~/.config/revu/themes/` are listed, cycled with `t` and picked by name;
  `--theme` also takes a path to one.
- `[colors]` in the config overrides the interface colors (`background = "terminal"` keeps the terminal's own), and
  `icons = "ascii"` swaps `✓ ✗ ○ ◐ ↪ ✎` for plain ASCII marks on fonts without them.
- `revu commit`: commits what is staged with a message built from the last review (`--edit`, `--dry-run`).
- `revu export`: posts the last review on the branch's GitHub pull request, inline comments included. It uses `gh`
  when installed and signed in, else curl with GH_TOKEN / GITHUB_TOKEN; with neither it saves the request to
  `.revu/github-review.json` and prints how to post it. The repository is read from the git remote.
- `revu clean`: deletes old backups, trash, undo data and reviews (`--keep`, `--days`, `--dry-run`).

### Fixed
- The reviewer no longer hangs (and fills memory) on terminals narrower than about 22 columns; under 60 columns it
  shows the file list or the diff, whichever has the focus.
- A git repository nested in the working tree is shown as such and left alone, instead of "new empty file".
- Symbolic links are labelled as such.
- `-U0`: accepting and rejecting zero-context hunks failed (`git apply` needs `--unidiff-zero`).
- `revu feedback --done` could close a review written while the agent worked on an earlier one. `revu feedback` now
  prints the review id; `--done <id>` closes only that review, and `--done` without an id refuses a review that
  `revu feedback` never printed (exit code 4).
- Rejecting a submodule reported success and did nothing. Submodules are now their own kind: accepting stages the new
  commit, rejecting fails with the `git submodule update` command to run.
- A file whose rejected hunks could not be reverted kept its accepted hunks staged while revu reported it untouched.
  The revert is now checked first, so the file is left exactly as it was.
- A draft that could not be saved (disk full, read-only `.revu/`) ended the reviewer and lost the review; it is now a
  warning. Decisions on files that could not be applied are kept as a draft for the next `revu`.
- `--since-review` stopped working after `git gc` pruned the review's snapshot; snapshots are now kept under
  `refs/revu/<id>`.

### Changed
- Prebuilt binaries: tagging `v<version>` builds static Linux and macOS binaries (x86_64, arm64) and publishes them on
  a GitHub release. `install.sh` downloads the one for your machine and checks its SHA-256, and builds from source
  only when none fits (or with `--from-source`); it also works piped from curl.
- `revu status` and `revu feedback` skip the full working-tree snapshot when a reviewed file already changed.
- Rust 1.88 or newer is required (`rust-version` in Cargo.toml, checked by install.sh and CI).

## 0.4.0

### Added
- `revu --since-review` (and on every command): review only what changed since the last review was written, so the
  next round after a branch review shows just the agent's follow-up.
- Per-file stamps: every review keeps the modification time and MD5 of its files. `revu history` lists every review
  (open, stale, replaced, done) with the files changed since; `revu feedback --id <id>` prints an earlier review and
  `revu feedback --reopen <id>` makes it the open one again.
- Drafts: decisions and comments are saved while you review and restored on the same hunks next time;
  `revu --fresh` starts over.
- Long diff lines and comments wrap instead of being cut off.
- Comment input has a caret (arrows, Home/End, word moves and deletes); pasting text with line breaks is safe.
- CI on Linux and macOS: `cargo fmt --check`, `clippy -D warnings`, `cargo test`.

### Fixed
- Rejecting a binary change lost its content: it is now copied to `.revu/trash/` first.
- Files that are not UTF-8 could not be accepted or rejected.
- File names with quotes, tabs or control characters were misread.
- Files edited while the reviewer was open could be reverted with stale hunks; they are now left alone and reported.
- `accept` / `reject` reported hunks as applied when their patch failed.
- Rejected broken symlinks were reported as reverted but left in place.
- During a merge with conflicts, revu said "no changes"; it now names the conflicted files.
- The feedback said everything was accepted when nothing had been decided.
- `/revu:feedback` now explains branch reviews and files that were not applied.

## 0.3.0

- Branch reviews: `revu --base <ref>`.
- `install.sh` installs or updates the Claude Code plugin.
