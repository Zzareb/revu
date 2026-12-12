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
    /// Set when the change can be undone with `revu undo`.
    pub undo: Option<String>,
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
    // "Improve" leaves a hunk as it is, like pending: only accept and reject change files.
    let acts = |d: &Decision| !matches!(d, Decision::Pending | Decision::Improve);
    if !review.decisions.iter().flatten().any(acts) {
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
    let snap = crate::undo::snapshot(root);
    // Files edited while the review was open (e.g. by the agent): the hunks the
    // person saw are not the file's content any more, so leave them alone.
    let moved = stamp::changed_paths(root, &review.stamps);
    for (i, f) in review.files.iter().enumerate() {
        if !review.decisions[i].iter().any(acts) {
            continue;
        }
        if moved.contains(&f.path) {
            out.errors.push(format!(
                "{}: changed after the review was loaded; its decisions were not applied (run revu again)",
                f.path
            ));
            out.failed.push(f.path.clone());
            continue;
        }
        if let Err(e) = apply_file(root, &dir, ts, review, i, &mut out) {
            out.errors.push(format!("{}: {e:#}", f.path));
            out.failed.push(f.path.clone());
        }
    }
    let touched: Vec<String> = review
        .files
        .iter()
        .enumerate()
        .filter(|(i, f)| review.decisions[*i].iter().any(acts) && !out.failed.contains(&f.path))
        .map(|(_, f)| f.path.clone())
        .collect();
    // What an accept staged counts as reviewed for `revu check` (branch reviews stage nothing).
    if review.base.is_none() {
        let accepted: Vec<String> = review
            .files
            .iter()
            .enumerate()
            .filter(|(i, _)| !picks(review, *i, Decision::Accept).is_empty())
            .filter(|(_, f)| !out.failed.contains(&f.path))
            .map(|(_, f)| f.path.clone())
            .collect();
        if let Err(e) = crate::approved::record(root, &accepted) {
            out.errors.push(format!("recording what was accepted for `revu check`: {e:#}"));
        }
    }
    if let (Some(snap), false) = (snap, touched.is_empty()) {
        out.undo = crate::undo::record(root, &ts.to_string(), snap, touched).ok().map(|e| e.id);
    }
    Ok(out)
}

/// Finish an interactive review: apply it (unless review-only) and record
/// the feedback as the new open review.
pub fn write(root: &Path, review: &Review, apply_changes: bool) -> Result<Outcome> {
    let mut out = if apply_changes { apply(root, review)? } else { Outcome::default() };
    let (mut md, items) = feedback::render_items(review, apply_changes);
    if !out.failed.is_empty() {
        md.push_str(&feedback::not_applied(&out.failed));
    }
    let base = review.base.as_ref().map(|b| b.name.as_str());
    let stamps = stamp::take_all(root, review.files.iter().map(|f| f.path.as_str()));
    let details = state::Details {
        items,
        improve: review.improve_count(),
        note: review.note.trim().to_string(),
        comments: line_comments(review),
    };
    out.review = Some(state::record(root, &md, apply_changes, review.counts(), base, stamps, details)?);
    out.feedback = state::feedback_path(root);
    Ok(out)
}

/// Every comment as a comment on lines, plus a note on each rejected hunk
/// nobody commented on, for code hosts (`revu export`).
pub fn line_comments(review: &Review) -> Vec<state::LineComment> {
    use crate::diff::LineKind;
    let mut out = Vec::new();
    let at = |l: &crate::diff::DiffLine| match (l.kind, l.new_no, l.old_no) {
        (LineKind::Del, _, Some(o)) => Some(("LEFT", o)),
        (_, Some(n), _) => Some(("RIGHT", n)),
        _ => None,
    };
    for (fi, f) in review.files.iter().enumerate() {
        for (hi, h) in f.hunks.iter().enumerate() {
            if h.synthetic {
                continue;
            }
            let first_change = h.lines.iter().find(|l| matches!(l.kind, LineKind::Add | LineKind::Del)).and_then(at);
            let mut commented = false;
            for (&(_, _, li), body) in review.comments.range((fi, hi, None)..=(fi, hi, Some(usize::MAX))) {
                let target = match li {
                    Some(l) => at(&h.lines[l]),
                    None => first_change,
                };
                let Some((side, line)) = target else { continue };
                let start_line = review
                    .ranges
                    .get(&(fi, hi, li))
                    .and_then(|s| at(&h.lines[*s]))
                    .filter(|(s, n)| *s == side && *n < line)
                    .map(|(_, n)| n);
                let body = match review.decisions[fi][hi] {
                    Decision::Reject => format!("**Rejected.** {body}"),
                    Decision::Improve => format!("**To improve.** {body}"),
                    _ => body.clone(),
                };
                out.push(state::LineComment { path: f.path.clone(), side: side.into(), line, start_line, body });
                commented = true;
            }
            let rejected = matches!(review.decisions[fi][hi], Decision::Reject | Decision::Improve)
                || (review.decisions[fi][hi] == Decision::Mixed
                    && review.line_decisions(fi, hi).contains(&Decision::Reject));
            if rejected && !commented {
                if let Some((side, line)) = first_change {
                    let body = if review.decisions[fi][hi] == Decision::Improve {
                        "**To improve** (no reason given).".to_string()
                    } else {
                        "**Rejected** (no reason given).".to_string()
                    };
                    out.push(state::LineComment {
                        path: f.path.clone(),
                        side: side.into(),
                        line,
                        start_line: None,
                        body,
                    });
                }
            }
        }
    }
    out
}

/// Run `git apply` with `flags` on part of `f`. Patches without context lines
/// (`revu -U0`) need `--unidiff-zero`, or git refuses them.
fn git_apply(root: &Path, f: &FileDiff, flags: &[&str], patch: &[u8]) -> Result<()> {
    let mut args = vec!["apply"];
    args.extend_from_slice(flags);
    if f.zero_context() {
        args.push("--unidiff-zero");
    }
    args.extend(["--whitespace=nowarn", "-"]);
    git_stdin(root, &args, patch)
}

/// Submodules point at a commit of another repository: `git apply` cannot move
/// their checkout, so revu refuses rather than report a revert that did not happen.
fn submodule_reject(path: &str) -> anyhow::Error {
    anyhow::anyhow!(
        "revu cannot revert a submodule; run `git submodule update -- {path}` to check out the recorded commit"
    )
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
    rejected: &[(usize, Vec<bool>)],
    b: &Base,
    out: &mut Outcome,
) -> Result<()> {
    let path = f.path.as_str();
    match f.kind {
        FileKind::Submodule => return Err(submodule_reject(path)),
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
            let patch = f.partial_patch(rejected, true);
            git_apply(root, f, &["-R"], &patch)?;
            // Stage the revert too. This only fails when the index holds a different
            // version of these lines (e.g. uncommitted edits on top of a committed
            // hunk); the working tree is reverted either way, so report it.
            if b.since_review.is_none() && git_apply(root, f, &["-R", "--cached"], &patch).is_err() {
                out.unstaged.push(path.to_string());
            }
            out.reverted += rejected.len();
        }
    }
    Ok(())
}

/// For each hunk with lines decided `d` (the whole hunk, or some of its lines),
/// which of its lines are.
fn picks(review: &Review, fi: usize, d: Decision) -> Vec<(usize, Vec<bool>)> {
    (0..review.files[fi].hunks.len())
        .filter_map(|h| {
            let sel: Vec<bool> = review.line_decisions(fi, h).iter().map(|x| *x == d).collect();
            let whole = review.decisions[fi][h] == d;
            (whole || (review.decisions[fi][h] == Decision::Mixed && sel.contains(&true))).then(|| {
                if whole {
                    (h, vec![true; sel.len()])
                } else {
                    (h, sel)
                }
            })
        })
        .collect()
}

fn apply_file(root: &Path, dir: &Path, ts: u128, review: &Review, fi: usize, out: &mut Outcome) -> Result<()> {
    let f = &review.files[fi];
    let accept_picks = picks(review, fi, Decision::Accept);
    let reject_picks = picks(review, fi, Decision::Reject);
    let accepted: Vec<usize> = accept_picks.iter().map(|(h, _)| *h).collect();
    let rejected: Vec<usize> = reject_picks.iter().map(|(h, _)| *h).collect();
    let path = f.path.as_str();
    if path.ends_with('/') && !(accepted.is_empty() && rejected.is_empty()) {
        anyhow::bail!(
            "{path} is a git repository nested in this one; revu leaves it alone \
             (add it with `git submodule add`, or to .gitignore)"
        );
    }
    if let Some(b) = review.base.as_ref() {
        return if rejected.is_empty() { Ok(()) } else { revert_to_base(root, dir, ts, f, &reject_picks, b, out) };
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
        FileKind::Submodule if !rejected.is_empty() => return Err(submodule_reject(path)),
        FileKind::Binary | FileKind::ModeOnly | FileKind::Submodule => {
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
            // Check the revert before staging anything, so a file whose rejected
            // hunks cannot be reverted is left exactly as it was.
            let stage = f.partial_patch(&accept_picks, false);
            let revert = f.partial_patch(&reject_picks, true);
            if !rejected.is_empty() {
                git_apply(root, f, &["-R", "--check"], &revert)?;
            }
            // Stage first: it only touches the index, so the working tree still
            // matches the diff when the rejected hunks are reversed.
            if !accepted.is_empty() {
                git_apply(root, f, &["--cached"], &stage)?;
                out.staged += accepted.len();
            }
            if !rejected.is_empty() {
                if let Err(e) = git_apply(root, f, &["-R"], &revert) {
                    // Undo the staging so the file is reported as untouched truthfully.
                    if !accepted.is_empty() && git_apply(root, f, &["-R", "--cached"], &stage).is_ok() {
                        out.staged -= accepted.len();
                    }
                    return Err(e);
                }
                out.reverted += rejected.len();
            }
        }
    }
    Ok(())
}
