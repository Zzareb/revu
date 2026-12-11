//! Review lifecycle: every written review is kept in `.revu/history/`, the
//! latest is copied to `.revu/feedback.md`, and `.revu/state.json` records
//! whether it is still open and what the working tree looked like when it
//! was written, so later changes mark it stale.

use crate::diff::{git, git_out};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Open,
    Done,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ReviewState {
    pub version: u32,
    /// Also the history file name: `.revu/history/<id>.md`.
    pub id: String,
    /// Unix seconds.
    pub created: u64,
    pub status: Status,
    pub done_at: Option<u64>,
    /// Git tree id of the working tree (tracked + untracked, ignoring .gitignore'd
    /// files) right after the review was applied. Commits don't change it; edits do.
    pub fingerprint: String,
    /// Whether accepted/rejected hunks were applied to the repo.
    pub applied: bool,
    pub accepted: usize,
    pub rejected: usize,
    pub pending: usize,
    /// The base branch for branch reviews (`revu --base <name>`).
    #[serde(default)]
    pub base: Option<String>,
}

/// The state of the latest review as seen now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Live {
    /// No review was ever written.
    None,
    /// Open and the working tree is unchanged since it was written.
    Open,
    /// Open, but files changed since it was written: line numbers may be off.
    Stale,
    /// Marked done.
    Done,
}

impl Live {
    pub fn as_str(self) -> &'static str {
        match self {
            Live::None => "none",
            Live::Open => "open",
            Live::Stale => "stale",
            Live::Done => "done",
        }
    }
}

pub fn dir(root: &Path) -> PathBuf {
    root.join(".revu")
}

pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

pub fn ago(t: u64) -> String {
    let s = now().saturating_sub(t);
    match s {
        0..=59 => "just now".into(),
        60..=3599 => format!("{}m ago", s / 60),
        3600..=86399 => format!("{}h ago", s / 3600),
        _ => format!("{}d ago", s / 86400),
    }
}

/// Create `.revu/` and keep it out of `git status` without touching .gitignore.
pub fn ensure_dir(root: &Path) -> Result<PathBuf> {
    let d = dir(root);
    fs::create_dir_all(&d).context("creating .revu directory")?;
    if let Ok(p) = git_out(root, &["rev-parse", "--git-path", "info/exclude"]) {
        let path = root.join(p.trim());
        let current = fs::read_to_string(&path).unwrap_or_default();
        if !current.lines().any(|l| l.trim() == ".revu/") {
            if let Some(parent) = path.parent() {
                let _ = fs::create_dir_all(parent);
            }
            let sep = if current.is_empty() || current.ends_with('\n') { "" } else { "\n" };
            let _ = fs::write(&path, format!("{current}{sep}.revu/\n"));
        }
    }
    Ok(d)
}

/// Content id of the working tree: stage everything into a throwaway index
/// and ask git for the tree id. Independent of HEAD, so committing reviewed
/// work does not make a review stale.
pub fn fingerprint(root: &Path) -> Result<String> {
    let d = ensure_dir(root)?;
    let tmp = d.join("fingerprint.index");
    let real = git_out(root, &["rev-parse", "--git-path", "index"])?;
    let real = root.join(real.trim());
    // Starting from the real index lets git reuse its cached file stats.
    if real.exists() {
        fs::copy(&real, &tmp)?;
    } else {
        let _ = fs::remove_file(&tmp);
    }
    let run = |args: &[&str]| -> Result<String> {
        let out = git(root).env("GIT_INDEX_FILE", &tmp).args(args).output()?;
        if !out.status.success() {
            bail!("git {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim());
        }
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    };
    run(&["add", "-A", "--", "."])?;
    // .revu is normally ignored via info/exclude; drop it in case it is not.
    run(&["rm", "-r", "-q", "--cached", "--ignore-unmatch", "--", ".revu"])?;
    let tree = run(&["write-tree"])?;
    let _ = fs::remove_file(&tmp);
    Ok(tree)
}

fn state_path(root: &Path) -> PathBuf {
    dir(root).join("state.json")
}

pub fn history_path(root: &Path, id: &str) -> PathBuf {
    dir(root).join("history").join(format!("{id}.md"))
}

pub fn feedback_path(root: &Path) -> PathBuf {
    dir(root).join("feedback.md")
}

pub fn load(root: &Path) -> Result<Option<ReviewState>> {
    match fs::read_to_string(state_path(root)) {
        Ok(s) => Ok(Some(serde_json::from_str(&s).context("reading .revu/state.json")?)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

fn save(root: &Path, st: &ReviewState) -> Result<()> {
    let tmp = dir(root).join("state.json.tmp");
    fs::write(&tmp, serde_json::to_string_pretty(st)? + "\n")?;
    fs::rename(tmp, state_path(root))?;
    Ok(())
}

/// The latest review and its live status.
pub fn live(root: &Path) -> Result<(Option<ReviewState>, Live)> {
    let Some(st) = load(root)? else { return Ok((None, Live::None)) };
    let l = match st.status {
        Status::Done => Live::Done,
        Status::Open if fingerprint(root)? != st.fingerprint => Live::Stale,
        Status::Open => Live::Open,
    };
    Ok((Some(st), l))
}

/// Store a newly written review: history entry, `feedback.md`, state.
/// Call after the decisions were applied so the fingerprint matches what the agent sees.
pub fn record(
    root: &Path,
    markdown: &str,
    applied: bool,
    counts: (usize, usize, usize),
    base: Option<&str>,
) -> Result<ReviewState> {
    let d = ensure_dir(root)?;
    fs::create_dir_all(d.join("history"))?;
    let created = now();
    let mut id = created.to_string();
    let mut n = 1;
    while history_path(root, &id).exists() {
        id = format!("{created}-{n}");
        n += 1;
    }
    fs::write(history_path(root, &id), markdown)?;
    fs::write(feedback_path(root), markdown)?;
    let st = ReviewState {
        version: 1,
        id,
        created,
        status: Status::Open,
        done_at: None,
        fingerprint: fingerprint(root)?,
        applied,
        accepted: counts.0,
        rejected: counts.1,
        pending: counts.2,
        base: base.map(str::to_string),
    };
    save(root, &st)?;
    Ok(st)
}

/// Close the latest review. Errors if there is no open review.
pub fn mark_done(root: &Path) -> Result<ReviewState> {
    let Some(mut st) = load(root)? else { bail!("no review has been written yet") };
    if st.status == Status::Done {
        bail!("the latest review ({}) is already done", st.id);
    }
    st.status = Status::Done;
    st.done_at = Some(now());
    save(root, &st)?;
    // feedback.md only ever holds an open review; history keeps everything.
    let _ = fs::remove_file(feedback_path(root));
    Ok(st)
}

/// Markdown of the review, from history (feedback.md may have been removed).
pub fn markdown(root: &Path, st: &ReviewState) -> Result<String> {
    fs::read_to_string(history_path(root, &st.id)).context("reading review from .revu/history")
}
