# revu

**`git add -p` for the age of coding agents.** Review the changes your AI agent made, hunk by hunk, in your terminal.
Accept, reject, or comment, then hand the feedback straight back to the agent.

![revu reviewing an agent's changes](docs/screenshot.png)

## What's a hunk?

One block of changed lines in a diff, with a few unchanged lines around it for context. An edit in three places of a file is usually three hunks, and revu lets you keep or undo each one separately.

## The loop

1. Claude (or any agent) edits your code.
2. In another terminal pane, run `revu`. Step through every hunk: **a** accept, **r** reject, **c** comment on a line.
3. Press **w**:
   - accepted hunks are **staged**,
   - rejected hunks are **reverted** in the working tree (new files go to `.revu/trash/`),
   - your notes are written to **`.revu/feedback.md`**, formatted for an agent.
4. Back in Claude Code, run **`/revu:feedback`**. Claude fixes exactly what you flagged and leaves its new edits unstaged.
5. Run `revu` again to review only the follow-up.

The app only needs git, so it works with any agent. The plugin is the bridge for Claude Code.

## Install

```bash
cargo install --path .
```

Claude Code plugin (from a clone of this repo):

```
/plugin marketplace add ./path/to/revu
/plugin install revu@revu
```

## Usage

```bash
revu                 # review working tree changes + untracked files
revu -U1             # less context: splits edits into smaller hunks
revu --staged        # review what's staged (review-only)
revu -- HEAD~1       # any git diff arguments (review-only)
revu --theme Nord    # see --list-themes; press t to cycle live
```

In review-only mode nothing in the repo changes; `w` only writes the feedback file.

## Keys

| Key | Action |
|---|---|
| `j` `k` / arrows | move line |
| `ctrl-d` `ctrl-u` | half page |
| `n` `N` | next / previous hunk |
| `J` `K` / `→` `←` | next / previous file |
| `Tab` | focus the file list: `j`/`k` pick a file, `a`/`r` accept/reject it whole, `Enter` back to the diff |
| `a` / `r` | accept / reject hunk, jump to next pending |
| `A` / `R` | accept / reject whole file |
| `u` | reset hunk to pending |
| `c` | comment on the line (on the `@@` line: the whole hunk) |
| `x` | delete comment |
| `C` | overall note for the agent |
| `t` | cycle theme |
| `w` | write |
| `?` | help |
| `q` | quit without writing |

## Safety

- Nothing touches the repo until you press `w` and confirm.
- Before applying, the full original diff is saved to `.revu/backup-<time>.patch`.
- Rejected untracked files are moved to `.revu/trash/<time>/`, not deleted.
- `.revu/` is added to `.git/info/exclude`, so it never shows up in `git status`.

## Build & test

```bash
cargo test
```

Rust, [ratatui](https://ratatui.rs), syntax highlighting by [syntect](https://github.com/trishume/syntect) with bat's syntax and theme bundle ([two-face](https://github.com/CosmicHorrorDev/two-face)).
