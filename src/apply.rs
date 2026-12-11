//! Turning review decisions into git changes and a feedback file.

use crate::diff::{git_out, git_stdin, FileDiff, FileKind};
use crate::feedback;
use crate::review::{Decision, Review};
use crate::state::{self, ReviewState};
use anyhow::{Context, Result};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Default)]
pub struct Outcome {
    pub staged: usize,
    pub reverted: usize,
    pub feedback: PathBuf,
    pub backup: Option<PathBuf>,
    pub review: Option<ReviewState>,
    pub errors: Vec<String>,
}

/// Stage accepted hunks and revert rejected ones. The full original diff is
/// saved to `.revu/backup-<time>.patch` first, and rejected untracked files
/// are moved to `.revu/trash/<time>/` rather than deleted.
pub fn apply(root: &Path, review: &Review) -> Result<Outcome> {
    let dir = state::ensure_dir(root)?;
    let ts = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis();
    let mut out = Outcome::default();
    if !review.decisions.iter().flatten().any(|d| *d != Decision::Pending) {
        return Ok(out);
    }
    let full: String = review
        .files
        .iter()
        .filter(|f| f.kind != FileKind::Untracked)
        .map(|f| f.patch(&(0..f.hunks.len()).filter(|&i| !f.hunks[i].synthetic).collect::<Vec<_>>()))
        .collect();
    if !full.is_empty() {
        let p = dir.join(format!("backup-{ts}.patch"));
        fs::write(&p, full)?;
        out.backup = Some(p);
    }
    for (i, f) in review.files.iter().enumerate() {
        if let Err(e) = apply_file(root, &dir, ts, f, &review.decisions[i], &mut out) {
            out.errors.push(format!("{}: {e:#}", f.path));
        }
    }
    Ok(out)
}

/// Finish an interactive review: apply it (unless review-only) and record
/// the feedback as the new open review.
pub fn write(root: &Path, review: &Review, apply_changes: bool) -> Result<Outcome> {
    let mut out = if apply_changes { apply(root, review)? } else { Outcome::default() };
    let md = feedback::render(review, apply_changes);
    out.review = Some(state::record(root, &md, apply_changes, review.counts())?);
    out.feedback = state::feedback_path(root);
    Ok(out)
}

fn apply_file(root: &Path, dir: &Path, ts: u128, f: &FileDiff, ds: &[Decision], out: &mut Outcome) -> Result<()> {
    let accepted: Vec<usize> = (0..ds.len()).filter(|&i| ds[i] == Decision::Accept).collect();
    let rejected: Vec<usize> = (0..ds.len()).filter(|&i| ds[i] == Decision::Reject).collect();
    let path = f.path.as_str();

    match f.kind {
        FileKind::Untracked => {
            if !accepted.is_empty() {
                git_out(root, &["add", "--", path])?;
                out.staged += 1;
            } else if !rejected.is_empty() {
                let trash = dir.join("trash").join(ts.to_string()).join(path);
                if let Some(parent) = trash.parent() {
                    fs::create_dir_all(parent)?;
                }
                fs::copy(root.join(path), &trash).context("backing up file to .revu/trash")?;
                fs::remove_file(root.join(path))?;
                out.reverted += 1;
            }
        }
        FileKind::Binary | FileKind::ModeOnly => {
            if !accepted.is_empty() {
                git_out(root, &["add", "--", path])?;
                out.staged += 1;
            } else if !rejected.is_empty() {
                git_out(root, &["checkout", "--", path])?;
                out.reverted += 1;
            }
        }
        FileKind::Modified | FileKind::Added | FileKind::Deleted => {
            // Stage first: it only touches the index, so the working tree still
            // matches the diff when the rejected hunks are reversed.
            if !accepted.is_empty() {
                git_stdin(root, &["apply", "--cached", "--whitespace=nowarn", "-"], &f.patch(&accepted))?;
                out.staged += accepted.len();
            }
            if !rejected.is_empty() {
                git_stdin(root, &["apply", "-R", "--whitespace=nowarn", "-"], &f.patch(&rejected))?;
                out.reverted += rejected.len();
            }
        }
    }
    Ok(())
}
