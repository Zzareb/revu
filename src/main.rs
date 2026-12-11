use anyhow::{bail, Result};
use clap::{Args, Parser, Subcommand};
use ratatui::crossterm::event::{self, Event, KeyEventKind};
use revu::app::{App, Exit};
use revu::cli::{self, Selection};
use revu::highlight::Highlighter;
use revu::review::{Decision, Review};
use revu::state::{self, Live};
use revu::diff::Base;
use revu::{apply, diff, ui};
use std::io::IsTerminal;
use std::path::PathBuf;

/// Review code changes hunk by hunk: accept, reject, comment. Then write:
/// accepted hunks are staged, rejected ones reverted, and your notes saved to
/// .revu/feedback.md for your coding agent to act on.
///
/// Without a command, opens the interactive reviewer. The commands are for
/// coding agents and scripts; run `revu guide` for agent instructions.
#[derive(Parser)]
#[command(name = "revu", version)]
struct Cli {
    #[command(subcommand)]
    cmd: Option<Cmd>,
    /// Lines of context around changes; fewer lines split edits into more, smaller hunks.
    /// Hunk ids depend on it, so use the same value for `list` and `accept`/`reject`.
    #[arg(short = 'U', long = "unified", default_value_t = 3, global = true)]
    context: u32,
    /// Skip untracked files
    #[arg(long, global = true)]
    no_untracked: bool,
    /// Review the whole branch: everything since it split from REF (commits, staged,
    /// unstaged, new files). Accepting changes nothing; rejecting stages a revert.
    #[arg(long, global = true, value_name = "REF")]
    base: Option<String>,
    #[command(flatten)]
    tui: TuiArgs,
}

#[derive(Args)]
struct TuiArgs {
    /// Review staged changes instead of the working tree (review-only)
    #[arg(long)]
    staged: bool,
    /// Color theme, OneHalfDark by default (see --list-themes; press t to cycle)
    #[arg(long, value_name = "NAME")]
    theme: Option<String>,
    /// List available themes and exit
    #[arg(long)]
    list_themes: bool,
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
    List {
        /// Machine-readable output
        #[arg(long)]
        json: bool,
        /// Include each hunk's diff
        #[arg(long)]
        diff: bool,
    },
    /// Print the diff of hunks
    Show(Sel),
    /// Stage hunks (git add, hunk by hunk)
    Accept(Sel),
    /// Revert hunks in the working tree (new files are moved to .revu/trash/)
    Reject(Sel),
    /// Print the open review written by a person, or close it with --done
    Feedback {
        /// Mark the open review as addressed
        #[arg(long)]
        done: bool,
        /// Machine-readable output (always exits 0; see "status")
        #[arg(long)]
        json: bool,
    },
    /// Summary of unstaged changes and the review state (none, open, stale, done)
    Status {
        /// Machine-readable output
        #[arg(long)]
        json: bool,
    },
    /// Print instructions for coding agents (paste into AGENTS.md or CLAUDE.md)
    Guide,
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
            Cmd::Guide => "guide",
        }
    }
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
    if let Some(Cmd::Guide) = cli.cmd {
        print!("{}", cli::GUIDE);
        return Ok(0);
    }
    let root = diff::repo_root()?;
    let base = cli.base.as_deref().map(|b| Base::resolve(&root, b)).transpose()?;
    let base_args = base.as_ref().map(Base::diff_args).unwrap_or_default();
    let load = || diff::load(&root, &base_args, !cli.no_untracked, cli.context);

    match &cli.cmd {
        None => tui(&cli, root, base),
        Some(Cmd::List { json, diff }) => Ok(cli::list(&load()?, *json, *diff)),
        Some(Cmd::Show(s)) => Ok(cli::show(&load()?, &s.selection(), s.json)),
        Some(Cmd::Accept(s)) => cli::decide(&root, load()?, &s.selection(), Decision::Accept, s.json, base.clone()),
        Some(Cmd::Reject(s)) => cli::decide(&root, load()?, &s.selection(), Decision::Reject, s.json, base.clone()),
        Some(Cmd::Feedback { done, json }) => cli::feedback(&root, *done, *json),
        Some(Cmd::Status { json }) => cli::status(&root, &load()?, *json, base.as_ref()),
        Some(Cmd::Guide) => unreachable!(),
    }
}

fn tui(cli: &Cli, root: PathBuf, base: Option<Base>) -> Result<i32> {
    let mut git_args = cli.tui.git_args.clone();
    if cli.tui.staged {
        git_args.insert(0, "--staged".into());
    }
    if base.is_some() && !git_args.is_empty() {
        bail!("--base cannot be combined with --staged or git diff arguments");
    }
    let can_apply = git_args.is_empty();
    if let Some(b) = &base {
        git_args = b.diff_args();
    }
    let files = diff::load(&root, &git_args, can_apply && !cli.no_untracked, cli.context)?;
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
    let hl = Highlighter::new(cli.tui.theme.as_deref().unwrap_or("OneHalfDark"))?;
    let mut review = Review::new(files);
    review.base = base;
    let branch = review.base.is_some();
    let mut app = App::new(root, review, can_apply, hl);
    if let Ok((Some(st), live @ (Live::Open | Live::Stale))) = state::live(&app.root) {
        app.open_review = Some(format!("{} review from {}", live.as_str(), state::ago(st.created)));
    }

    let mut terminal = ratatui::init();
    let result = (|| -> Result<Exit> {
        loop {
            terminal.draw(|f| ui::render(f, &mut app))?;
            if let Event::Key(k) = event::read()? {
                if k.kind == KeyEventKind::Press {
                    if let Some(exit) = app.handle_key(k) {
                        return Ok(exit);
                    }
                }
            }
        }
    })();
    ratatui::restore();

    match result? {
        Exit::Quit => {
            println!("revu: quit without writing.");
            Ok(0)
        }
        Exit::Write => {
            let out = apply::write(&app.root, &app.review, can_apply)?;
            let rel = |p: &std::path::Path| p.strip_prefix(&app.root).unwrap_or(p).display().to_string();
            if branch {
                println!("revu: reverted {} hunk(s); the reverts are staged as a new change, commit them.", out.reverted);
            } else if can_apply {
                println!("revu: staged {} hunk(s), reverted {}.", out.staged, out.reverted);
            }
            if let Some(b) = &out.backup {
                println!("  original diff saved: {}", rel(b));
            }
            println!("  feedback: {}", rel(&out.feedback));
            for p in &out.unstaged {
                eprintln!("  warning: {}", apply::unstaged_note(p));
            }
            for e in &out.errors {
                eprintln!("  error: {e}");
            }
            println!("\nNext: in Claude Code run /revu:feedback; with any other agent, ask it to run `revu feedback`.");
            Ok(if out.errors.is_empty() { 0 } else { 1 })
        }
    }
}
