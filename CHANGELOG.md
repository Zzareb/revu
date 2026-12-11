# Changelog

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
