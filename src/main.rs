use anyhow::{bail, Result};
use clap::Parser;
use ratatui::crossterm::event::{self, Event, KeyEventKind};
use revu::app::{App, Exit};
use revu::highlight::Highlighter;
use revu::review::Review;
use revu::{apply, diff, ui};
use std::io::IsTerminal;

/// Review code changes hunk by hunk: accept, reject, comment. Then write:
/// accepted hunks are staged, rejected ones reverted, and your notes saved to
/// .revu/feedback.md for your coding agent to act on.
#[derive(Parser)]
#[command(name = "revu", version)]
struct Cli {
    /// Review staged changes instead of the working tree (review-only)
    #[arg(long)]
    staged: bool,
    /// Skip untracked files
    #[arg(long)]
    no_untracked: bool,
    /// Lines of context around changes; lower values split edits into more, smaller hunks
    #[arg(short = 'U', long = "unified", default_value_t = 3)]
    context: u32,
    /// Color theme (see --list-themes; press t to cycle)
    #[arg(long, default_value = "OneHalfDark")]
    theme: String,
    /// List available themes and exit
    #[arg(long)]
    list_themes: bool,
    /// Extra arguments for `git diff`, after `--` (e.g. `revu -- HEAD~1`). Implies review-only.
    #[arg(last = true)]
    git_args: Vec<String>,
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    if cli.list_themes {
        Highlighter::theme_names().iter().for_each(|n| println!("{n}"));
        return Ok(());
    }
    let root = diff::repo_root()?;
    let mut git_args = cli.git_args.clone();
    if cli.staged {
        git_args.insert(0, "--staged".into());
    }
    let can_apply = git_args.is_empty();
    let files = diff::load(&root, &git_args, can_apply && !cli.no_untracked, cli.context)?;
    if files.is_empty() {
        println!("revu: no changes to review.");
        return Ok(());
    }
    if !std::io::stdout().is_terminal() {
        bail!("revu needs an interactive terminal");
    }
    let hl = Highlighter::new(&cli.theme)?;
    let mut app = App::new(root, Review::new(files), can_apply, hl);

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
        Exit::Quit => println!("revu: quit without writing."),
        Exit::Write => {
            let out = apply::write(&app.root, &app.review, can_apply)?;
            let rel = |p: &std::path::Path| p.strip_prefix(&app.root).unwrap_or(p).display().to_string();
            if can_apply {
                println!("revu: staged {} hunk(s), reverted {}.", out.staged, out.reverted);
            }
            if let Some(b) = &out.backup {
                println!("  original diff saved: {}", rel(b));
            }
            println!("  feedback: {}", rel(&out.feedback));
            for e in &out.errors {
                eprintln!("  error: {e}");
            }
            println!("\nNext: in Claude Code run /revu:feedback");
            if !out.errors.is_empty() {
                std::process::exit(1);
            }
        }
    }
    Ok(())
}
