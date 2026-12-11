//! Turning review decisions into git changes and a feedback file.

use crate::diff::{git, git_out, git_stdin, Base, FileDiff, FileKind};
use crate::feedback;
use crate::review::{Decision, Review};
use crate::stamp;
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
    /// Files whose decisions could not be applied (their hunks are unchanged).
    pub failed: Vec<String>,
    /// Branch review: files reverted in the working tree whose revert could not
    /// also be staged (the index holds other edits to those lines).
    pub unstaged: Vec<String>,
}

/// Stage accepted hunks and revert rejected ones. The full original diff is
/// saved to `.revu/backup-<time>.patch` first, and rejected untracked files
/// are moved to `.revu/trash/<time>/` rather than deleted.
///
/// In a branch review (`review.base`), accepted hunks are left alone and
/// rejected ones are reverted in both the working tree and the index, so the
/// revert is staged as a new change on top of the branch.
pub fn apply(root: &Path, review: &Review) -> Result<Outcome> {
    let dir = state::ensure_dir(root)?;
    let ts = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis();
    let mut out = Outcome::default();
    if !review.decisions.iter().flatten().any(|d| *d != Decision::Pending) {
        return Ok(out);
    }
    let full: Vec<u8> = review
        .files
        .iter()
        .filter(|f| f.kind != FileKind::Untracked)
        .flat_map(|f| f.patch(&(0..f.hunks.len()).filter(|&i| !f.hunks[i].synthetic).collect::<Vec<_>>()))
        .collect();
    if !full.is_empty() {
        let p = dir.join(format!("backup-{ts}.patch"));
        fs::write(&p, full)?;
        out.backup = Some(p);
    }
    // Files edited while the review was open (e.g. by the agent): the hunks the
    // person saw are not the file's content any more, so leave them alone.
    let moved = stamp::changed_paths(root, &review.stamps);
    for (i, f) in review.files.iter().enumerate() {
        if moved.contains(&f.path) && review.decisions[i].iter().any(|d| *d != Decision::Pending) {
            out.errors.push(format!(
                "{}: changed after the review was loaded; its decisions were not applied (run revu again)",
                f.path
            ));
            out.failed.push(f.path.clone());
            continue;
        }
        if let Err(e) = apply_file(root, &dir, ts, f, &review.decisions[i], review.base.as_ref(), &mut out) {
            out.errors.push(format!("{}: {e:#}", f.path));
            out.failed.push(f.path.clone());
        }
    }
    Ok(out)
}

/// Finish an interactive review: apply it (unless review-only) and record
/// the feedback as the new open review.
pub fn write(root: &Path, review: &Review, apply_changes: bool) -> Result<Outcome> {
    let mut out = if apply_changes { apply(root, review)? } else { Outcome::default() };
    let mut md = feedback::render(review, apply_changes);
    if !out.failed.is_empty() {
        md.push_str(&feedback::not_applied(&out.failed));
    }
    let base = review.base.as_ref().map(|b| b.name.as_str());
    let stamps = stamp::take_all(root, review.files.iter().map(|f| f.path.as_str()));
    out.review = Some(state::record(root, &md, apply_changes, review.counts(), base, stamps)?);
    out.feedback = state::feedback_path(root);
    Ok(out)
}

/// Warning for a branch-review revert that is in the working tree only.
pub fn unstaged_note(path: &str) -> String {
    format!(
        "{path}: reverted in the working tree but not staged, because it has other uncommitted edits \
         in those lines; check `git diff -- {path}` and stage the revert with `git add -p -- {path}`"
    )
}

fn trash_path(dir: &Path, ts: u128, path: &str) -> Result<PathBuf> {
    let dst = dir.join("trash").join(ts.to_string()).join(path);
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)?;
    }
    Ok(dst)
}

/// Move a file to `.revu/trash/<ts>/` instead of deleting it. Symlinks
/// (broken ones included) are moved as links, not followed.
fn trash(root: &Path, dir: &Path, ts: u128, path: &str) -> Result<()> {
    let src = root.join(path);
    let Ok(meta) = fs::symlink_metadata(&src) else { return Ok(()) };
    let dst = trash_path(dir, ts, path)?;
    if fs::rename(&src, &dst).is_err() {
        if meta.file_type().is_symlink() {
            #[cfg(unix)]
            std::os::unix::fs::symlink(fs::read_link(&src)?, &dst).context("backing up link to .revu/trash")?;
        } else {
            fs::copy(&src, &dst).context("backing up file to .revu/trash")?;
        }
        fs::remove_file(&src)?;
    }
    Ok(())
}

/// Copy a file's current content to `.revu/trash/<ts>/` before git overwrites
/// it. Binary changes are not in the backup patch, so this is their backup.
fn keep_copy(root: &Path, dir: &Path, ts: u128, path: &str) -> Result<()> {
    let src = root.join(path);
    if !fs::symlink_metadata(&src).map(|m| m.is_file()).unwrap_or(false) {
        return Ok(());
    }
    fs::copy(&src, trash_path(dir, ts, path)?).context("backing up file to .revu/trash")?;
    Ok(())
}

/// Branch review: undo rejected hunks relative to the merge-base, in the
/// working tree and (where it holds the same content) the index.
fn revert_to_base(
    root: &Path,
    dir: &Path,
    ts: u128,
    f: &FileDiff,
    rejected: &[usize],
    b: &Base,
    out: &mut Outcome,
) -> Result<()> {
    let path = f.path.as_str();
    match f.kind {
        FileKind::Untracked => {
            trash(root, dir, ts, path)?;
            out.reverted += 1;
        }
        FileKind::Binary | FileKind::ModeOnly => {
            let spec = format!("{}:{path}", b.merge_base);
            let in_base = git(root).args(["cat-file", "-e", &spec]).output()?.status.success();
            let since = b.since_review.is_some();
            if in_base {
                keep_copy(root, dir, ts, path)?;
                if since {
                    // Since the last review: the working tree only, like the agent left it.
                    git_out(root, &["restore", "--source", &b.merge_base, "--worktree", "--", path])?;
                } else {
                    git_out(root, &["checkout", &b.merge_base, "--", path])?;
                }
            } else {
                trash(root, dir, ts, path)?;
                if !since {
                    git_out(root, &["rm", "-q", "--cached", "--ignore-unmatch", "--", path])?;
                }
            }
            out.reverted += 1;
        }
        // A file created since the last review: move it to trash rather than delete it.
        FileKind::Added if b.since_review.is_some() && rejected.len() == f.hunks.len() => {
            trash(root, dir, ts, path)?;
            out.reverted += 1;
        }
        FileKind::Modified | FileKind::Added | FileKind::Deleted => {
            let patch = f.patch(rejected);
            git_stdin(root, &["apply", "-R", "--whitespace=nowarn", "-"], &patch)?;
            // Stage the revert too. This only fails when the index holds a different
            // version of these lines (e.g. uncommitted edits on top of a committed
            // hunk); the working tree is reverted either way, so report it.
            if b.since_review.is_none()
                && git_stdin(root, &["apply", "-R", "--cached", "--whitespace=nowarn", "-"], &patch).is_err()
            {
                out.unstaged.push(path.to_string());
            }
            out.reverted += rejected.len();
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn apply_file(
    root: &Path,
    dir: &Path,
    ts: u128,
    f: &FileDiff,
    ds: &[Decision],
    base: Option<&Base>,
    out: &mut Outcome,
) -> Result<()> {
    let accepted: Vec<usize> = (0..ds.len()).filter(|&i| ds[i] == Decision::Accept).collect();
    let rejected: Vec<usize> = (0..ds.len()).filter(|&i| ds[i] == Decision::Reject).collect();
    let path = f.path.as_str();
    if let Some(b) = base {
        return if rejected.is_empty() { Ok(()) } else { revert_to_base(root, dir, ts, f, &rejected, b, out) };
    }

    match f.kind {
        FileKind::Untracked => {
            if !accepted.is_empty() {
                git_out(root, &["add", "--", path])?;
                out.staged += 1;
            } else if !rejected.is_empty() {
                trash(root, dir, ts, path)?;
                out.reverted += 1;
            }
        }
        FileKind::Binary | FileKind::ModeOnly => {
            if !accepted.is_empty() {
                git_out(root, &["add", "--", path])?;
                out.staged += 1;
            } else if !rejected.is_empty() {
                keep_copy(root, dir, ts, path)?;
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
