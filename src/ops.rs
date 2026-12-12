//! The shared core of revu's front ends. The CLI, the MCP server and the web
//! server call these functions; each does the work and returns its result as
//! JSON (the `--json` output). The CLI prints that value, or turns it into text.

use crate::apply;
use crate::config::Config;
use crate::diff::{self, Base, FileDiff, LineKind};
use crate::review::{Decision, Review};
use crate::state::{self, Live};
use anyhow::Result;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

pub const EXIT_SELECTION: i32 = 2;
pub const EXIT_NO_REVIEW: i32 = 3;
/// `revu feedback --done` refused: the open review was not read yet, or is
/// not the one named.
pub const EXIT_NOT_READ: i32 = 4;

/// A command's result: its exit code and its JSON value (`{"error": ...}` when it failed).
#[derive(Debug, Clone)]
pub struct Outcome {
    pub code: i32,
    pub value: Value,
}

impl Outcome {
    pub fn ok(value: Value) -> Self {
        Outcome { code: 0, value }
    }
    pub fn err(code: i32, msg: impl Into<String>) -> Self {
        Outcome { code, value: json!({ "error": msg.into() }) }
    }
    /// The error message, when this is an error.
    pub fn error(&self) -> Option<&str> {
        self.value.get("error").and_then(Value::as_str)
    }
}

/// What every command that looks at the changes needs: the repository, the
/// base of a branch review, the settings and how to load the diff.
pub struct Ctx {
    pub root: PathBuf,
    pub base: Option<Base>,
    pub config: Config,
    pub context: u32,
    pub untracked: bool,
    pub no_ignore: bool,
}

impl Ctx {
    /// Settings come from `.revu.toml` as committed in the base of the review
    /// (HEAD, or the merge-base): the changes under review cannot hide themselves.
    pub fn new(
        root: PathBuf,
        base: Option<Base>,
        context: Option<u32>,
        untracked: bool,
        no_ignore: bool,
    ) -> Result<Ctx> {
        let config = Config::load_at(&root, Some(base.as_ref().map_or("HEAD", |b| b.merge_base.as_str())))?;
        let context = context.or(config.context).unwrap_or(3);
        Ok(Ctx { root, base, config, context, untracked, no_ignore })
    }

    /// The repository of the current directory, optionally reviewed against `base`.
    pub fn open(base: Option<&str>) -> Result<Ctx> {
        let root = diff::repo_root()?;
        let base = base.map(|b| Base::resolve(&root, b)).transpose()?;
        Ctx::new(root, base, None, true, false)
    }

    /// Drop the files `.revu.toml` ignores (unless `--no-ignore`).
    pub fn keep(&self, files: Vec<FileDiff>) -> Vec<FileDiff> {
        if self.no_ignore {
            files
        } else {
            files.into_iter().filter(|f| !self.config.ignored(&f.path)).collect()
        }
    }

    /// The changes under review.
    pub fn files(&self) -> Result<Vec<FileDiff>> {
        let args = self.base.as_ref().map(Base::diff_args).unwrap_or_default();
        Ok(self.keep(diff::load(&self.root, &args, self.untracked, self.context)?))
    }

    /// Refuse to work on a repository with unresolved merge conflicts.
    pub fn check_conflicts(&self) -> Result<Vec<String>> {
        let conflicts = diff::unmerged(&self.root)?;
        if !conflicts.is_empty() {
            anyhow::bail!(
                "{} file(s) have unresolved merge conflicts: {}. Resolve them (or `git merge --abort`) before reviewing.",
                conflicts.len(),
                conflicts.join(", ")
            );
        }
        Ok(conflicts)
    }
}

fn fnv1a(parts: &[&[u8]]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for p in parts {
        for b in *p {
            h ^= *b as u64;
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
        h ^= 0xff;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// Stable short ids for every hunk. They hash the file path and the hunk's
/// lines but not its `@@` line numbers, so an id survives other hunks of the
/// same file being accepted or reverted.
pub fn hunk_ids(files: &[FileDiff]) -> Vec<Vec<String>> {
    let mut seen: HashMap<u64, usize> = HashMap::new();
    files
        .iter()
        .map(|f| {
            f.hunks
                .iter()
                .map(|h| {
                    let body = if h.synthetic {
                        format!("{:?}{}", f.kind, h.header)
                    } else {
                        h.raw.split_once('\n').map(|(_, b)| b.to_string()).unwrap_or_default()
                    };
                    let mut x = fnv1a(&[f.path.as_bytes(), body.as_bytes()]);
                    let n = seen.entry(x).or_insert(0);
                    *n += 1;
                    if *n > 1 {
                        x = fnv1a(&[f.path.as_bytes(), body.as_bytes(), n.to_string().as_bytes()]);
                    }
                    format!("{:08x}", (x >> 32) as u32 ^ x as u32)
                })
                .collect()
        })
        .collect()
}

#[derive(Debug, Default, Clone)]
pub struct Selection {
    pub ids: Vec<String>,
    pub files: Vec<String>,
    pub all: bool,
}

/// Resolve a selection to (file, hunk) pairs. Ids may be unique prefixes (min 4 chars).
pub fn resolve(
    files: &[FileDiff],
    ids: &[Vec<String>],
    sel: &Selection,
) -> std::result::Result<Vec<(usize, usize)>, String> {
    let all: Vec<(usize, usize)> =
        ids.iter().enumerate().flat_map(|(f, hs)| (0..hs.len()).map(move |h| (f, h))).collect();
    if sel.all {
        return Ok(all);
    }
    let mut out = Vec::new();
    for raw in &sel.ids {
        let id = raw.trim().to_ascii_lowercase();
        if id.len() < 4 {
            return Err(format!("hunk id {raw:?} is too short (use at least 4 characters)"));
        }
        let m: Vec<_> = all.iter().copied().filter(|&(f, h)| ids[f][h].starts_with(&id)).collect();
        match m.len() {
            0 => return Err(format!("no hunk with id {raw:?} (run `revu list` for current ids)")),
            1 => out.push(m[0]),
            _ => return Err(format!("hunk id {raw:?} is ambiguous; use more characters")),
        }
    }
    for p in &sel.files {
        let p = p.trim_start_matches("./");
        let Some(fi) = files.iter().position(|f| f.path == p) else {
            return Err(format!("no changes in file {p:?} (paths are relative to the repo root)"));
        };
        out.extend((0..files[fi].hunks.len()).map(|h| (fi, h)));
    }
    if out.is_empty() {
        return Err("nothing selected: give hunk ids, --file PATH or --all".into());
    }
    out.sort();
    out.dedup();
    Ok(out)
}

pub fn counts(f: &FileDiff, hi: usize) -> (usize, usize) {
    let h = &f.hunks[hi];
    let add = h.lines.iter().filter(|l| l.kind == LineKind::Add).count();
    let del = h.lines.iter().filter(|l| l.kind == LineKind::Del).count();
    (add, del)
}

/// The agent's notes on hunks, by hunk id (`revu annotate`).
pub type Notes = std::collections::BTreeMap<String, String>;

pub fn hunk_json(f: &FileDiff, hi: usize, id: &str, with_diff: bool, notes: &Notes) -> Value {
    let h = &f.hunks[hi];
    let (add, del) = counts(f, hi);
    let mut v = json!({
        "id": id,
        "file": f.path,
        "kind": f.label(),
        "header": h.header,
        "old_start": h.old_start,
        "old_lines": h.old_len,
        "new_start": h.new_start,
        "new_lines": h.new_len,
        "added": add,
        "removed": del,
        "whole_file": f.whole_file(),
        "note": notes.get(id),
    });
    if with_diff {
        v["diff"] = if h.synthetic { Value::Null } else { Value::String(h.raw.clone()) };
    }
    v
}

pub fn review_json(root: &Path, st: Option<&state::ReviewState>, live: Live, with_markdown: bool) -> Result<Value> {
    let mut v = json!({ "status": live.as_str() });
    if let Some(st) = st {
        v["id"] = json!(st.id);
        v["created"] = json!(st.created);
        v["created_ago"] = json!(state::ago(st.created));
        v["applied"] = json!(st.applied);
        v["accepted"] = json!(st.accepted);
        v["rejected"] = json!(st.rejected);
        v["pending"] = json!(st.pending);
        v["path"] =
            json!(state::history_path(root, &st.id).strip_prefix(root).unwrap_or(Path::new("")).display().to_string());
        if let Some(d) = st.done_at {
            v["done_at"] = json!(d);
        }
        if let Some(b) = &st.base {
            v["base"] = json!(b);
        }
        v["files"] = json!(st.files.iter().map(|f| &f.path).collect::<Vec<_>>());
        v["items"] = json!(st.items);
        v["replies"] = json!(st.replies);
        v["changed_files"] = json!(st.changed_files(root));
        if with_markdown && matches!(live, Live::Open | Live::Stale) {
            v["markdown"] = json!(state::markdown(root, st)?);
        }
    }
    Ok(v)
}

pub fn list(files: &[FileDiff], with_diff: bool, notes: &Notes) -> Value {
    let ids = hunk_ids(files);
    let hunks: Vec<Value> = files
        .iter()
        .enumerate()
        .flat_map(|(fi, f)| (0..f.hunks.len()).map(move |hi| (fi, f, hi)))
        .map(|(fi, f, hi)| hunk_json(f, hi, &ids[fi][hi], with_diff, notes))
        .collect();
    json!({ "files": files.len(), "hunks": hunks })
}

pub fn show(files: &[FileDiff], sel: &Selection, notes: &Notes) -> Outcome {
    let ids = hunk_ids(files);
    match resolve(files, &ids, sel) {
        Ok(picked) => {
            let hunks: Vec<Value> =
                picked.iter().map(|&(f, h)| hunk_json(&files[f], h, &ids[f][h], true, notes)).collect();
            Outcome::ok(json!({ "hunks": hunks }))
        }
        Err(e) => Outcome::err(EXIT_SELECTION, e),
    }
}

/// Accept (stage) or reject (revert) the selected hunks right away. With a
/// base branch, accept only approves and reject stages a revert.
pub fn decide(root: &Path, files: Vec<FileDiff>, sel: &Selection, d: Decision, base: Option<Base>) -> Result<Outcome> {
    let ids = hunk_ids(&files);
    let picked = match resolve(&files, &ids, sel) {
        Ok(p) => p,
        Err(e) => return Ok(Outcome::err(EXIT_SELECTION, e)),
    };
    let mut review = Review::new(files);
    review.base = base;
    for &(f, h) in &picked {
        review.decide(f, h, d);
    }
    // Whole-file changes expand to every hunk of the file; report what actually happens.
    let affected: Vec<(usize, usize)> = review
        .decisions
        .iter()
        .enumerate()
        .flat_map(|(f, ds)| ds.iter().enumerate().filter(|(_, x)| **x == d).map(move |(h, _)| (f, h)))
        .collect::<Vec<_>>();
    let out = apply::apply(root, &review)?;
    // Report only what was applied: a file whose patch failed is left as it was.
    let (done, not_done): (Vec<_>, Vec<_>) =
        affected.into_iter().partition(|&(f, _)| !out.failed.contains(&review.files[f].path));
    let affected: Vec<String> = done.into_iter().map(|(f, h)| ids[f][h].clone()).collect();
    let failed: Vec<String> = not_done.into_iter().map(|(f, h)| ids[f][h].clone()).collect();
    let rel = |p: &Path| p.strip_prefix(root).unwrap_or(p).display().to_string();
    let action = if d == Decision::Accept { "accept" } else { "reject" };
    let value = json!({
        "action": action,
        "base": review.base.as_ref().map(|b| b.name.clone()),
        "hunks": affected,
        "failed": failed,
        "staged": out.staged,
        "reverted": out.reverted,
        "backup": out.backup.as_deref().map(rel),
        "errors": out.errors,
        "unstaged": out.unstaged,
        "undo": out.undo,
    });
    Ok(Outcome { code: if out.errors.is_empty() { 0 } else { 1 }, value })
}

/// The changes revu made that `revu undo` can take back, newest last.
pub fn undo_list(root: &Path) -> Result<Value> {
    let v: Vec<Value> = crate::undo::list(root)?
        .iter()
        .map(
            |e| json!({ "id": e.id, "created": e.created, "command": e.command, "files": e.paths, "undone": e.undone }),
        )
        .collect();
    Ok(json!({ "changes": v }))
}

/// Undo the last change revu made.
pub fn undo(root: &Path, force: bool) -> Outcome {
    match crate::undo::undo(root, force) {
        Ok(u) => Outcome::ok(
            json!({ "undone": u.entry.command, "id": u.entry.id, "files": u.entry.paths, "forced": u.forced }),
        ),
        Err(e) => Outcome::err(1, e.to_string()),
    }
}

/// Close the open review. With `id`, only if it is that review; without,
/// only if `revu feedback` printed it, so a review written while the agent
/// was working on an earlier one is not closed unread.
pub fn done(root: &Path, id: Option<&str>) -> Result<Outcome> {
    let st = match state::load(root)? {
        Some(st) if st.status == state::Status::Open => st,
        Some(st) => {
            return Ok(Outcome::err(EXIT_NO_REVIEW, format!("no open review (the latest, {}, is already done)", st.id)))
        }
        None => return Ok(Outcome::err(EXIT_NO_REVIEW, "no review has been written yet")),
    };
    match id {
        Some(id) if !st.id.starts_with(id.trim()) || id.trim().is_empty() => {
            return Ok(Outcome::err(
                EXIT_NOT_READ,
                format!("review {id} is not the open review: the open one is {}. Read it with `revu feedback`.", st.id),
            ));
        }
        None if !st.read => {
            return Ok(Outcome::err(
                EXIT_NOT_READ,
                format!(
                    "review {} has not been read yet (it may have been written while you worked). \
                     Run `revu feedback`, address it, then `revu feedback --done {}`.",
                    st.id, st.id
                ),
            ));
        }
        _ => {}
    }
    let st = state::mark_done(root)?;
    Ok(Outcome::ok(review_json(root, Some(&st), Live::Done, false)?))
}

/// Leave the agent's note on a hunk (an empty text removes it).
pub fn annotate(root: &Path, files: &[FileDiff], id: &str, text: &str) -> Result<Outcome> {
    let ids = hunk_ids(files);
    let sel = Selection { ids: vec![id.to_string()], ..Default::default() };
    let (f, h) = match resolve(files, &ids, &sel) {
        Ok(p) => p[0],
        Err(e) => return Ok(Outcome::err(EXIT_SELECTION, e)),
    };
    let full = &ids[f][h];
    crate::notes::set(root, full, text, &ids)?;
    let removed = text.trim().is_empty();
    Ok(Outcome::ok(json!({ "hunk": full, "file": files[f].path, "note": (!removed).then(|| text.trim()) })))
}

/// Answer item `n` of the open review (or of review `id`).
pub fn reply(root: &Path, n: usize, text: &str, id: Option<&str>) -> Result<Outcome> {
    let st = match id {
        Some(id) => match state::find(root, id) {
            Ok(st) => st,
            Err(e) => return Ok(Outcome::err(EXIT_SELECTION, e.to_string())),
        },
        None => match state::load(root)? {
            Some(st) if st.status == state::Status::Open => st,
            _ => return Ok(Outcome::err(EXIT_NO_REVIEW, "no open review to reply to (pass --id for an earlier one)")),
        },
    };
    if text.trim().is_empty() {
        return Ok(Outcome::err(EXIT_SELECTION, "the reply is empty"));
    }
    let st = match state::reply(root, &st, n, text) {
        Ok(st) => st,
        Err(e) => return Ok(Outcome::err(EXIT_SELECTION, e.to_string())),
    };
    let left: Vec<usize> = (1..=st.items.len()).filter(|i| !st.replies.contains_key(i)).collect();
    Ok(Outcome::ok(
        json!({ "id": st.id, "item": n, "replied": st.replies.len(), "items": st.items.len(), "unanswered": left }),
    ))
}

/// The open review, marked as read.
pub fn feedback(root: &Path) -> Result<Value> {
    let (st, live) = state::live(root)?;
    let v = review_json(root, st.as_ref(), live, true)?;
    if let (Live::Open | Live::Stale, Some(st)) = (live, &st) {
        state::mark_read(root, st)?;
    }
    Ok(v)
}

/// Any review from the history, with the files changed since.
pub fn show_review(root: &Path, id: &str) -> Result<Outcome> {
    let st = match state::find(root, id) {
        Ok(st) => st,
        Err(e) => return Ok(Outcome::err(EXIT_SELECTION, e.to_string())),
    };
    let mut v = review_json(root, Some(&st), Live::Done, false)?;
    v["status"] = json!(standing(root, &st.id)?);
    v["markdown"] = json!(state::markdown(root, &st)?);
    Ok(Outcome::ok(v))
}

/// Where a past review stands: open, stale or done.
pub fn standing(root: &Path, id: &str) -> Result<&'static str> {
    let s = state::history(root)?.into_iter().find(|(s, _)| s.id == id).map(|(_, s)| s);
    Ok(s.map_or("done", |s| s.as_str()))
}

/// Make an earlier review the open one again.
pub fn reopen(root: &Path, id: &str) -> Result<Outcome> {
    if let Err(e) = state::find(root, id) {
        return Ok(Outcome::err(EXIT_SELECTION, e.to_string()));
    }
    let st = state::reopen(root, id)?;
    let (_, live) = state::live(root)?;
    Ok(Outcome::ok(review_json(root, Some(&st), live, false)?))
}

/// Every review written in this repo, newest first.
pub fn history(root: &Path) -> Result<Value> {
    let reviews: Vec<Value> = state::history(root)?
        .iter()
        .map(|(st, standing)| {
            let mut v = review_json(root, Some(st), Live::Done, false)?;
            v["status"] = json!(standing.as_str());
            Ok(v)
        })
        .collect::<Result<_>>()?;
    Ok(json!({ "reviews": reviews }))
}

/// One-shot overview of pending changes and the review state.
pub fn status(root: &Path, files: &[FileDiff], base: Option<&Base>, conflicts: &[String]) -> Result<Value> {
    let hunks: usize = files.iter().map(|f| f.hunks.len()).sum();
    let (st, live) = state::live(root)?;
    Ok(json!({
        "changes": {
            "files": files.len(),
            "hunks": hunks,
            "base": base.map(|b| b.name.clone()),
            "merge_base": base.map(|b| b.merge_base.clone()),
            "conflicts": conflicts,
        },
        "review": review_json(root, st.as_ref(), live, false)?,
    }))
}
