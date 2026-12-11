//! What revu staged on a person's or agent's accept: for each path, the index
//! content right after. `revu check` compares the index with it, so a commit
//! hook can refuse staged changes nobody reviewed.

use crate::diff::{git, git_bytes};
use crate::state;
use anyhow::Result;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

/// The index entry of a deleted file.
const DELETED: &str = "-";

fn path(root: &Path) -> PathBuf {
    state::dir(root).join("approved.json")
}

fn load(root: &Path) -> BTreeMap<String, String> {
    fs::read_to_string(path(root)).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

/// The blob `path` has in the index, or `-` when it is not there.
fn index_blob(root: &Path, file: &str) -> String {
    let out = git(root).args(["rev-parse", "-q", "--verify", &format!(":{file}")]).output();
    match out {
        Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout).trim().to_string(),
        _ => DELETED.to_string(),
    }
}

/// Record the index content of `files` as reviewed.
pub fn record(root: &Path, files: &[String]) -> Result<()> {
    if files.is_empty() {
        return Ok(());
    }
    let dir = state::ensure_dir(root)?;
    let mut all = load(root);
    for f in files {
        all.insert(f.clone(), index_blob(root, f));
    }
    let tmp = dir.join("approved.json.tmp");
    fs::write(&tmp, serde_json::to_string_pretty(&all)? + "\n")?;
    fs::rename(tmp, path(root))?;
    Ok(())
}

/// Staged paths whose index content is not what revu staged on an accept.
pub fn unreviewed(root: &Path) -> Result<Vec<String>> {
    let out =
        git_bytes(root, &["-c", "core.quotepath=false", "diff", "--cached", "--name-only", "--no-renames", "-z"])?;
    let all = load(root);
    Ok(String::from_utf8_lossy(&out)
        .split('\0')
        .filter(|p| !p.is_empty())
        .filter(|p| all.get(*p).is_none_or(|b| *b != index_blob(root, p)))
        .map(str::to_string)
        .collect())
}
