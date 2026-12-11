//! Undo what revu last did to the repository. Before changing anything, revu
//! snapshots the working tree and the index as git trees; `revu undo` puts the
//! files it touched back as they were in both, provided nobody edited them since.

use crate::diff::{git, git_out};
use crate::stamp::{self, Stamp};
use crate::state;
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

/// The repository right before revu changed it.
#[derive(Clone, Debug)]
pub struct Snapshot {
    /// Working tree, untracked files included (see `state::fingerprint`).
    pub worktree: String,
    /// The index.
    pub index: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Entry {
    pub id: String,
    /// Unix seconds.
    pub created: u64,
    /// The command that made the change, e.g. `revu reject 3fa2`.
    pub command: String,
    pub worktree: String,
    pub index: String,
    /// Files revu changed (paths relative to the repo root).
    pub paths: Vec<String>,
    /// Those files right after the change, to tell whether they moved since.
    pub after: Vec<Stamp>,
    #[serde(default)]
    pub undone: bool,
}

fn dir(root: &Path) -> PathBuf {
    state::dir(root).join("undo")
}

/// Snapshot the repository before changing it. `None` when the index cannot be
/// written as a tree (unresolved conflicts): the change then cannot be undone.
pub fn snapshot(root: &Path) -> Option<Snapshot> {
    let index = git_out(root, &["write-tree"]).ok()?.trim().to_string();
    let worktree = state::fingerprint(root).ok()?;
    Some(Snapshot { worktree, index })
}

/// Record a change made from `snap` to `paths`.
pub fn record(root: &Path, id: &str, snap: Snapshot, paths: Vec<String>) -> Result<Entry> {
    let d = dir(root);
    fs::create_dir_all(&d)?;
    let command = std::iter::once("revu".to_string()).chain(std::env::args().skip(1)).collect::<Vec<_>>().join(" ");
    let after = stamp::take_all(root, paths.iter().map(String::as_str));
    let e = Entry {
        id: id.to_string(),
        created: state::now(),
        command,
        worktree: snap.worktree,
        index: snap.index,
        paths,
        after,
        undone: false,
    };
    state::pin(root, &format!("refs/revu/undo/{id}-worktree"), &e.worktree, "revu undo: working tree");
    state::pin(root, &format!("refs/revu/undo/{id}-index"), &e.index, "revu undo: index");
    save(root, &e)?;
    Ok(e)
}

fn save(root: &Path, e: &Entry) -> Result<()> {
    let p = dir(root).join(format!("{}.json", e.id));
    let tmp = p.with_extension("json.tmp");
    fs::write(&tmp, serde_json::to_string_pretty(e)? + "\n")?;
    fs::rename(tmp, p)?;
    Ok(())
}

/// Every recorded change, newest first.
pub fn list(root: &Path) -> Result<Vec<Entry>> {
    let mut out = Vec::new();
    let Ok(entries) = fs::read_dir(dir(root)) else { return Ok(out) };
    for e in entries {
        let p = e?.path();
        if p.extension().and_then(|x| x.to_str()) == Some("json") {
            let s = fs::read_to_string(&p)?;
            let e = serde_json::from_str::<Entry>(&s).with_context(|| format!("reading {}", p.display()))?;
            // Only entries revu wrote: the id names refs and files.
            if state::valid_id(&e.id) && p.file_stem().is_some_and(|s| s == e.id.as_str()) {
                out.push(e);
            }
        }
    }
    out.sort_by(|a, b| b.id.cmp(&a.id));
    Ok(out)
}

fn in_tree(root: &Path, tree: &str, path: &str) -> bool {
    git(root).args(["cat-file", "-e", &format!("{tree}:{path}")]).output().is_ok_and(|o| o.status.success())
}

/// What undoing did.
#[derive(Debug)]
pub struct Undone {
    pub entry: Entry,
    /// Files edited after the change that were overwritten anyway (`force`).
    pub forced: Vec<String>,
}

/// Undo the latest change not undone yet. Refuses when one of its files was
/// edited since, unless `force`; the current content then goes to the trash.
pub fn undo(root: &Path, force: bool) -> Result<Undone> {
    let Some(mut e) = list(root)?.into_iter().find(|e| !e.undone) else {
        bail!("nothing to undo: revu has not changed this repository (or everything was undone)");
    };
    if let Some(p) = e.paths.iter().find(|p| !state::safe_path(p)) {
        bail!("{}: refusing to undo, the path {p:?} is outside the repository", e.id);
    }
    let moved = stamp::changed_paths(root, &e.after);
    if !moved.is_empty() && !force {
        bail!(
            "{} changed after `{}`: {}. Undoing would overwrite those edits; run `revu undo --force` to do it anyway \
             (their current content is kept in .revu/trash/).",
            if moved.len() == 1 { "a file" } else { "files" },
            e.command,
            moved.join(", ")
        );
    }
    let trash = state::dir(root).join("trash").join(format!("undo-{}", e.id));
    for path in &e.paths {
        let full = root.join(path);
        // Keep what is there now; it may be the only copy (an edit made since, with --force).
        if moved.contains(path) && fs::symlink_metadata(&full).is_ok() {
            let dst = trash.join(path);
            if let Some(p) = dst.parent() {
                fs::create_dir_all(p)?;
            }
            fs::copy(&full, &dst).with_context(|| format!("keeping a copy of {path}"))?;
        }
        if in_tree(root, &e.index, path) {
            git_out(root, &["--literal-pathspecs", "restore", "--source", &e.index, "--staged", "--", path])?;
        } else {
            git_out(root, &["--literal-pathspecs", "rm", "-q", "--cached", "--ignore-unmatch", "--", path])?;
        }
        if in_tree(root, &e.worktree, path) {
            git_out(root, &["--literal-pathspecs", "restore", "--source", &e.worktree, "--worktree", "--", path])?;
        } else if fs::symlink_metadata(&full).is_ok() {
            fs::remove_file(&full).with_context(|| format!("removing {path}, which did not exist before"))?;
        }
    }
    e.undone = true;
    save(root, &e)?;
    Ok(Undone { entry: e, forced: moved })
}
