use anyhow::{bail, Context, Result};
use clap::{Args, Parser, Subcommand};
use ratatui::crossterm::event::{
    self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture, Event, KeyEventKind,
};
use ratatui::crossterm::execute;
use revu::app::{App, Exit};
use revu::cli::{self, Selection};
use revu::config::Config;
use revu::diff::Base;
use revu::highlight::Highlighter;
use revu::review::{Decision, Review};
use revu::state::{self, Live};
use revu::{apply, diff, draft, housekeeping, stamp, ui};
use std::io::IsTerminal;
use std::path::PathBuf;

const ABOUT: &str = "Review your coding agent's changes hunk by hunk, then hand the feedback back to it";

const LONG_ABOUT: &str = "\
revu: `git add -p` for the age of coding agents.

Your agent writes code faster than you can read it. revu lets you review its
changes like a teammate's pull request, one hunk (one block of changed lines)
at a time: keep the good ones, throw out the bad ones, and leave a note on the
exact line that bugs you. Then it hands everything back to the agent as a
precise review, so it fixes what you flagged and leaves the rest alone.

THE LOOP
  1. Your agent edits your code.
  2. Run `revu` (no command) and step through every hunk:
     a accept, r reject (and discard), m reject to improve, c comment on a
     line, C overall note. v selects lines, so a/r/c apply to just those lines.
  3. Press w to write:
     - accepted hunks are staged (git add),
     - rejected hunks are reverted (new files go to .revu/trash/),
     - hunks to improve stay in place, unstaged, with your note, so the agent
       revises the code that is there instead of writing it again,
     - your notes become the open review in .revu/feedback.md.
  4. Tell the agent to act on it. In Claude Code: /revu:feedback.
     Any other agent: \"Run `revu feedback` and address the review.\"
     It fixes what you flagged, answers each item (`revu reply <n> ...`) and
     closes the review with `revu feedback --done <id>`.
  5. Run `revu` again to review only the follow-up; press i for its answers.
     Changed your mind about a write? `revu undo`.

BRANCH REVIEWS
  `revu --base main` reviews everything the current branch changes compared to
  main: commits, staged and unstaged changes, new files. The diff starts where
  the branch split off (the merge-base), so what main gained since stays out.
  Accept only approves; reject reverts the hunk and stages the revert as a new
  change to commit. Commits are never rewritten.

SETTINGS
  .revu.toml at the repo root (or ~/.config/revu/config.toml): theme, context,
  ignore (files never shown or changed) and accept (accepted in advance).
  Look: your own .tmTheme files go in ~/.config/revu/themes/; [colors] overrides
  interface colors (background = \"terminal\" keeps yours); icons = \"ascii\" for
  fonts without ✓ ✗ ◐. The font is your terminal's.

FOR AGENTS AND SCRIPTS
  The commands below let an agent list hunks by id, show them, accept or reject
  them, and read the review. `revu guide` prints full instructions to paste into
  AGENTS.md or CLAUDE.md.";

const AFTER_HELP: &str = "Run `revu --help` for how revu works, the keys and examples.";

const AFTER_LONG_HELP: &str = "\
KEYS (press F1 or ? in the reviewer for all of them)
  j k / arrows   move line              ctrl-d ctrl-u  half page
  n N            next / prev hunk       J K / -> <-    next / prev file
  a r            accept / reject hunk   A R            accept / reject file
  m              reject to improve: kept in place, asks for a note    M  the whole file
  + -            more / less context    (file list: A R M U act on the whole directory)
  u              reset to pending       Tab            focus the file list
  ctrl-a ctrl-r  accept / reject the rest of the file (pending hunks without a comment);
                 in the file list: every listed file; in / search: every hunk matching it
  > <            next / prev pending    } {            next / prev comment
  z              undo last decision     alt-Enter      in a comment: save and reject
  v              select lines (a r u c then apply to them only)
  c              comment on line        x              delete comment
  C              overall note           i              the agent's replies
  /              search (file list: filter)  s         side by side
  h              hide decided files     L              reload from disk
  e              edit this line in $EDITOR, then reload
  t              cycle theme
  w              write                  q              quit without writing
  F1 ?           every key              mouse          click to go, wheel to scroll

EXAMPLES
  revu                           review uncommitted changes and new files
  revu -U1                       less context: smaller hunks
  revu --base main               review the whole branch since it left main
  revu --since-review            review only what changed since the last review
  revu --fresh                   drop the saved draft and start over
  revu --watch                   reload by itself while the agent edits
  revu pr 42                     review GitHub pull request #42 locally
  revu --staged                  review what's staged (review-only)
  revu -- HEAD~1                 any git diff arguments (review-only)
  revu list --json               agents: hunks with their ids
  revu reject 3fa2 --file a.rs   agents: revert one hunk and a whole file
  revu feedback                  agents: read the open review
  revu reply 2 \"used logging\"    agents: answer item 2 of the review
  revu undo                      put back what the last write changed
  revu commit                    commit what is staged, message from the review
  revu export                    post the review on the GitHub pull request
  revu export --format html      save the review as one HTML page to share
  revu export --format json      the review as versioned JSON (--schema: its schema)
  revu clean --dry-run           what old backups and reviews would go
  revu status                    pending changes and review state
  revu check                     pre-commit hook: fail on staged changes not accepted
  revu mcp                       serve the agent commands as MCP tools
  revu web                       review in the browser (local server, 127.0.0.1)
  revu history                   every review, and which files changed since
  revu feedback --id 1797002733  read an earlier review

SAFETY
  Before changing anything, revu saves the full diff to .revu/backup-<time>.patch.
  Rejected new files are moved to .revu/trash/, never deleted, and rejected binary
  changes are copied there first. `revu undo` restores the files of the last change. Files that change while you review are left
  alone when you write. Your review in progress is kept as a draft until you
  write it. Review-only modes (--staged, git diff arguments) never touch the
  repository.

More: https://github.com/Zzareb/revu";

#[derive(Parser)]
#[command(
    name = "revu",
    version,
    about = ABOUT,
    long_about = LONG_ABOUT,
    after_help = AFTER_HELP,
    after_long_help = AFTER_LONG_HELP
)]
struct Cli {
    #[command(subcommand)]
    cmd: Option<Cmd>,
    /// Lines of context around changes; fewer lines split edits into more, smaller hunks.
    /// Hunk ids depend on it, so use the same value for `list` and `accept`/`reject`.
    /// Default 3, or `context` in .revu.toml.
    #[arg(short = 'U', long = "unified", global = true, value_name = "N")]
    context: Option<u32>,
    /// Show files that .revu.toml ignores
    #[arg(long, global = true)]
    no_ignore: bool,
    /// Skip untracked files
    #[arg(long, global = true)]
    no_untracked: bool,
    /// Review the whole branch: everything since it split from REF (commits, staged,
    /// unstaged, new files). Accepting changes nothing; rejecting stages a revert.
    #[arg(long, global = true, value_name = "REF")]
    base: Option<String>,
    /// Review only what changed since the last review was written (open or done):
    /// the agent's follow-up, even after a branch review. Accepting changes nothing;
    /// rejecting reverts the hunk in the working tree.
    #[arg(long, global = true, conflicts_with = "base")]
    since_review: bool,
    #[command(flatten)]
    tui: TuiArgs,
}

#[derive(Args)]
struct TuiArgs {
    /// Review staged changes instead of the working tree (review-only)
    #[arg(long)]
    staged: bool,
    /// Color theme, OneHalfDark by default: a name from --list-themes or a .tmTheme file (press t to cycle).
    /// 256 colors unless COLORTERM=truecolor; REVU_COLORS=256|truecolor forces either
    #[arg(long, value_name = "NAME|FILE")]
    theme: Option<String>,
    /// List available themes and exit
    #[arg(long)]
    list_themes: bool,
    /// Ignore and delete the saved draft of an unfinished review
    #[arg(long)]
    fresh: bool,
    /// Reload by itself when files change on disk (e.g. the agent is still
    /// working), keeping your decisions; without it, revu offers L to reload
    #[arg(long)]
    watch: bool,
    /// Extra arguments for `git diff`, after `--` (e.g. `revu -- HEAD~1`). Implies review-only.
    #[arg(last = true)]
    git_args: Vec<String>,
}

#[derive(Args)]
struct Sel {
    /// Hunk ids from `revu list` (unique prefixes of 4+ characters work)
    ids: Vec<String>,
    /// Select every hunk of this file (path relative to the repo root); repeatable
    #[arg(long = "file", value_name = "PATH")]
    files: Vec<String>,
    /// Select every hunk
    #[arg(long)]
    all: bool,
    /// Machine-readable output
    #[arg(long)]
    json: bool,
}

impl Sel {
    fn selection(&self) -> Selection {
        Selection { ids: self.ids.clone(), files: self.files.clone(), all: self.all }
    }
}

#[derive(Subcommand)]
enum Cmd {
    /// List unstaged hunks with their ids
    ///
    /// Each hunk gets a short id that stays valid while other hunks are accepted
    /// or rejected. Pass the same -U to `list` and to `accept`/`reject`.
    /// With --base, lists every hunk on the branch since it split from REF.
    #[command(after_long_help = "Examples:\n  revu list\n  revu list --json --diff\n  revu list --base main")]
    List {
        /// Machine-readable output
        #[arg(long)]
        json: bool,
        /// Include each hunk's diff
        #[arg(long)]
        diff: bool,
    },
    /// Print the diff of hunks
    ///
    /// Select hunks by id, by file (--file), or all of them (--all).
    #[command(
        after_long_help = "Examples:\n  revu show 3fa2 9c01\n  revu show --file src/main.rs\n  revu show --all --json"
    )]
    Show(Sel),
    /// Stage hunks (git add, hunk by hunk)
    ///
    /// Accepted hunks are staged so the next `revu` only shows what is left.
    /// With --base, accepting only approves the hunk: nothing changes.
    #[command(after_long_help = "Examples:\n  revu accept 3fa2\n  revu accept --file README.md\n  revu accept --all")]
    Accept(Sel),
    /// Revert hunks in the working tree (new files are moved to .revu/trash/)
    ///
    /// This is reject and discard. To reject a change but keep it for the agent
    /// to improve, press m in the reviewer (`revu` or `revu web`).
    ///
    /// The full diff is saved to .revu/backup-<time>.patch first. With --base,
    /// the hunk is reverted in the working tree and the index, so the revert is
    /// staged as a new change to commit; revu warns when it can only revert the
    /// working tree because the same lines have uncommitted edits.
    #[command(
        after_long_help = "Examples:\n  revu reject 3fa2\n  revu reject --file scratch.txt\n  revu reject --base main 9c01"
    )]
    Reject(Sel),
    /// Print the open review written by a person, or close it with --done
    ///
    /// This is how the agent reads what you decided in the reviewer: which hunks
    /// were rejected, your line comments and your overall note. After addressing
    /// it, the agent runs `revu feedback --done <id>`. Exit code 3 means no open review;
    /// 4 means --done was refused because the open review is not the one read.
    Feedback {
        /// Mark the open review as addressed. Pass its id (printed by `revu feedback`)
        /// so a newer review written meanwhile is not closed by mistake; without an
        /// id, only a review that `revu feedback` already printed can be closed.
        #[arg(long, value_name = "ID", num_args = 0..=1, default_missing_value = "")]
        done: Option<String>,
        /// Print an earlier review (open, replaced or done) instead of the open one.
        /// Ids come from `revu history`; a unique prefix works.
        #[arg(long, value_name = "ID", conflicts_with_all = ["done", "reopen"])]
        id: Option<String>,
        /// Make an earlier review the open one again (e.g. a done review the agent
        /// should act on once more)
        #[arg(long, value_name = "ID", conflicts_with = "done")]
        reopen: Option<String>,
        /// Machine-readable output (always exits 0; see "status")
        #[arg(long)]
        json: bool,
    },
    /// Review a GitHub pull request: fetch it, switch to it, open the reviewer
    ///
    /// Fetches the PR with plain git (no gh needed), switches to a local branch
    /// `pr-<N>` at its head, and runs `revu --base <its base>`. Rejected hunks
    /// are reverted and staged on that branch; `revu export --pr <N>` posts the
    /// review on the PR.
    #[command(after_long_help = "Examples:\n  revu pr 42\n  revu pr 42 --into develop")]
    Pr {
        /// Pull request number
        number: u64,
        /// Base branch to compare with (default: the PR's base, else the remote's default branch)
        #[arg(long, value_name = "BRANCH")]
        into: Option<String>,
    },
    /// Serve revu's agent commands as MCP tools on stdin/stdout
    ///
    /// For agents that speak the Model Context Protocol: status, list_hunks,
    /// show_hunks, accept, reject, annotate, feedback, reply and done, run in the
    /// directory the server starts in.
    #[command(after_long_help = "Claude Code:\n  claude mcp add revu -- revu mcp")]
    Mcp,
    /// Review in the browser: a local web server for this repository
    ///
    /// Listens on 127.0.0.1 and opens the browser with a link that works once.
    /// Every request needs the session token that link hands to the page.
    /// --base works as for the reviewer.
    #[command(after_long_help = "Defaults can be set under [web] in ~/.config/revu/config.toml \
(host, port, allow_remote), never in .revu.toml.\n\nExamples:\n  revu web\n  revu web --base main --port 7420\n  \
revu web --no-open            print the link only (SSH, containers)\n\nA written review can be copied as Markdown or \
opened in a new tab as JSON or HTML (Export JSON / Export HTML, as revu export --format).\n\nPreview (p) opens \
the decisions so far in a new tab, as a page for people (accepted, changes requested, undecided), and writes nothing. \
f or Esc goes back to the files. Hovering a line shows buttons to accept, reject, reset, improve or comment it \
(or the selected lines); b hides them.")]
    Web {
        /// Address to listen on (default 127.0.0.1). Not a loopback address: needs --allow-remote
        #[arg(long)]
        host: Option<String>,
        /// Port to listen on (default: a free one)
        #[arg(long)]
        port: Option<u16>,
        /// Allow a --host reachable from other machines. Traffic is not encrypted
        #[arg(long)]
        allow_remote: bool,
        /// Print the link instead of opening the browser
        #[arg(long)]
        no_open: bool,
        /// Color theme of the code (see --list-themes)
        #[arg(long)]
        theme: Option<String>,
        /// Discard the saved draft instead of resuming it
        #[arg(long)]
        fresh: bool,
    },
    /// Exit 1 if staged changes were not accepted in revu (for a pre-commit hook)
    ///
    /// Each file revu stages on an accept is remembered as it was staged. A staged
    /// file whose content differs (staged with `git add`, or edited and re-added
    /// since) is listed. Files `.revu.toml` ignores are not checked.
    #[command(after_long_help = "Pre-commit hook (.git/hooks/pre-commit):\n  #!/bin/sh\n  exec revu check")]
    Check {
        /// Machine-readable output
        #[arg(long)]
        json: bool,
    },
    /// Explain a hunk to the reviewer: why you made the change
    ///
    /// The note shows above the hunk in the reviewer and in `revu show`, until the
    /// hunk's lines change. An empty text removes it.
    #[command(
        after_long_help = "Examples:\n  revu annotate 3fa2 \"retry on 503: the API rate-limits bursts\"\n  revu annotate 3fa2 \"\""
    )]
    Annotate {
        /// Hunk id (or a unique prefix of 4+ characters), from `revu list`
        id: String,
        /// The note
        #[arg(num_args = 0..)]
        text: Vec<String>,
        /// Machine-readable output
        #[arg(long)]
        json: bool,
    },
    /// Answer one item of the review: what you changed for it, or why you did not
    ///
    /// Items are numbered in `revu feedback` (the overall note, each rejected
    /// change, each comment). The person sees the answers next time they run
    /// `revu`, and in `revu history` / `revu feedback --id`.
    #[command(
        after_long_help = "Examples:\n  revu reply 1 \"renamed to parse_header\"\n  revu reply 3 \"kept: the caller needs it, see main.rs:40\""
    )]
    Reply {
        /// Item number, from `revu feedback`
        item: usize,
        /// The answer
        #[arg(required = true, num_args = 1..)]
        text: Vec<String>,
        /// Answer an earlier review instead of the open one
        #[arg(long, value_name = "ID")]
        id: Option<String>,
        /// Machine-readable output
        #[arg(long)]
        json: bool,
    },
    /// Undo the last accept, reject or write: put its files back as they were
    ///
    /// Restores the working tree and the index of every file revu changed. It
    /// refuses when one of them was edited since, unless --force (the current
    /// content is then copied to .revu/trash/ first). Run it again to undo the
    /// change before.
    #[command(after_long_help = "Examples:\n  revu undo\n  revu undo --list\n  revu undo --force")]
    Undo {
        /// List the changes that can be undone
        #[arg(long)]
        list: bool,
        /// Undo even if files were edited since (their current content goes to .revu/trash/)
        #[arg(long)]
        force: bool,
        /// Machine-readable output
        #[arg(long)]
        json: bool,
    },
    /// Commit what is staged, with a message built from the last review
    ///
    /// The message says what was accepted and rejected, lists the rejected
    /// changes and the reviewer's note. After a branch review, this commits the
    /// staged reverts.
    #[command(after_long_help = "Examples:\n  revu commit\n  revu commit --edit\n  revu commit --dry-run")]
    Commit {
        /// Open the message in your editor first
        #[arg(long)]
        edit: bool,
        /// Print the message, commit nothing
        #[arg(long)]
        dry_run: bool,
    },
    /// Post the last review on its GitHub pull request, or save it as JSON or HTML
    ///
    /// By default (--format github) the overall note becomes the review's body
    /// and every line comment an inline comment (rejected hunks are flagged).
    /// Comments land on the lines of the pull request's diff, so export a branch
    /// review of committed work: `revu --base main`, write, commit, push, then
    /// `revu export`.
    ///
    /// The repository comes from the GitHub remote. revu posts with the `gh` CLI
    /// when it is installed and signed in, else with curl and a token from
    /// GH_TOKEN or GITHUB_TOKEN. With neither, it saves the request in
    /// .revu/github-review.json and prints the command to post it.
    ///
    /// --format json prints the review as a versioned JSON document for scripts
    /// and agents (`revu export --schema` prints its JSON Schema). --format html
    /// writes one self-contained page (no outside resources, light and dark) to
    /// share or attach: to .revu/review-<id>.html, or to --output / stdout when
    /// piped. Both take any review from `revu history` with --id.
    #[command(after_long_help = "Examples:\n  revu export\n  revu export --pr 12\n  revu export --dry-run\n  \
                                 revu export --format json > review.json\n  revu export --format html\n  \
                                 revu export --format html --id 1797002733 -o review.html\n  revu export --schema")]
    Export {
        /// Pull request number (default: the open one for the current branch)
        #[arg(long, value_name = "N")]
        pr: Option<u64>,
        /// Print the request body, post nothing
        #[arg(long)]
        dry_run: bool,
        /// github posts on the pull request; json and html save the review
        #[arg(long, value_enum, default_value_t = ExportFormat::Github)]
        format: ExportFormat,
        /// The review to export (json and html; default: the latest)
        #[arg(long, value_name = "ID")]
        id: Option<String>,
        /// Write to this file instead (json and html; `-` for stdout)
        #[arg(short, long, value_name = "FILE")]
        output: Option<PathBuf>,
        /// Print the JSON Schema of --format json
        #[arg(long, conflicts_with_all = ["pr", "dry_run", "format", "id", "output"])]
        schema: bool,
    },
    /// Delete old backups, trash and undo data, and old reviews
    ///
    /// Keeps the newest reviews and the open one. Nothing in git history is
    /// touched; only files under .revu/ and revu's own refs.
    #[command(after_long_help = "Examples:\n  revu clean --dry-run\n  revu clean --keep 5 --days 7")]
    Clean {
        /// Reviews to keep (newest first)
        #[arg(long, default_value_t = 20)]
        keep: usize,
        /// Keep backups, trash and undo data younger than this many days
        #[arg(long, default_value_t = 30)]
        days: u64,
        /// List what would be deleted, delete nothing
        #[arg(long)]
        dry_run: bool,
    },
    /// List every review written in this repo, and which files changed since each
    ///
    /// Each review keeps the modification time and MD5 of the files it covered,
    /// so this shows which of them changed since. Read one with `revu feedback --id ID`.
    #[command(
        after_long_help = "Examples:\n  revu history\n  revu feedback --id 1797002733\n  revu feedback --reopen 1797002733"
    )]
    History {
        /// Machine-readable output
        #[arg(long)]
        json: bool,
    },
    /// Summary of unstaged changes and the review state (none, open, stale, done)
    ///
    /// A review is stale when the code changed after it was written.
    Status {
        /// Machine-readable output
        #[arg(long)]
        json: bool,
    },
    /// Print instructions for coding agents (paste into AGENTS.md or CLAUDE.md)
    Guide,
}

#[derive(Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
enum ExportFormat {
    Github,
    Json,
    Html,
}

impl Cmd {
    fn name(&self) -> &'static str {
        match self {
            Cmd::List { .. } => "list",
            Cmd::Show(_) => "show",
            Cmd::Accept(_) => "accept",
            Cmd::Reject(_) => "reject",
            Cmd::Feedback { .. } => "feedback",
            Cmd::Status { .. } => "status",
            Cmd::History { .. } => "history",
            Cmd::Reply { .. } => "reply",
            Cmd::Annotate { .. } => "annotate",
            Cmd::Check { .. } => "check",
            Cmd::Pr { .. } => "pr",
            Cmd::Mcp => "mcp",
            Cmd::Web { .. } => "web",
            Cmd::Undo { .. } => "undo",
            Cmd::Commit { .. } => "commit",
            Cmd::Export { .. } => "export",
            Cmd::Clean { .. } => "clean",
            Cmd::Guide => "guide",
        }
    }
}

/// Run `$VISUAL` or `$EDITOR` (vi by default) on `path` at `line`, and wait for it.
fn open_editor(root: &std::path::Path, path: &str, line: u32) -> Result<()> {
    let editor = ["VISUAL", "EDITOR"]
        .iter()
        .find_map(|k| std::env::var(k).ok().filter(|v| !v.trim().is_empty()))
        .unwrap_or_else(|| "vi".into());
    let mut parts = editor.split_whitespace();
    let program = parts.next().unwrap_or("vi");
    let status = std::process::Command::new(program)
        .args(parts)
        .arg(format!("+{line}"))
        .arg(path)
        .current_dir(root)
        .status()
        .with_context(|| format!("running {program} (set $EDITOR)"))?;
    if !status.success() {
        bail!("{program} exited with {status}");
    }
    Ok(())
}

fn main() {
    let code = match run() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("revu: {e:#}");
            1
        }
    };
    std::process::exit(code);
}

fn run() -> Result<i32> {
    let cli = Cli::parse();
    let t = &cli.tui;
    if let Some(cmd) = &cli.cmd {
        let tui_only = [
            (t.staged, "--staged"),
            (t.theme.is_some(), "--theme"),
            (t.list_themes, "--list-themes"),
            (t.fresh, "--fresh"),
            (t.watch, "--watch"),
            (!t.git_args.is_empty(), "`-- <git args>`"),
        ];
        if let Some((_, flag)) = tui_only.iter().find(|(set, _)| *set) {
            bail!("{flag} only applies to the interactive reviewer, not to `revu {}`", cmd.name());
        }
    }
    if cli.tui.list_themes {
        Highlighter::theme_names().iter().for_each(|n| println!("{n}"));
        return Ok(0);
    }
    if let Some(Cmd::Mcp) = cli.cmd {
        revu::mcp::serve()?;
        return Ok(0);
    }
    if let Some(Cmd::Guide) = cli.cmd {
        print!("{}", cli::GUIDE);
        return Ok(0);
    }
    let root = diff::repo_root()?;
    let conflicts = diff::unmerged(&root)?;
    if !conflicts.is_empty()
        && !matches!(cli.cmd, Some(Cmd::Feedback { .. } | Cmd::Status { .. } | Cmd::History { .. } | Cmd::Reply { .. }))
    {
        bail!(
            "{} file(s) have unresolved merge conflicts: {}. Resolve them (or `git merge --abort`) before reviewing.",
            conflicts.len(),
            conflicts.join(", ")
        );
    }
    let base = if cli.since_review
        && cli.cmd.as_ref().is_none_or(|c| {
            !matches!(
                c,
                Cmd::Feedback { .. }
                    | Cmd::History { .. }
                    | Cmd::Reply { .. }
                    | Cmd::Undo { .. }
                    | Cmd::Commit { .. }
                    | Cmd::Export { .. }
                    | Cmd::Clean { .. }
            )
        }) {
        let Some(st) = state::load(&root)? else {
            bail!("--since-review: no review has been written yet. Run `revu` and press w first.");
        };
        Some(Base::since_review(&root, &st.id, &st.fingerprint, state::fingerprint(&root)?)?)
    } else {
        cli.base.as_deref().map(|b| Base::resolve(&root, b)).transpose()?
    };
    // The snapshots compared by --since-review already hold untracked files.
    let untracked = !cli.no_untracked && !cli.since_review;
    let ctx = revu::ops::Ctx::new(root.clone(), base.clone(), cli.context, untracked, cli.no_ignore)?;
    let (config, context) = (&ctx.config, ctx.context);
    let keep = |files: Vec<diff::FileDiff>| ctx.keep(files);
    let load = || ctx.files();

    match &cli.cmd {
        None => tui(&cli, root, base, config, context, &keep),
        Some(Cmd::List { json, diff }) => Ok(cli::list(&load()?, *json, *diff, &revu::notes::load(&root))),
        Some(Cmd::Show(s)) => Ok(cli::show(&load()?, &s.selection(), s.json, &revu::notes::load(&root))),
        Some(Cmd::Accept(s)) => cli::decide(&root, load()?, &s.selection(), Decision::Accept, s.json, base.clone()),
        Some(Cmd::Reject(s)) => cli::decide(&root, load()?, &s.selection(), Decision::Reject, s.json, base.clone()),
        Some(Cmd::Feedback { json, id: Some(id), .. }) => cli::show_review(&root, id, *json),
        Some(Cmd::Feedback { json, reopen: Some(id), .. }) => cli::reopen(&root, id, *json),
        Some(Cmd::Feedback { json, done: Some(id), .. }) => {
            cli::done(&root, Some(id.as_str()).filter(|s| !s.is_empty()), *json)
        }
        Some(Cmd::Feedback { json, .. }) => cli::feedback(&root, *json),
        Some(Cmd::History { json }) => cli::history(&root, *json),
        Some(Cmd::Undo { list, force, json }) => cli::undo(&root, *list, *force, *json),
        Some(Cmd::Commit { edit, dry_run }) => housekeeping::commit(&root, *edit, *dry_run),
        Some(Cmd::Export { schema: true, .. }) => {
            print!("{}", revu::export::SCHEMA);
            Ok(0)
        }
        Some(Cmd::Export { format: ExportFormat::Github, pr, dry_run, id, output, .. }) => {
            if id.is_some() || output.is_some() {
                bail!("--id and --output apply to --format json and html; github export posts the latest review");
            }
            println!("{}", housekeeping::export_github(&root, *pr, *dry_run)?);
            Ok(0)
        }
        Some(Cmd::Export { format, pr, dry_run, id, output, .. }) => {
            if pr.is_some() || *dry_run {
                bail!("--pr and --dry-run apply to --format github");
            }
            let doc = revu::export::document(&root, id.as_deref())?;
            let (text, ext) = match format {
                ExportFormat::Json => (revu::export::json(&doc), "json"),
                _ => (revu::export::html(&doc), "html"),
            };
            let path = match output {
                Some(p) if p.as_os_str() == "-" => None,
                Some(p) => Some(p.clone()),
                // A page printed on a terminal is of no use: save it.
                None if ext == "html" && std::io::stdout().is_terminal() => {
                    Some(state::ensure_dir(&root)?.join(format!("review-{}.html", doc.id)))
                }
                None => None,
            };
            match path {
                Some(p) => {
                    std::fs::write(&p, text).with_context(|| format!("writing {}", p.display()))?;
                    eprintln!("revu: review {} exported to {}", doc.id, p.display());
                }
                None => print!("{text}"),
            }
            Ok(0)
        }
        Some(Cmd::Clean { keep, days, dry_run }) => {
            let c = housekeeping::clean(&root, *keep, *days, *dry_run)?;
            let verb = if *dry_run { "would delete" } else { "deleted" };
            for p in &c.removed {
                println!("  {}", p.strip_prefix(&root).unwrap_or(p).display());
            }
            println!("revu: {verb} {} item(s), {} KB.", c.removed.len(), c.bytes / 1024);
            Ok(0)
        }
        Some(Cmd::Pr { number, into }) => {
            let co = revu::housekeeping::checkout_pr(&root, *number, into.as_deref())?;
            eprintln!("revu: pull request #{number} is on branch {}, reviewed against {}", co.branch, co.base);
            let status = std::process::Command::new(std::env::current_exe()?)
                .current_dir(&root)
                .args(["--base", &co.base])
                .status()?;
            if status.success() {
                eprintln!("revu: post the review on the pull request with `revu export --pr {number}`");
            }
            Ok(status.code().unwrap_or(1))
        }
        Some(Cmd::Check { json }) => {
            let missing: Vec<String> =
                revu::approved::unreviewed(&root)?.into_iter().filter(|p| !config.ignored(p)).collect();
            if *json {
                println!("{}", serde_json::json!({ "ok": missing.is_empty(), "unreviewed": missing }));
            } else if missing.is_empty() {
                println!("revu: every staged change was reviewed.");
            } else {
                eprintln!("revu: staged but not reviewed in revu:");
                missing.iter().for_each(|p| eprintln!("  {p}"));
                eprintln!(
                    "Unstage them (`git restore --staged <file>`), review them with `revu` and accept them, \
                     or commit with --no-verify."
                );
            }
            Ok(if missing.is_empty() { 0 } else { 1 })
        }
        Some(Cmd::Annotate { id, text, json }) => cli::annotate(&root, &load()?, id, &text.join(" "), *json),
        Some(Cmd::Reply { item, text, id, json }) => cli::reply(&root, *item, &text.join(" "), id.as_deref(), *json),
        Some(Cmd::Status { json }) => cli::status(&root, &load()?, *json, base.as_ref(), &conflicts),
        Some(c @ Cmd::Web { .. }) => web(ctx, c),
        Some(Cmd::Guide | Cmd::Mcp) => unreachable!(),
    }
}

#[cfg(feature = "web")]
fn web(ctx: revu::ops::Ctx, cmd: &Cmd) -> Result<i32> {
    let Cmd::Web { host, port, allow_remote, no_open, theme, fresh } = cmd else { unreachable!() };
    let w = ctx.config.web.clone();
    let opts = revu::web::Options {
        host: host.clone().or(w.host),
        port: port.or(w.port),
        allow_remote: *allow_remote || w.allow_remote,
        open: !no_open,
        fresh: *fresh,
        theme: theme.clone(),
    };
    revu::web::serve(ctx, opts)
}

#[cfg(not(feature = "web"))]
fn web(_ctx: revu::ops::Ctx, _cmd: &Cmd) -> Result<i32> {
    bail!("this revu was built without the web UI (cargo feature `web`)")
}

fn tui(
    cli: &Cli,
    root: PathBuf,
    base: Option<Base>,
    config: &Config,
    context: u32,
    keep: &dyn Fn(Vec<diff::FileDiff>) -> Vec<diff::FileDiff>,
) -> Result<i32> {
    let mut git_args = cli.tui.git_args.clone();
    if cli.tui.staged {
        git_args.insert(0, "--staged".into());
    }
    if base.is_some() && !git_args.is_empty() {
        bail!("--base and --since-review cannot be combined with --staged or git diff arguments");
    }
    let can_apply = git_args.is_empty();
    if let Some(b) = &base {
        git_args = b.diff_args();
    }
    let untracked = can_apply && !cli.no_untracked && !cli.since_review;
    let load_files = |root: &std::path::Path| -> Result<Vec<diff::FileDiff>> {
        Ok(keep(diff::load(root, &git_args, untracked, context)?))
    };
    let files = load_files(&root)?;
    if files.is_empty() {
        match &base {
            Some(b) => println!("revu: no changes on {} since {}.", b.branch, b.name),
            None => println!("revu: no changes to review."),
        }
        return Ok(0);
    }
    if !std::io::stdout().is_terminal() {
        bail!("the reviewer needs an interactive terminal (agents: see `revu guide`)");
    }
    let hl = Highlighter::new(cli.tui.theme.as_deref().or(config.theme.as_deref()).unwrap_or("OneHalfDark"))?;
    let scope = revu::ops::draft_scope(base.as_ref(), &cli.tui.git_args, context, !cli.no_untracked, cli.tui.staged);
    // One interactive review per repository: `revu web` and a second TUI wait their turn.
    let _lock = revu::ops::Lock::take(&root, "revu")?;
    let mut ids = cli::hunk_ids(&files);
    let mut review = Review::new(files);
    review.base = base;
    review.stamp(&root);
    // --since-review compares two snapshots taken at start: reloading would need a new one.
    let can_reload = !cli.since_review;
    // Files .revu.toml accepts in advance (lock files, generated code).
    let pre: Vec<usize> = (0..review.files.len()).filter(|&i| config.auto_accepted(&review.files[i].path)).collect();
    pre.iter().for_each(|&i| review.decide_file(i, Decision::Accept));
    let mut restored = None;
    if cli.tui.fresh {
        draft::discard(&root);
    } else if let Some(d) = draft::load(&root).filter(|d| d.scope == scope) {
        restored = Some((draft::restore(&mut review, &ids, &d), d.saved));
    }
    let branch = review.base.is_some();
    let mut app = App::new(root, review, can_apply, hl);
    app.notes = revu::notes::by_hunk(&app.root, &ids);
    app.colors = config.colors;
    app.icons = config.icons;
    if let Ok((Some(st), live @ (Live::Open | Live::Stale))) = state::live(&app.root) {
        let changed = match st.changed_files(&app.root) {
            Some(c) if !c.is_empty() => format!(", {} file(s) changed since", c.len()),
            _ => String::new(),
        };
        app.open_review = Some(format!("{} review from {}{changed}", live.as_str(), state::ago(st.created)));
    }
    if let Ok(Some(st)) = state::load(&app.root) {
        if !st.replies.is_empty() {
            let items =
                st.items.iter().enumerate().map(|(i, t)| (t.clone(), st.replies.get(&(i + 1)).cloned())).collect();
            app.message = Some(format!(
                "The agent replied to {} of {} item(s) of the last review: press i to read.",
                st.replies.len(),
                st.items.len()
            ));
            app.replies = Some((st.id.clone(), items));
        }
    }
    if let Some((r, saved)) = restored {
        let dropped = if r.dropped > 0 { format!(", {} no longer match the code", r.dropped) } else { String::new() };
        let replies = app.message.take().map(|m| format!(" {m}")).unwrap_or_default();
        app.message = Some(format!(
            "Resumed your draft from {}: {} decision(s), {} comment(s){dropped}. (revu --fresh starts over){replies}",
            state::ago(saved),
            r.decisions,
            r.comments
        ));
    }
    if !pre.is_empty() && app.message.is_none() {
        app.message = Some(format!("{} file(s) accepted in advance by {} (u to undo).", pre.len(), revu::config::FILE));
    }
    if app.message.is_none() {
        app.message = config.notice.clone();
    }
    let mut last_draft = draft::capture(&app.review, &ids, &scope);

    app.snippets = config.snippets.clone();
    let mut terminal = ratatui::init();
    // ratatui's panic hook leaves raw mode; also stop mouse reports and bracketed paste,
    // or the shell fills with escape codes after a crash.
    let ratatui_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = execute!(std::io::stdout(), DisableMouseCapture, DisableBracketedPaste);
        ratatui_hook(info);
    }));
    // Pasted text arrives as one event, so a pasted line break can't submit a comment.
    let _ = execute!(std::io::stdout(), EnableBracketedPaste);
    if config.mouse {
        let _ = execute!(std::io::stdout(), EnableMouseCapture);
    }
    // --watch: when the agent's edits stop, ring once.
    let mut quiet_since: Option<std::time::Instant> = None;
    let status = |root: &std::path::Path| diff::git_bytes(root, &["status", "--porcelain", "-z"]).unwrap_or_default();
    let mut last_status = status(&app.root);
    let mut last_check = std::time::Instant::now();
    let result = (|| -> Result<Exit> {
        loop {
            terminal.draw(|f| ui::render(f, &mut app))?;
            let mut reload = false;
            if event::poll(std::time::Duration::from_millis(500))? {
                match event::read()? {
                    Event::Key(k) if k.kind == KeyEventKind::Press => match app.handle_key(k) {
                        Some(Exit::Reload) => reload = true,
                        Some(Exit::Edit(path, line)) => {
                            let _ = execute!(std::io::stdout(), DisableMouseCapture);
                            ratatui::restore();
                            let res = open_editor(&app.root, &path, line);
                            terminal = ratatui::init();
                            let _ = execute!(std::io::stdout(), EnableBracketedPaste);
                            if config.mouse {
                                let _ = execute!(std::io::stdout(), EnableMouseCapture);
                            }
                            terminal.clear()?;
                            match res {
                                Err(e) => app.message = Some(format!("Editor: {e:#}")),
                                // Show the edit: reload unless the review cannot be.
                                Ok(()) => reload = can_reload,
                            }
                        }
                        Some(exit) => return Ok(exit),
                        None => {}
                    },
                    Event::Paste(text) => app.paste(&text),
                    Event::Mouse(m) => app.mouse(m),
                    _ => {}
                }
            } else if can_reload && !app.stale && last_check.elapsed() >= std::time::Duration::from_secs(2) {
                // Watch the files: a reviewed file edited, or files added or removed.
                last_check = std::time::Instant::now();
                let now = status(&app.root);
                if now != last_status || !stamp::changed_paths(&app.root, &app.review.stamps).is_empty() {
                    last_status = now;
                    app.stale = true;
                    if cli.tui.watch {
                        reload = true;
                        quiet_since = Some(std::time::Instant::now());
                    } else {
                        app.message = Some("Files changed on disk. Press L to reload; your decisions are kept.".into());
                    }
                } else if quiet_since.is_some_and(|t| t.elapsed() >= std::time::Duration::from_secs(8)) {
                    // Nothing changed for a while after the agent's edits: it is probably done.
                    quiet_since = None;
                    use std::io::Write;
                    let mut out = std::io::stdout();
                    let _ = write!(out, "\x07\x1b]9;revu: the agent stopped editing\x07");
                    let _ = out.flush();
                    app.message = Some("No changes for 8 s: the agent seems done.".into());
                }
            }
            if reload {
                if !can_reload {
                    app.message =
                        Some("--since-review compares snapshots taken at start: quit and run it again.".into());
                } else {
                    let files = load_files(&app.root)?;
                    if files.is_empty() {
                        app.message = Some("Nothing left to review on disk; press q to quit.".into());
                    } else {
                        let kept = draft::capture(&app.review, &ids, &scope);
                        let new_ids = cli::hunk_ids(&files);
                        let mut fresh = Review::new(files);
                        fresh.base = app.review.base.clone();
                        fresh.stamp(&app.root);
                        fresh.note = app.review.note.clone();
                        let r = kept.map(|d| draft::restore(&mut fresh, &new_ids, &d)).unwrap_or_default();
                        ids = new_ids;
                        app.replace_review(fresh);
                        app.notes = revu::notes::by_hunk(&app.root, &ids);
                        last_status = status(&app.root);
                        let dropped = if r.dropped > 0 {
                            format!(
                                "; {} decision(s) or comment(s) were on code that changed and were dropped",
                                r.dropped
                            )
                        } else {
                            String::new()
                        };
                        app.message = Some(format!("Reloaded: {} file(s){dropped}.", app.review.files.len()));
                    }
                }
            }
            // Keep the review in progress on disk, so quitting or a crash does not lose it.
            let now = draft::capture(&app.review, &ids, &scope);
            // A draft that cannot be saved must not end the review: warn and retry
            // on the next change.
            if now != last_draft {
                match draft::save(&app.root, now.as_ref()) {
                    Ok(()) => last_draft = now,
                    Err(e) => {
                        app.message = Some(format!("Could not save the draft ({e:#}); your review is kept in memory."))
                    }
                }
            }
        }
    })();
    let _ = execute!(std::io::stdout(), DisableBracketedPaste, DisableMouseCapture);
    ratatui::restore();

    match result? {
        Exit::Quit => {
            if app.review.dirty() {
                println!("revu: quit without writing. Your draft is kept: run revu to resume it, or revu --fresh to start over.");
            } else {
                println!("revu: quit without writing.");
            }
            Ok(0)
        }
        Exit::Reload | Exit::Edit(..) => unreachable!("handled in the loop"),
        Exit::Write => {
            let out = apply::write(&app.root, &app.review, can_apply)?;
            // Keep the decisions that could not be applied, so the next `revu` offers them again.
            let _ = draft::save(&app.root, draft::capture_failed(&app.review, &ids, &scope, &out.failed).as_ref());
            let rel = |p: &std::path::Path| p.strip_prefix(&app.root).unwrap_or(p).display().to_string();
            if branch {
                println!(
                    "revu: reverted {} hunk(s); the reverts are staged as a new change, commit them.",
                    out.reverted
                );
            } else if can_apply {
                println!("revu: staged {} hunk(s), reverted {}.", out.staged, out.reverted);
            }
            if let Some(b) = &out.backup {
                println!("  original diff saved: {}", rel(b));
            }
            if out.undo.is_some() {
                println!("  changed your mind? revu undo");
            }
            println!("  feedback: {}", rel(&out.feedback));
            for p in &out.unstaged {
                eprintln!("  warning: {}", apply::unstaged_note(p));
            }
            for e in &out.errors {
                eprintln!("  error: {e}");
            }
            if !out.failed.is_empty() {
                eprintln!("  the decisions on those files are kept as a draft: run revu to review them again.");
            }
            if out.staged > 0 || (branch && out.reverted > 0) {
                println!("  commit it with a message from this review: revu commit");
            }
            println!("\nNext: in Claude Code run /revu:feedback; with any other agent, ask it to run `revu feedback`.");
            Ok(if out.errors.is_empty() { 0 } else { 1 })
        }
    }
}
