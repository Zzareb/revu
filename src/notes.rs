//! Notes the agent leaves on its own hunks (`revu annotate <id> "why"`), shown
//! to the reviewer above each hunk. Keyed by hunk id, so a note follows its hunk
//! and simply stops showing once the hunk's lines change.

use crate::state;
use anyhow::{Context, Result};
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};

fn path(root: &Path) -> PathBuf {
    state::dir(root).join("notes.json")
}

/// Every note, by hunk id.
pub fn load(root: &Path) -> BTreeMap<String, String> {
    fs::read_to_string(path(root)).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

/// Set the note of hunk `id`; an empty `text` removes it. Notes of hunks that no
/// longer exist (not in `live`) are dropped at the same time.
pub fn set(root: &Path, id: &str, text: &str, live: &[Vec<String>]) -> Result<()> {
    let dir = state::ensure_dir(root)?;
    let current: std::collections::HashSet<&str> = live.iter().flatten().map(String::as_str).collect();
    let mut all = load(root);
    all.retain(|k, _| current.contains(k.as_str()));
    let text = text.trim();
    if text.is_empty() {
        all.remove(id);
    } else {
        all.insert(id.to_string(), text.to_string());
    }
    let tmp = dir.join("notes.json.tmp");
    fs::write(&tmp, serde_json::to_string_pretty(&all)? + "\n").context("writing .revu/notes.json")?;
    fs::rename(tmp, path(root))?;
    Ok(())
}

/// Notes by (file, hunk) for the hunks in `ids`.
pub fn by_hunk(root: &Path, ids: &[Vec<String>]) -> HashMap<(usize, usize), String> {
    let all = load(root);
    let mut out = HashMap::new();
    for (f, hs) in ids.iter().enumerate() {
        for (h, id) in hs.iter().enumerate() {
            if let Some(n) = all.get(id) {
                out.insert((f, h), n.clone());
            }
        }
    }
    out
}
