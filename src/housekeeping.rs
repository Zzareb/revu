//! `revu commit` and `revu clean`.

use crate::diff::{git, git_out};
use crate::state::{self, ReviewState, Status};
use anyhow::{bail, Context, Result};
use std::fs;
use std::path::{Path, PathBuf};

/// A commit message for what the last review staged or reverted.
pub fn commit_message(st: &ReviewState) -> String {
    let subject = match (&st.base, st.rejected) {
        (Some(b), r) if r > 0 => format!("Revert changes rejected in review against {b}"),
        (_, 0) => "Apply reviewed changes".to_string(),
        _ => "Apply reviewed changes, drop rejected ones".to_string(),
    };
    let mut body = format!(
        "Reviewed with revu (review {}): {} hunk(s) accepted, {} rejected, {} left pending.",
        st.id, st.accepted, st.rejected, st.pending
    );
    let rejected: Vec<&String> = st.items.iter().filter(|t| t.contains(", rejected")).collect();
    if !rejected.is_empty() {
        body.push_str("\n\nRejected:\n");
        for t in rejected {
            body.push_str(&format!("- {}\n", t.replace('`', "")));
        }
    }
    if !st.note.is_empty() {
        body.push_str(&format!("\n\nReviewer's note: {}\n", st.note));
    }
    format!("{subject}\n\n{}\n", body.trim_end())
}

/// Commit what is staged with a message built from the last review.
pub fn commit(root: &Path, edit: bool, dry_run: bool) -> Result<i32> {
    let Some(st) = state::load(root)? else {
        bail!("no review has been written yet: run `revu`, decide, and press w first");
    };
    let msg = commit_message(&st);
    if dry_run {
        print!("{msg}");
        return Ok(0);
    }
    let staged = git(root).args(["diff", "--cached", "--quiet"]).status()?;
    if staged.success() {
        bail!("nothing is staged to commit");
    }
    let file = state::ensure_dir(root)?.join("COMMIT_MSG");
    fs::write(&file, &msg)?;
    let mut cmd = git(root);
    cmd.args(["commit", "-F"]).arg(&file);
    if edit {
        cmd.arg("--edit");
    }
    let status = cmd.status().context("running git commit")?;
    let _ = fs::remove_file(&file);
    Ok(if status.success() { 0 } else { status.code().unwrap_or(1) })
}

#[derive(Debug, Default)]
pub struct Cleaned {
    pub removed: Vec<PathBuf>,
    pub refs: Vec<String>,
    pub bytes: u64,
}

fn size(p: &Path) -> u64 {
    match fs::symlink_metadata(p) {
        Ok(m) if m.is_dir() => fs::read_dir(p).map(|d| d.flatten().map(|e| size(&e.path())).sum()).unwrap_or(0),
        Ok(m) => m.len(),
        Err(_) => 0,
    }
}

/// Milliseconds since the epoch encoded at the start of a name (`backup-<ms>.patch`, `<ms>`, `undo-<ms>`).
fn stamp_ms(name: &str) -> Option<u64> {
    let digits: String = name
        .trim_start_matches("backup-")
        .trim_start_matches("undo-")
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    let n: u64 = digits.parse().ok()?;
    // Review ids are seconds; backups and trash are milliseconds.
    Some(if digits.len() <= 10 { n * 1000 } else { n })
}

/// Remove backups, trash and undo data older than `days`, and all but the
/// newest `keep` reviews (never the open one). `dry_run` only lists them.
pub fn clean(root: &Path, keep: usize, days: u64, dry_run: bool) -> Result<Cleaned> {
    let d = state::dir(root);
    let cutoff = state::now().saturating_sub(days * 86400) * 1000;
    let mut out = Cleaned::default();
    let remove = |p: PathBuf, out: &mut Cleaned| -> Result<()> {
        out.bytes += size(&p);
        if !dry_run {
            if p.is_dir() {
                fs::remove_dir_all(&p)?;
            } else {
                fs::remove_file(&p)?;
            }
        }
        out.removed.push(p);
        Ok(())
    };
    let old = |name: &str| stamp_ms(name).is_some_and(|t| t < cutoff);
    let entries = |p: &Path| -> Vec<(String, PathBuf)> {
        fs::read_dir(p)
            .map(|d| d.flatten().map(|e| (e.file_name().to_string_lossy().into_owned(), e.path())).collect())
            .unwrap_or_default()
    };
    for (name, p) in entries(&d) {
        if name.starts_with("backup-") && old(&name) {
            remove(p, &mut out)?;
        }
    }
    for (name, p) in entries(&d.join("trash")) {
        if old(&name) {
            remove(p, &mut out)?;
        }
    }
    for (name, p) in entries(&d.join("undo")) {
        if old(&name) {
            let id = name.trim_end_matches(".json").to_string();
            remove(p, &mut out)?;
            out.refs.push(format!("refs/revu/undo/{id}-worktree"));
            out.refs.push(format!("refs/revu/undo/{id}-index"));
        }
    }
    let current = state::load(root)?.filter(|s| s.status == Status::Open).map(|s| s.id);
    for (st, _) in state::history(root)?.into_iter().skip(keep) {
        if Some(&st.id) == current.as_ref() {
            continue;
        }
        for ext in ["md", "json"] {
            let p = d.join("history").join(format!("{}.{ext}", st.id));
            if p.exists() {
                remove(p, &mut out)?;
            }
        }
        out.refs.push(format!("refs/revu/{}", st.id));
    }
    if !dry_run {
        for r in &out.refs {
            let _ = git_out(root, &["update-ref", "-d", r]);
        }
    }
    Ok(out)
}

/// The body of a GitHub pull request review for `st`: the overall note and
/// every line comment, in the shape of `POST /repos/{owner}/{repo}/pulls/{n}/reviews`.
pub fn github_review(st: &ReviewState) -> serde_json::Value {
    let mut body = format!(
        "Reviewed with [revu](https://github.com/Zzareb/revu): {} hunk(s) accepted, {} rejected, {} pending.",
        st.accepted, st.rejected, st.pending
    );
    if !st.note.is_empty() {
        body = format!("{}\n\n{body}", st.note);
    }
    let comments: Vec<serde_json::Value> = st
        .comments
        .iter()
        .map(|c| {
            let mut v = serde_json::json!({ "path": c.path, "line": c.line, "side": c.side, "body": c.body });
            if let Some(s) = c.start_line {
                v["start_line"] = s.into();
                v["start_side"] = c.side.clone().into();
            }
            v
        })
        .collect();
    serde_json::json!({ "event": "COMMENT", "body": body, "comments": comments })
}

/// Post the last review on pull request `pr` with the GitHub CLI (`gh`).
/// Line comments only land on lines that are part of the pull request's diff,
/// so this is meant for branch reviews (`revu --base <the PR's base>`) of
/// committed work.
pub fn export_github(root: &Path, pr: Option<u64>, dry_run: bool) -> Result<String> {
    let Some(st) = state::load(root)? else {
        bail!("no review has been written yet");
    };
    let payload = github_review(&st);
    if dry_run {
        return Ok(serde_json::to_string_pretty(&payload)?);
    }
    if st.base.is_none() {
        eprintln!(
            "revu: warning: review {} is not a branch review; its line numbers may not match the pull request.",
            st.id
        );
    }
    if !git(root).args(["diff", "--quiet", "HEAD"]).status()?.success() {
        eprintln!("revu: warning: uncommitted changes: comments may land on lines the pull request does not have yet.");
    }
    let pr = match pr {
        Some(n) => n,
        None => current_pr(root)?,
    };
    let file = state::ensure_dir(root)?.join("github-review.json");
    fs::write(&file, serde_json::to_vec(&payload)?)?;
    let out = std::process::Command::new("gh")
        .current_dir(root)
        .args(["api", "-X", "POST", &format!("repos/{{owner}}/{{repo}}/pulls/{pr}/reviews"), "--input"])
        .arg(&file)
        .args(["--jq", ".html_url"])
        .output()
        .context("running gh (the GitHub CLI); install it from https://cli.github.com")?;
    let _ = fs::remove_file(&file);
    if !out.status.success() {
        bail!("gh: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// The open pull request for the current branch.
fn current_pr(root: &Path) -> Result<u64> {
    let branch = git_out(root, &["rev-parse", "--abbrev-ref", "HEAD"])?.trim().to_string();
    let out = std::process::Command::new("gh")
        .current_dir(root)
        .args(["api", &format!("repos/{{owner}}/{{repo}}/pulls?state=open&per_page=100"), "--jq"])
        .arg(format!(".[] | select(.head.ref == \"{}\") | .number", branch.replace('\\', "\\\\").replace('"', "\\\"")))
        .output()
        .context("running gh (the GitHub CLI); install it from https://cli.github.com")?;
    if !out.status.success() {
        bail!("gh: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    let s = String::from_utf8_lossy(&out.stdout);
    match s.split_whitespace().next().and_then(|n| n.parse().ok()) {
        Some(n) => Ok(n),
        None => bail!("no open pull request for branch {branch}; pass --pr <number>"),
    }
}
