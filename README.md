# revu

**`git add -p` for the age of coding agents.** Review the changes your AI agent made, hunk by hunk, in your terminal.
Accept, reject, or comment, then hand the feedback straight back to the agent.
Works with Claude Code, Codex, Cursor, Gemini CLI, Aider, or any agent that can run a shell command.

![Reviewing an agent's changes in revu: reject one line, comment on it, accept the rest, write](docs/gifs/review.gif)

<sup>Reject just the debug line, say why, keep the rest of the hunk, accept the new test, add a note, write.</sup>

## Why revu?

Your agent writes code faster than you can read it. Somewhere around the fourth file you start skimming, and by the
ninth you type "looks good" and hope. Then you spend the afternoon explaining in a chat box which three lines out of
four hundred were wrong, and the agent cheerfully rewrites the other 397.

revu is the missing half of that conversation. The agent writes; **you review, like a teammate on a pull request**:
keep the good hunks, throw out the bad ones, leave a note on the exact line that bugs you. Then one command hands it
all back to the agent as a precise, machine-readable review. It fixes what you flagged, touches nothing you approved,
and you only ever re-read what changed since last time.

Human reviews, agent revises, repeat until it's right. No copy-pasting diffs into chat, no "undo everything you just
did", no rubber stamps. Just a tight loop between you and your agent, running in your terminal.

- [Why revu?](#why-revu)
- [What's a hunk?](#whats-a-hunk)
- [The loop](#the-loop)
- [Install](#install)
- [Reviewing (the TUI)](#reviewing-the-tui)
- [Configuration](#configuration)
- [Using revu from agents](#using-revu-from-agents)
- [The review file and its lifecycle](#the-review-file-and-its-lifecycle)
- [Safety](#safety)
- [Development](#development)

## What's a hunk?

One block of changed lines in a diff, with a few unchanged lines around it for context. An edit in three places of a
file is usually three hunks, and revu lets you keep or undo each one separately.

## The loop

1. Your agent edits your code.
2. In another terminal pane, run `revu`. Step through every hunk: **a** accept, **r** reject, **m** reject to improve,
   **c** comment on a line.
3. Press **w**:
   - accepted hunks are **staged**,
   - rejected hunks are **reverted** in the working tree (new files go to `.revu/trash/`),
   - hunks **to improve** stay in the working tree, unstaged, with your note: the agent edits the code that is there
     instead of writing it again (use it when the idea is right but the code needs work),
   - your notes become the **open review**, written for an agent.
4. Tell the agent to act on it:
   - Claude Code: **`/revu:feedback`**
   - any other agent: *"Run `revu feedback` and address the review."*

   It fixes exactly what you flagged, answers each item (`revu reply 2 "switched to logging"`), leaves its new edits
   unstaged, and closes the review with `revu feedback --done <id>`.
5. Run `revu` again to review only the follow-up. Press **i** to read the agent's answers.

![The agent reads the review, fixes the code, answers each item; the person reads the answers and reviews the follow-up](docs/gifs/agent.gif)

<sup>The agent (a stand-in script here) reads the review, fixes the code and answers each item. Back in revu, `i` shows
its answers and `s` shows the follow-up side by side.</sup>

Changed your mind? `revu undo` puts back what the last accept, reject or write changed:

![revu reject --all by mistake, then revu undo](docs/gifs/undo.gif)

## Install

On Linux or macOS (x86_64 or Apple silicon / arm64):

```bash
curl -fsSL https://raw.githubusercontent.com/Zzareb/revu/main/install.sh | bash
```

The script downloads the prebuilt binary for your machine from the [latest release](https://github.com/Zzareb/revu/releases/latest),
checks its SHA-256 and puts it in `~/.local/bin`. When no binary fits (or with `--from-source`), it builds revu with
cargo instead, which needs **Rust 1.88+** ([rustup.rs](https://rustup.rs)). Then it looks for Claude Code (the `claude`
command on your PATH, or where its installers put it, such as `~/.claude/local/claude`) and asks two questions:

- **Install the revu plugin?** (`/revu:feedback` and the agent guide). Once installed, later runs update it if older,
  enable it if disabled, and leave it alone if current.
- **Register revu as an MCP server, for all your projects?** (`claude mcp add --scope user revu -- revu mcp`), so Claude
  can call revu as tools. Skipped when it is already registered.

Enter means yes. Without a terminal to ask on (CI, scripts), it installs the plugin and only prints the MCP command;
`--yes` answers yes to both, `--no-plugin` and `--no-mcp` skip them. Run it again to update.

```bash
curl -fsSL https://raw.githubusercontent.com/Zzareb/revu/main/install.sh | bash -s -- --yes          # no questions
curl -fsSL https://raw.githubusercontent.com/Zzareb/revu/main/install.sh | bash -s -- --no-plugin --no-mcp  # binary only
curl -fsSL https://raw.githubusercontent.com/Zzareb/revu/main/install.sh | bash -s -- --from-source  # build with cargo
REVU_BIN_DIR=/usr/local/bin ./install.sh   # where the binary goes (default ~/.local/bin)
```

From a clone, `./install.sh` builds that checkout. Windows is not supported yet (revu relies on Unix paths and
symlinks); WSL works.

### Homebrew, cargo-binstall

```bash
brew tap zzareb/revu https://github.com/Zzareb/revu && brew install revu
cargo binstall --git https://github.com/Zzareb/revu revu      # the release binary, no build
```

### Manual install

Download a `revu-<target>.tar.gz` from the [releases](https://github.com/Zzareb/revu/releases) (each has a signed build
attestation: `gh attestation verify revu-<target>.tar.gz --repo Zzareb/revu`), or build it:

```bash
cargo install --git https://github.com/Zzareb/revu --locked
```

Then, for Claude Code, either from the terminal:

```bash
claude plugin marketplace add Zzareb/revu
claude plugin install revu@revu
claude mcp add --scope user revu -- revu mcp     # optional: revu as MCP tools
```

or inside Claude Code:

```
/plugin marketplace add Zzareb/revu
/plugin install revu@revu
```

### Other agents

Add the agent instructions to your project, so any agent knows how to read and close reviews:

```bash
revu guide >> AGENTS.md      # Codex, Cursor, Gemini CLI, and others that read AGENTS.md
revu guide >> CLAUDE.md      # Claude Code without the plugin
```

### Update / uninstall

```bash
curl -fsSL https://raw.githubusercontent.com/Zzareb/revu/main/install.sh | bash   # update
rm ~/.local/bin/revu                     # remove the binary (or: cargo uninstall revu)
claude plugin uninstall revu@revu        # remove the plugin
claude mcp remove revu --scope user      # remove the MCP server
```

## Reviewing (the TUI)

```bash
revu                 # review working tree changes + untracked files
revu -U1             # less context: splits edits into smaller hunks
revu --base main     # review the whole branch since it split from main
revu pr 42           # fetch GitHub pull request #42, switch to it, review it against its base
revu --staged        # review what's staged (review-only)
revu -- HEAD~1       # any git diff arguments (review-only)
revu --theme Nord    # see --list-themes; press t to cycle live
revu --since-review  # only what changed since the last review (the agent's follow-up)
revu --fresh         # drop the saved draft and start the review over
revu --watch         # reload by itself while the agent is still editing
```

**Decide lines, not just hunks.** Press `v` on a line, move, then `a`, `r` or `u`: only the selected lines are
accepted, rejected or reset. The hunk shows `◐ BY LINE` and each changed line its own ✓ ✗ ○, and writing stages and
reverts exactly those lines. With a selection, `c` comments on all of its lines at once.

**The agent still at work?** When files change on disk, the top bar says `changed on disk`; press `L` to reload. Your
decisions and comments stay on every hunk that did not change. `revu --watch` reloads by itself, and rings (bell and
terminal notification) once the agent's edits have stopped for 8 seconds.

**Mouse.** Click a file or a line to go there; the wheel scrolls the pane under it. Set `mouse = false` to keep your
terminal's own text selection (most terminals also select with Shift held).

**Seen.** The top bar counts the hunks you have looked at (`12/40 seen`), whatever you decided, and the file list shows
files you have not looked at in full in bold.

**Find your way.** `/` searches the diff (Enter again for the next match), `s` switches to a side-by-side view, and in
the file list (`Tab`) `/` filters files by path and `h` hides the ones you already decided.

Your decisions and comments are saved as a draft while you review (`.revu/draft.json`). Quit, close the terminal or
crash, and the next `revu` puts them back on the same hunks. Writing the review removes the draft.

Long lines wrap (`↪`) instead of being cut off. While typing a comment: `←` `→` `Home` `End`, `ctrl-w` deletes a word,
`ctrl-u` / `ctrl-k` delete to the start / end. Pasting text with line breaks does not submit the comment.

In review-only mode nothing in the repo changes; `w` only writes the review.

### Pull requests

`revu pr 42` reviews a GitHub pull request locally, for example one a cloud agent opened. It fetches the PR with plain
`git fetch` (no gh needed), switches to a local branch `pr-42` at its head, and opens `revu --base <its base>`. The base
comes from `--into BRANCH`, else from the GitHub API when gh or a token is available, else the remote's default branch.
Rejected hunks are reverted and staged on `pr-42` (commit and push them to the PR if you want), and
`revu export --pr 42` posts your comments as a review on the PR. It stops if you have uncommitted changes.

### Branch reviews

`revu --base main` reviews everything your current branch changes compared to `main`, like a pull-request review:
commits, staged and unstaged changes, and new files. It diffs against the point where the branch split off (the
merge-base), so anything `main` gained since then stays out of the way. Any branch, tag or commit works as the base.

- **Accept** approves a hunk and changes nothing.
- **Reject** reverts the hunk in the working tree and the index, so the revert is staged as a new change: commit it
  (or let the agent do it while it addresses your notes).
- The review records the base, and the feedback tells the agent it was a branch review.
- For the next round, `revu --since-review` shows only what the agent changed after your review, not the whole branch
  again.

| Key | Action |
|---|---|
| `j` `k` / arrows | move line |
| `ctrl-d` `ctrl-u` | half page |
| `n` `N` | next / previous hunk |
| `>` `<` | next / previous pending hunk |
| `}` `{` | next / previous comment |
| `J` `K` / `→` `←` | next / previous file |
| `Tab` | focus the file list: `j`/`k` pick a file, `a`/`r` accept/reject it whole, `Enter` back to the diff |
| `a` / `r` | accept / reject hunk, jump to next pending |
| `m` | reject to improve: the hunk stays as it is (not reverted, not staged) and the review asks the agent to revise it; opens a comment on the hunk to say what to change. Always the whole hunk |
| `A` / `R` / `M` | accept / reject / improve whole file (in the file list: `a` `r` `m` the file, `A` `R` `M` every file of its directory; `U` resets them) |
| `ctrl-a` / `ctrl-r` | accept / reject the rest of the file: its pending hunks that have no comment (comment one hunk, then `ctrl-a` keeps the others). In the file list: the rest of every listed file (use `/` to filter them first). In a `/` search: every pending hunk whose added or removed lines contain the text |
| `z` | undo the last decision or comment change (repeatable) |
| `+` / `-` | show 5 more / fewer lines of the file around the hunk |
| `u` | reset hunk to pending |
| `v` | select lines: then `a` / `r` / `u` decide only them, `c` comments on them, `Esc` cancels |
| `c` | comment on the line (on the `@@` line: the whole hunk) |
| `alt-Enter` | in a comment: save it and reject the hunk (or the selected lines) |
| `x` | delete comment |
| `C` | overall note for the agent |
| `/` | search (in the file list: filter files) |
| `s` | side by side / unified |
| `h` | hide / show decided files |
| `i` | the agent's replies to the last review |
| `L` | reload from disk, keeping your decisions |
| `e` | open the file at this line in `$VISUAL` / `$EDITOR`, then reload |
| `t` | cycle theme |
| `w` | write |
| `F1` / `?` | every key, by section (`j` `k` scroll it on small terminals) |
| `q` | quit without writing (the draft is kept) |

The mouse works too (click a file or a line, wheel to scroll), and `Tab` in an empty comment inserts the next of your
`snippets`.

### After writing

```bash
revu undo              # put back what the last write (or accept / reject) changed; --list, --force
revu commit            # commit what is staged, with a message built from the review; --edit, --dry-run
revu export            # post the review on the branch's GitHub pull request, inline comments included
revu export --format html   # save the review as one page to share: .revu/review-<id>.html, or -o FILE
revu export --format json   # the review as a versioned JSON document for scripts; --schema prints its schema
revu clean             # delete old backups, trash and reviews; --keep 20 --days 30 --dry-run
```

`revu undo` refuses when a file it would restore was edited since (by you or the agent); `--force` does it anyway and
copies their current content to `.revu/trash/` first. Run it again to undo the change before.

`revu export` is for branch reviews of pushed work (`revu --base main`, write, commit, push, export): GitHub only
accepts comments on lines that are part of the pull request. It reads the repository from your git remote and posts
with the [`gh`](https://cli.github.com) CLI when it is installed and signed in, otherwise with curl and a token from
`GH_TOKEN` or `GITHUB_TOKEN`. With neither, it saves the request to `.revu/github-review.json` and prints the command
to post it. `--dry-run` prints the request.

`revu export --format html` writes one self-contained page (no scripts, fonts or images from elsewhere, light and dark
themes, prints well): the summary, your note, each rejected change with its diff, your comments, and the agent's reply
under each item. Attach it to a pull request or send it to a teammate. On a terminal it goes to
`.revu/review-<id>.html`; `-o FILE` picks the file, and piping prints it.

`revu export --format json` prints the same review for scripts and dashboards: id, status, dates, base, counts, note,
numbered items with the agent's replies, line comments (path, side, line), files and whether each changed since, and
the feedback markdown. The document carries `schema_version` (now 1), which changes only when a field is removed or
changes meaning; new fields can appear any time, so ignore the ones you don't know. Its JSON Schema is
[`docs/review.schema.json`](docs/review.schema.json), also printed by `revu export --schema`. Both formats take
`--id <id>` for any review in `revu history`.

## Configuration

Put a `.revu.toml` at the root of the repository (shared with your team), or `~/.config/revu/config.toml` for your own
defaults. The repository file wins for single values; lists from both apply.

```toml
theme = "Nord"                          # color theme (see revu --list-themes, and themes below)
context = 2                             # lines of context around changes, like -U
ignore = ["Cargo.lock", "**/*.snap"]    # never shown, never changed by revu (--no-ignore shows them)
accept = ["package-lock.json"]          # accepted in advance in the reviewer (u to undo)
snippets = ["nit: ", "needs a test"]    # Tab in an empty comment inserts the next one
mouse = false                           # no clicks or wheel in the reviewer
```

A pattern without `/` matches the file name in any directory, like `.gitignore`. Command-line flags win over the file.
revu reads `.revu.toml` as committed in the base of the review (HEAD, or the merge-base with `--base`), not from the
working tree: an agent cannot hide its changes by editing it. Edits to it apply once committed (the reviewer says so),
and `.revu.toml` and `.gitattributes` are always shown, whatever `ignore` and `accept` say.
Hunk ids depend on the context, so agents and people sharing a `.revu.toml` see the same ids.

### Themes, colors and fonts

**Themes.** revu ships the 25+ syntax themes of [bat](https://github.com/sharkdp/bat) (`revu --list-themes`).
Pick one with `--theme`, `theme = "..."` in the config, or press `t` in the reviewer to cycle through the usual
dark and light ones. The interface (backgrounds of added and removed lines, cursor, badges) follows the theme.
Themes use 24-bit color when the terminal says it has it (`COLORTERM=truecolor`, as in iTerm2, WezTerm, kitty,
Ghostty), else the nearest of the 256 standard colors (macOS Terminal.app). Force either with `REVU_COLORS=truecolor`
or `REVU_COLORS=256`.

**Your own theme.** Any TextMate / Sublime `.tmTheme` file works: drop it in `~/.config/revu/themes/` and it is
listed by `--list-themes`, cycled by `t` and selected by its file name (`theme = "my-theme"`). You can also give a
path: `revu --theme ~/themes/my-theme.tmTheme`. Most editor color schemes exist in this format (search "tmTheme").

**Colors.** A `[colors]` table overrides the interface colors on top of any theme. Each value is `"#rrggbb"`,
`"#rgb"`, a terminal color name (`"blue"`, `"lightgreen"`), a 256-palette number (`"208"`), or `"terminal"` for the
terminal's own color. Unset keys follow the theme.

```toml
[colors]
background = "terminal"   # keep your terminal's background (and its transparency)
foreground = "#d8dee9"
dim        = "#6b7280"    # line numbers, hints, pending marks
accent     = "#88c0d0"    # cursor gutter, title, selection
added      = "#a3be8c"    # + lines, ✓ marks
added_bg   = "#2e3b2e"    # background of + lines
removed    = "#bf616a"    # - lines, ✗ marks
removed_bg = "#3b2e30"    # background of - lines
cursor     = "#434c5e"    # cursor line tint
warning    = "#ebcb8b"    # branch badge, BY LINE, comments
```

By default `added_bg` and `removed_bg` are `added` and `removed` blended into the background. Use hex colors for
`accent`, `added` and `removed` if you leave those two unset, so they can be blended.

**Fonts.** revu draws text; your terminal picks the font, so set it there (Ghostty, iTerm2, WezTerm, Kitty,
Windows Terminal...). Any monospace font works; ones with good Unicode coverage (JetBrains Mono, Fira Code,
Cascadia Code, any Nerd Font) show the marks `✓ ✗ ○ ◐ ↪ ✎` cleanly. If yours shows boxes or question marks, use
plain ASCII marks (`+ x - ~ > *`):

```toml
icons = "ascii"
```

The GIFs above use JetBrains Mono and the OneHalfDark theme.

## Reviewing in the browser

![revu web: a hunk with the agent's note and a comment on a removed line](docs/gifs/web.png)

`revu web` serves the review on `127.0.0.1` and opens your browser. It is the same review as the TUI: accept or
reject hunks (or selected lines: click a line number, shift-click to extend), comment on a hunk or on lines, leave an
overall note, undo, then **Write review**, which applies it and hands the feedback to the agent exactly like `w` in
the TUI. Decisions change nothing on disk until then; they are kept as a draft shared with the TUI, so closing the tab
loses nothing. Press `?` for the keys (`a` `r` `u` `A` `R` `c` `C` `z` `n` `N` `J` `K` `>` `L` `w`, ctrl-a / ctrl-r
for the rest of the file, `s` side by side, `t` next color theme, `p` preview, `f` back to the files, `b` line buttons, `i` past reviews with the agent's replies, Reopen
**Copy report**, which copies the review as Markdown to paste anywhere, and **Export JSON** / **Export HTML**, which
open the review in a new tab in the same formats as `revu export --format json|html`; save it from there). Export
links carry their own random code, never the session token, are read-only and expire after 10 minutes.

With the mouse, hover any line of the diff: small buttons on its right accept (✓), reject (✗), reset (○) or comment
(💬) that line, or all the selected lines when it is one of them. ↻ asks what to improve, puts that comment on the
line(s) and marks the whole hunk to improve (improve always covers a hunk: the agent revises it). Drag over line numbers to select lines (click selects
one, shift-click extends). `b` turns the line buttons off or on (remembered by the browser).

**Preview** (`p`) opens, in a new tab, what you decided so far as a page for people, without writing anything:
counts, the overall note, every file with its status, then the hunks with changes requested (to discard or to
improve) and the undecided ones with their comments and diffs, and the accepted ones. It has none of the wording
meant for the agent. **Write review** works on the files only, and only once something is decided or commented since
the last review; after a review is written, **Back to files** (`f` or `Esc`) returns to what is left to review.

While the page is open it watches the working tree like `revu --watch`: when the agent edits files a banner offers
to reload. The server stops on Ctrl-C, or after 30 minutes without the page open.

Only one interactive review runs per repository: while `revu web` serves, `revu` (the TUI) refuses to start, and
the other way round. If the agent edits a file you are deciding on, revu refuses the decision and asks you to
reload (`L`), keeping your decisions on the hunks that did not change.

```bash
revu web                     # a free port on 127.0.0.1, opens the browser
revu web --base main         # a branch review, as with the TUI
revu web --port 7420 --no-open   # fixed port, print the link only (SSH: forward the port)
revu web --fresh             # start over instead of resuming the draft
```

The link printed at start works once, for 60 seconds: the page swaps it for a session token, kept in the tab's
sessionStorage (a reload keeps it; another tab needs a new link). The browser is sent to the link through
`.revu/web-launch.html`, readable only by you, so the code is not on a command line other accounts can see. If
nobody opens the link in time, the server stops and frees the repository for the TUI. The server answers only to
`localhost` or an IP address with its own port (no domain names, which stops DNS rebinding), refuses requests from
other sites, and sends a strict Content-Security-Policy. Ctrl-C stops it at once (press it twice if a request is
still running); your draft is kept.

To review from another machine, prefer an SSH tunnel to plain HTTP: `ssh -L 7420:127.0.0.1:7420 host`, then
`revu web --port 7420 --no-open` on the host and open the printed link locally.

`--host <ip>` listens elsewhere. Anything but a loopback address needs `--allow-remote` too and prints a warning:
traffic is plain HTTP, so anyone on that network can read the diff and the token. Defaults can go under `[web]`
(`host`, `port`, `allow_remote`) in `~/.config/revu/config.toml`; `[web]` in a repository's `.revu.toml` is ignored,
so a change under review cannot open the server to the network.

`cargo install --no-default-features` builds revu without the web server.

## Using revu from agents

Every command is non-interactive and takes `--json`. `revu guide` prints these instructions for agents.

Agents that speak MCP can call revu as tools instead: `revu mcp` serves `status`, `list_hunks`, `show_hunks`,
`accept`, `reject`, `annotate`, `feedback`, `reply` and `done` on stdin/stdout, in the directory it starts in.

```bash
claude mcp add --scope user revu -- revu mcp   # Claude Code (install.sh offers it); other clients: command "revu", args ["mcp"]
```

```bash
revu status              # unstaged hunks + review state (none / open / stale / done)
revu feedback            # print the open review (markdown), with its id and numbered items
revu reply <n> <text>    # answer item n: what you changed, or why not
revu feedback --done <id>  # close it once every item is addressed
revu list                # every unstaged hunk with its id
revu show <id>...        # diff of hunks
revu accept <id>...      # stage hunks       (or --file PATH, --all)
revu reject <id>...      # revert hunks      (or --file PATH, --all)
revu annotate <id> "why" # explain a hunk; the reviewer sees the note above it
revu list --base main    # any command with --base (before or after it) works on the whole branch
revu list --since-review # only what changed since the last review was written
revu history             # every review, and which of its files changed since
revu feedback --id <id>  # print an earlier review (open, replaced or done)
revu feedback --reopen <id>  # make an earlier review the open one again
```

```console
$ revu list
21cbbc9f  src/api.ts     @@ -1,5 +1,8 @@  +3 -0
a0d76eb4  src/api.ts     @@ -8,7 +11,3 @@ export async function getUser(id: string) {  +1 -5
dc1afcee  src/logger.ts  [new file] @@ -0,0 +1 @@  +1 -0
$ revu reject a0d7
reverted 1 hunk(s): a0d76eb4
original diff saved: .revu/backup-1797002733955.patch
```

- **Hunk ids** are 8 hex characters; any unique prefix of 4+ works. An id is a hash of the file path and the hunk's own
  lines (not its line numbers), so it stays valid while other hunks are accepted or rejected. Use the same `-U` for
  `list` and `accept`/`reject`.
- With `--base <ref>`, `accept` only approves and `reject` stages a revert, as in the TUI.
- **Exit codes:** `0` ok, `1` error, `2` unknown or ambiguous id, `3` no open review, `4` `feedback --done` refused
  (the open review is not the one the agent read: a newer one was written meanwhile).
- `revu feedback --done` without an id only closes a review that `revu feedback` already printed, so an agent can't
  close a review it never saw.
- `feedback --json` returns `status`, `id`, `created`, counts, `path` and the `markdown`; `list --json --diff` includes
  each hunk's patch.
- Running plain `revu` without a terminal fails with a pointer to `revu guide`, so an agent can't get stuck in the UI.

## The review file and its lifecycle

| State | Meaning | What changes it |
|---|---|---|
| `none` | no review written yet | a person presses `w` in the TUI |
| `open` | waiting for the agent | the agent runs `revu feedback --done <id>` → `done` |
| `stale` | open, but files changed since it was written: line numbers may be off | undoing the change makes it `open` again |
| `done` | addressed | the next review written in the TUI → `open` |

- Every review is kept in `.revu/history/<time>.md`. The open one is also at `.revu/feedback.md`; closing it removes
  that copy, so a finished review is never applied twice.
- Staleness compares a content hash of the working tree (tracked and untracked files, respecting `.gitignore`). Commits
  don't count, so committing the reviewed work keeps the review open; editing or adding files makes it stale.
  `revu feedback` then starts with a **Stale review** warning.
- Writing a new review while one is still open asks first, and the old one stays in history (`replaced`).
- Items are numbered (overall note, each rejected change, each comment). The agent answers them with `revu reply`;
  `revu history` shows how many were answered, and `revu feedback --id <id>` lists the answers.
- `--since-review` compares the working tree with a snapshot taken when the review was written. Snapshots are kept
  under `refs/revu/<id>`, so `git gc` does not remove them; normal pushes don't include them.
- Each review also keeps the **modification time and MD5** of every file it covered
  (`.revu/history/<id>.json`). `revu history` and `revu feedback --id <id>` use them to say exactly which files changed
  since; a file that was only touched (same content) does not count.

## Commit only what was reviewed

`revu check` exits 1 when the index holds changes that were not accepted in revu: files staged with `git add`, or
staged again after an accept. Use it as a pre-commit hook so nothing unreviewed slips into a commit:

```bash
printf '#!/bin/sh\nexec revu check\n' > .git/hooks/pre-commit && chmod +x .git/hooks/pre-commit
```

`git commit --no-verify` skips it. Files `.revu.toml` ignores are not checked. With the
[pre-commit](https://pre-commit.com) framework, use a `local` hook with `entry: revu check` and `pass_filenames: false`.

## Safety

- Nothing touches the repo until you press `w` and confirm, or an agent runs `accept` / `reject`.
- Branch reviews never rewrite commits: rejected hunks become a new, staged change on top.
- Before applying, the full original diff is saved to `.revu/backup-<time>.patch`, and the working tree and index are
  snapshotted (under `refs/revu/undo/`), so `revu undo` can put everything back.
- A file whose rejected hunks no longer apply is left exactly as it was: its accepted hunks are not staged either.
- Submodules can be accepted (the new commit is staged) but not rejected: revu says to run `git submodule update`
  instead of pretending.
- Rejected untracked files are moved to `.revu/trash/<time>/`, not deleted. Rejected binary changes are copied there
  before being reverted (a patch cannot hold them).
- The reviewer stamps every file it shows (modification time and MD5). If a file changes while you review (say the agent
  is still editing), pressing `w` leaves that file alone and says so; the feedback lists it under **Not applied**.
- While a merge has unresolved conflicts, revu refuses to review and names the conflicted files.
- `.revu/` is added to `.git/info/exclude`, so it never shows up in `git status` or in reviews.

## Development

```bash
cargo test
cargo clippy --all-targets -- -D warnings
cargo fmt --check
```

CI runs the same three on Linux and macOS for every pull request.

The GIFs in this README are real recordings: `docs/demo/` holds the demo repository script, the key sequences and a
small pty recorder. Each one is recorded with `python3 docs/demo/rec.py docs/demo/review.json review.cast` (after
`docs/demo/setup.sh`) and rendered with [agg](https://github.com/asciinema/agg).

### Releasing

Bump the version in `Cargo.toml` and `plugin/.claude-plugin/plugin.json` (a test keeps them equal), add the
`## <version>` section to `CHANGELOG.md`, merge, then tag: `git tag v0.7.0 && git push origin v0.7.0`. The Release
workflow checks the tag against `Cargo.toml`, builds static Linux (musl) and macOS binaries for x86_64 and arm64, and
publishes them with their SHA-256 on a GitHub release whose notes come from the changelog.

The tests drive the real binary against temporary git repositories: hunk selection, staging and reverting, and the
review lifecycle.

Rust, [ratatui](https://ratatui.rs), syntax highlighting by [syntect](https://github.com/trishume/syntect) with bat's
syntax and theme bundle ([two-face](https://github.com/CosmicHorrorDev/two-face)).

## License

[MIT](LICENSE)
