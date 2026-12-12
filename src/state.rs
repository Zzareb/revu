//! Review lifecycle: every written review is kept in `.revu/history/`, the
//! latest is copied to `.revu/feedback.md`, and `.revu/state.json` records
//! whether it is still open and what the working tree looked like when it
//! was written, so later changes mark it stale.

use crate::diff::{git, git_out};
use crate::stamp::{self, Stamp};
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
    /// Of the rejected hunks, those left in place for the agent to improve.
    #[serde(default)]
    pub improve: usize,
    /// The base branch for branch reviews (`revu --base <name>`).
    #[serde(default)]
    pub base: Option<String>,
    /// Modification time and MD5 of every reviewed file right after the review
    /// was written, to tell which files changed since.
    #[serde(default)]
    pub files: Vec<Stamp>,
    /// Set once `revu feedback` printed this review (to the agent), so
    /// `revu feedback --done` cannot close a review nobody has read.
    #[serde(default)]
    pub read: bool,
    /// Titles of the numbered items of the review (overall note, rejected
    /// changes, comments), in order: item `n` is `items[n - 1]`.
    #[serde(default)]
    pub items: Vec<String>,
    /// The overall note and the line comments, kept apart from the markdown
    /// for `revu export`.
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub comments: Vec<LineComment>,
    /// The agent's answers, by item number (`revu reply <n> <text>`).
    #[serde(default)]
    pub replies: std::collections::BTreeMap<usize, String>,
}

/// A comment on lines of a file, as a code host wants it: the side of the
/// diff (`LEFT` old, `RIGHT` new) and line numbers on that side.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LineComment {
    pub path: String,
    pub side: String,
    pub line: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_line: Option<u32>,
    pub body: String,
}

/// What a written review says, besides its markdown.
#[derive(Clone, Debug, Default)]
pub struct Details {
    pub items: Vec<String>,
    /// Rejected hunks left in place to improve.
    pub improve: usize,
    pub note: String,
    pub comments: Vec<LineComment>,
}

impl ReviewState {
    /// Reviewed files whose content changed since the review was written.
    /// `None` for reviews written before revu kept per-file stamps.
    pub fn changed_files(&self, root: &Path) -> Option<Vec<String>> {
        if self.files.is_empty() {
            return None;
        }
        Some(stamp::changed_paths(root, &self.files))
    }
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

/// Ids revu makes: a time in milliseconds, maybe with `-n`. Anything else in `.revu/`
/// was not written by revu and is not used to build paths or ref names.
pub fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 40 && id.chars().all(|c| c.is_ascii_digit() || c == '-')
}

/// A path relative to the repository root that stays inside it.
pub fn safe_path(path: &str) -> bool {
    let p = Path::new(path);
    !path.is_empty() && p.components().all(|c| matches!(c, std::path::Component::Normal(_)))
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
    // A temp index of its own: the web watcher, the agent's commands and a submit
    // can compute this at the same time, and git locks the index while adding.
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = d.join(format!("fingerprint-{}-{n}.index", std::process::id()));
    struct Gone<'a>(&'a Path);
    impl Drop for Gone<'_> {
        fn drop(&mut self) {
            let _ = fs::remove_file(self.0);
            let _ = fs::remove_file(self.0.with_extension("index.lock"));
        }
    }
    let _gone = Gone(&tmp);
    let real = git_out(root, &["rev-parse", "--git-path", "index"])?;
    let real = root.join(real.trim());
    // Starting from the real index lets git reuse its cached file stats.
    if real.exists() {
        fs::copy(&real, &tmp)?;
        // Keep the index's own mtime: git trusts a cached file stat only when the file
        // is older than the index, and a fresh mtime here would hide an edit made in
        // the same second as the last `git add` (same size: "racy git").
        if let Ok(t) = fs::metadata(&real).and_then(|m| m.modified()) {
            let _ = fs::File::options().write(true).open(&tmp).and_then(|f| f.set_modified(t));
        }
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
    run(&["write-tree"])
}

/// Keep a review's snapshot from `git gc`: an unreferenced tree is pruned
/// after a couple of weeks, and `--since-review` needs it. The ref
/// `refs/revu/<id>` points at a commit of that tree; normal pushes skip it.
/// Best effort: a failure only means the snapshot may be collected later.
pub fn pin_snapshot(root: &Path, id: &str, tree: &str) {
    pin(root, &format!("refs/revu/{id}"), tree, &format!("revu review {id}"));
}

/// Point `refname` at a commit of `tree`, so git keeps the tree. Best effort.
pub fn pin(root: &Path, refname: &str, tree: &str, message: &str) {
    let commit = git(root)
        .args(["commit-tree", tree, "-m", message])
        .env("GIT_AUTHOR_NAME", "revu")
        .env("GIT_AUTHOR_EMAIL", "revu@localhost")
        .env("GIT_COMMITTER_NAME", "revu")
        .env("GIT_COMMITTER_EMAIL", "revu@localhost")
        .output();
    if let Some(out) = commit.ok().filter(|o| o.status.success()) {
        let c = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let _ = git_out(root, &["update-ref", refname, &c]);
    }
}

fn state_path(root: &Path) -> PathBuf {
    dir(root).join("state.json")
}

pub fn history_path(root: &Path, id: &str) -> PathBuf {
    dir(root).join("history").join(format!("{id}.md"))
}

/// The review's metadata next to its markdown: `.revu/history/<id>.json`.
fn meta_path(root: &Path, id: &str) -> PathBuf {
    dir(root).join("history").join(format!("{id}.json"))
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

fn write_atomic(path: &Path, st: &ReviewState) -> Result<()> {
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, serde_json::to_string_pretty(st)? + "\n")?;
    fs::rename(tmp, path)?;
    Ok(())
}

/// Save as the current review, and in its history entry.
fn save(root: &Path, st: &ReviewState) -> Result<()> {
    write_atomic(&meta_path(root, &st.id), st)?;
    write_atomic(&state_path(root), st)
}

/// The latest review and its live status.
pub fn live(root: &Path) -> Result<(Option<ReviewState>, Live)> {
    let Some(st) = load(root)? else { return Ok((None, Live::None)) };
    let l = match st.status {
        Status::Done => Live::Done,
        // The per-file stamps are cheap (no file is read unless its mtime
        // moved): a reviewed file that changed settles it without the full
        // working-tree snapshot, which hashes every file.
        Status::Open if st.changed_files(root).is_some_and(|c| !c.is_empty()) => Live::Stale,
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
    files: Vec<Stamp>,
    details: Details,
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
        improve: details.improve,
        base: base.map(str::to_string),
        files,
        read: false,
        items: details.items,
        note: details.note,
        comments: details.comments,
        replies: Default::default(),
    };
    pin_snapshot(root, &st.id, &st.fingerprint);
    save(root, &st)?;
    Ok(st)
}

/// Record the agent's answer to item `n` of review `st` (replacing an earlier one).
pub fn reply(root: &Path, st: &ReviewState, n: usize, text: &str) -> Result<ReviewState> {
    if st.items.is_empty() {
        bail!("review {} has no numbered items to answer", st.id);
    }
    if n == 0 || n > st.items.len() {
        bail!("review {} has items 1 to {}; there is no item {n}", st.id, st.items.len());
    }
    let mut st = st.clone();
    st.replies.insert(n, text.trim().to_string());
    // The current review is in state.json too; others only in history.
    if load(root)?.is_some_and(|c| c.id == st.id) {
        save(root, &st)?;
    } else {
        write_atomic(&meta_path(root, &st.id), &st)?;
    }
    Ok(st)
}

/// Markdown listing every item with the agent's answer, if any.
pub fn replies_markdown(st: &ReviewState) -> String {
    if st.replies.is_empty() {
        return String::new();
    }
    let mut s = String::from("\n## Agent replies\n\n");
    for (i, title) in st.items.iter().enumerate() {
        let answer = st.replies.get(&(i + 1)).map_or("_no reply yet_", String::as_str);
        s.push_str(&format!("{}. {title}: {answer}\n", i + 1));
    }
    s
}

/// Note that the open review was printed by `revu feedback`.
pub fn mark_read(root: &Path, st: &ReviewState) -> Result<()> {
    if st.read || st.status != Status::Open {
        return Ok(());
    }
    let mut st = st.clone();
    st.read = true;
    save(root, &st)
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

/// How a review in the history stands now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Standing {
    /// The current review (see `Live`).
    Current(Live),
    /// Was open when a newer review was written over it.
    Replaced,
    Done,
}

impl Standing {
    pub fn as_str(self) -> &'static str {
        match self {
            Standing::Current(l) => l.as_str(),
            Standing::Replaced => "replaced",
            Standing::Done => "done",
        }
    }
}

/// Every review written in this repo, newest first, with how it stands now.
pub fn history(root: &Path) -> Result<Vec<(ReviewState, Standing)>> {
    let (current, live) = live(root)?;
    let mut out = Vec::new();
    let Ok(entries) = fs::read_dir(dir(root).join("history")) else { return Ok(out) };
    for e in entries {
        let p = e?.path();
        if p.extension().and_then(|x| x.to_str()) != Some("md") {
            continue;
        }
        let id = p.file_stem().and_then(|x| x.to_str()).unwrap_or_default().to_string();
        let st = match &current {
            Some(c) if c.id == id => c.clone(),
            _ => match fs::read_to_string(meta_path(root, &id)) {
                Ok(s) => {
                    serde_json::from_str(&s).with_context(|| format!("reading {}", meta_path(root, &id).display()))?
                }
                // Written before revu kept metadata per review: only the markdown is known.
                Err(_) => ReviewState {
                    version: 1,
                    created: id.split('-').next().and_then(|t| t.parse().ok()).unwrap_or(0),
                    id: id.clone(),
                    status: Status::Done,
                    done_at: None,
                    fingerprint: String::new(),
                    applied: false,
                    accepted: 0,
                    rejected: 0,
                    pending: 0,
                    improve: 0,
                    base: None,
                    files: Vec::new(),
                    read: false,
                    items: Vec::new(),
                    note: String::new(),
                    comments: Vec::new(),
                    replies: Default::default(),
                },
            },
        };
        let standing = match (&current, st.status) {
            (Some(c), _) if c.id == st.id => Standing::Current(live),
            (_, Status::Open) => Standing::Replaced,
            (_, Status::Done) => Standing::Done,
        };
        out.push((st, standing));
    }
    out.sort_by(|a, b| b.0.created.cmp(&a.0.created).then_with(|| b.0.id.cmp(&a.0.id)));
    Ok(out)
}

/// Find a review by id (or unique prefix).
pub fn find(root: &Path, id: &str) -> Result<ReviewState> {
    let all = history(root)?;
    let m: Vec<_> = all.iter().filter(|(st, _)| st.id.starts_with(id)).collect();
    match m.as_slice() {
        [] => bail!("no review with id {id:?} (see `revu history`)"),
        [(st, _)] => Ok(st.clone()),
        _ if m.iter().any(|(st, _)| st.id == id) => Ok(m.iter().find(|(st, _)| st.id == id).unwrap().0.clone()),
        _ => bail!("review id {id:?} is ambiguous"),
    }
}

/// Make an earlier review the open one again, e.g. to have the agent act on it
/// once more. Any other open review stays in history.
pub fn reopen(root: &Path, id: &str) -> Result<ReviewState> {
    let mut st = find(root, id)?;
    st.status = Status::Open;
    st.done_at = None;
    st.read = false;
    if st.fingerprint.is_empty() {
        st.fingerprint = fingerprint(root)?;
        pin_snapshot(root, &st.id, &st.fingerprint);
    }
    fs::write(feedback_path(root), markdown(root, &st)?)?;
    save(root, &st)?;
    Ok(st)
}
