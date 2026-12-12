//! The review in progress, saved after every change so quitting (or a crash)
//! does not lose it. Decisions and comments are keyed by hunk id, so they are
//! restored onto the same hunks next time even if other hunks came and went.

use crate::review::{Decision, Review};
use crate::state;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Draft {
    /// What was being reviewed (base, git arguments, context lines). A draft
    /// is only restored into the same kind of review.
    pub scope: String,
    pub saved: u64,
    pub decisions: HashMap<String, String>,
    pub comments: Vec<DraftComment>,
    pub note: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftComment {
    pub hunk: String,
    /// Line within the hunk; `None` for a comment on the whole hunk.
    pub line: Option<usize>,
    /// First line of a comment on several lines (`line` is the last).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start: Option<usize>,
    pub text: String,
}

/// One character per line: `a` accepted, `r` rejected, `.` pending.
fn encode_lines(ds: &[Decision]) -> String {
    ds.iter()
        .map(|d| match d {
            Decision::Accept => 'a',
            Decision::Reject => 'r',
            _ => '.',
        })
        .collect()
}

fn decode_lines(s: &str) -> Vec<Decision> {
    s.chars()
        .map(|c| match c {
            'a' => Decision::Accept,
            'r' => Decision::Reject,
            _ => Decision::Pending,
        })
        .collect()
}

pub fn path(root: &Path) -> PathBuf {
    state::dir(root).join("draft.json")
}

/// The draft for `review` as it stands, or `None` when nothing was decided.
pub fn capture(review: &Review, ids: &[Vec<String>], scope: &str) -> Option<Draft> {
    if !review.dirty() {
        return None;
    }
    let mut d = Draft { scope: scope.to_string(), note: review.note.clone(), ..Default::default() };
    add_decisions(&mut d, review, ids, |_| true);
    for (&(f, h, line), text) in &review.comments {
        let start = review.ranges.get(&(f, h, line)).copied();
        d.comments.push(DraftComment { hunk: ids[f][h].clone(), line, start, text: text.clone() });
    }
    Some(d)
}

/// The decisions on `paths` only, e.g. those that could not be applied when
/// the review was written, so the next `revu` offers them again. Comments and
/// the note already went out with the written review.
pub fn capture_failed(review: &Review, ids: &[Vec<String>], scope: &str, paths: &[String]) -> Option<Draft> {
    let mut d = Draft { scope: scope.to_string(), ..Default::default() };
    add_decisions(&mut d, review, ids, |f| paths.contains(&review.files[f].path));
    (!d.decisions.is_empty()).then_some(d)
}

fn add_decisions(d: &mut Draft, review: &Review, ids: &[Vec<String>], keep: impl Fn(usize) -> bool) {
    for (f, ds) in review.decisions.iter().enumerate().filter(|(f, _)| keep(*f)) {
        for (h, x) in ds.iter().enumerate() {
            let v = match x {
                Decision::Accept => "accept".to_string(),
                Decision::Reject => "reject".to_string(),
                Decision::Improve => "improve".to_string(),
                Decision::Mixed => format!("lines:{}", encode_lines(&review.line_decisions(f, h))),
                Decision::Pending => continue,
            };
            d.decisions.insert(ids[f][h].clone(), v);
        }
    }
}

/// Save (or remove, when there is nothing to keep) the draft. Returns what was saved.
pub fn save(root: &Path, draft: Option<&Draft>) -> Result<()> {
    match draft {
        Some(d) => {
            state::ensure_dir(root)?;
            let mut d = d.clone();
            d.saved = state::now();
            let tmp = path(root).with_extension("json.tmp");
            fs::write(&tmp, serde_json::to_string_pretty(&d)? + "\n")?;
            fs::rename(tmp, path(root))?;
        }
        None => discard(root),
    }
    Ok(())
}

pub fn discard(root: &Path) {
    let _ = fs::remove_file(path(root));
}

pub fn load(root: &Path) -> Option<Draft> {
    serde_json::from_str(&fs::read_to_string(path(root)).ok()?).ok()
}

/// What restoring a draft did.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Restored {
    pub decisions: usize,
    pub comments: usize,
    /// Decisions and comments whose hunk is gone (the code changed since).
    pub dropped: usize,
}

/// Put the draft's decisions and comments back on the hunks that still exist.
pub fn restore(review: &mut Review, ids: &[Vec<String>], d: &Draft) -> Restored {
    let at: HashMap<&str, (usize, usize)> = ids
        .iter()
        .enumerate()
        .flat_map(|(f, hs)| hs.iter().enumerate().map(move |(h, id)| (id.as_str(), (f, h))))
        .collect();
    let mut r = Restored::default();
    for (id, v) in &d.decisions {
        let Some(&(f, h)) = at.get(id.as_str()) else {
            r.dropped += 1;
            continue;
        };
        if let Some(lines) = v.strip_prefix("lines:") {
            let ds = decode_lines(lines);
            if ds.len() != review.files[f].hunks[h].lines.len() {
                r.dropped += 1;
                continue;
            }
            review.set_lines(f, h, ds);
        } else {
            review.decisions[f][h] = match v.as_str() {
                "reject" => Decision::Reject,
                "improve" => Decision::Improve,
                _ => Decision::Accept,
            };
        }
        r.decisions += 1;
    }
    for c in &d.comments {
        match at.get(c.hunk.as_str()) {
            Some(&(f, h)) if c.line.is_none_or(|l| l < review.files[f].hunks[h].lines.len()) => {
                review.comments.insert((f, h, c.line), c.text.clone());
                if let Some(start) = c.start.filter(|s| c.line.is_some_and(|l| *s < l)) {
                    review.ranges.insert((f, h, c.line), start);
                }
                r.comments += 1;
            }
            _ => r.dropped += 1,
        }
    }
    if review.note.is_empty() {
        review.note = d.note.clone();
    }
    r
}
