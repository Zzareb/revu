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
        let id = name.trim_end_matches(".json").to_string();
        if old(&name) && state::valid_id(&id) {
            remove(p, &mut out)?;
            out.refs.push(format!("refs/revu/undo/{id}-worktree"));
            out.refs.push(format!("refs/revu/undo/{id}-index"));
        }
    }
    let current = state::load(root)?.filter(|s| s.status == Status::Open).map(|s| s.id);
    for (st, _) in state::history(root)?.into_iter().skip(keep) {
        if Some(&st.id) == current.as_ref() || !state::valid_id(&st.id) {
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

/// `owner/repo` of the GitHub repository behind the `origin` remote (or the
/// first remote on github.com), read from git so nothing else is needed.
pub fn github_repo(root: &Path) -> Result<String> {
    github_remote(root).map(|(_, r)| r)
}

/// The first remote on github.com (`origin` first): its name and `owner/repo`.
pub fn github_remote(root: &Path) -> Result<(String, String)> {
    let remotes = git_out(root, &["remote"])?;
    let mut names: Vec<&str> = remotes.lines().collect();
    names.sort_by_key(|n| *n != "origin");
    for name in names {
        // The URL as configured (`get-url` would apply `insteadOf` rewrites).
        let url = git_out(root, &["config", "--get", &format!("remote.{name}.url")]).unwrap_or_default();
        if let Some(r) = parse_github_url(url.trim()) {
            return Ok((name.to_string(), r));
        }
    }
    bail!("no remote of this repository is on github.com (looked at `git remote -v`)")
}

/// What `revu pr` set up: the local branch and the base to review it against.
#[derive(Debug)]
pub struct PrCheckout {
    pub branch: String,
    pub base: String,
}

/// Fetch pull request `n` from GitHub (plain `git fetch`, no gh needed), switch to a
/// local branch `pr-<n>` at its head, and find its base: `base` if given, else the
/// PR's base branch (asked through gh or a token when available), else the
/// remote's default branch.
pub fn checkout_pr(root: &Path, n: u64, base: Option<&str>) -> Result<PrCheckout> {
    let (remote, repo) = github_remote(root)?;
    let dirty = git_out(root, &["status", "--porcelain", "--untracked-files=no"])?;
    if !dirty.trim().is_empty() {
        bail!("uncommitted changes: commit or stash them before `revu pr` switches branches");
    }
    let head_ref = format!("refs/revu/pr/{n}");
    git_out(root, &["fetch", "-q", &remote, &format!("+pull/{n}/head:{head_ref}")])
        .with_context(|| format!("fetching pull request #{n} of {repo}"))?;
    let base_branch = match base {
        Some(b) => b.to_string(),
        None => api_access()
            .and_then(|api| api.call(root, "GET", &format!("repos/{repo}/pulls/{n}"), None).ok())
            .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
            .and_then(|v| v["base"]["ref"].as_str().map(str::to_string))
            .or_else(|| {
                git_out(root, &["rev-parse", "--abbrev-ref", &format!("{remote}/HEAD")])
                    .ok()
                    .and_then(|s| s.trim().strip_prefix(&format!("{remote}/")).map(str::to_string))
            })
            .unwrap_or_else(|| "main".to_string()),
    };
    git_out(root, &["fetch", "-q", &remote, &base_branch])
        .with_context(|| format!("fetching the base branch {base_branch:?}"))?;
    let branch = format!("pr-{n}");
    let exists = git_out(root, &["rev-parse", "--verify", "-q", &format!("refs/heads/{branch}")]).is_ok();
    if exists {
        git_out(root, &["switch", "-q", &branch])?;
        git_out(root, &["merge", "-q", "--ff-only", &head_ref])
            .with_context(|| format!("{branch} has commits the pull request does not; update it by hand"))?;
    } else {
        git_out(root, &["switch", "-q", "-c", &branch, &head_ref])?;
    }
    Ok(PrCheckout { branch, base: format!("{remote}/{base_branch}") })
}

/// `owner/repo` from `git@github.com:o/r.git`, `https://github.com/o/r`, `ssh://git@github.com/o/r.git`.
pub fn parse_github_url(url: &str) -> Option<String> {
    let rest = url
        .strip_prefix("git@github.com:")
        .or_else(|| url.split_once("github.com/").map(|(_, r)| r))
        .or_else(|| url.split_once("github.com:").map(|(_, r)| r))?;
    let rest = rest.trim_end_matches('/').trim_end_matches(".git");
    let mut parts = rest.split('/');
    let (owner, repo) = (parts.next()?, parts.next()?);
    (!owner.is_empty() && !repo.is_empty() && parts.next().is_none()).then(|| format!("{owner}/{repo}"))
}

/// How to talk to the GitHub API: the `gh` CLI when it is installed and signed
/// in, else curl with a token from GH_TOKEN or GITHUB_TOKEN.
enum Api {
    Gh,
    Curl(String),
}

fn works(cmd: &str, args: &[&str]) -> bool {
    std::process::Command::new(cmd)
        .args(args)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

fn api_access() -> Option<Api> {
    if works("gh", &["auth", "status"]) {
        return Some(Api::Gh);
    }
    // GitHub tokens are letters, digits and `_`; anything else could change the curl config it goes into.
    let token = ["GH_TOKEN", "GITHUB_TOKEN"].iter().find_map(|k| {
        std::env::var(k).ok().filter(|v| !v.is_empty() && v.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))
    })?;
    works("curl", &["--version"]).then_some(Api::Curl(token))
}

impl Api {
    /// Call `path` (e.g. `repos/o/r/pulls`), with `body` as the JSON request body.
    fn call(&self, root: &Path, method: &str, path: &str, body: Option<&Path>) -> Result<String> {
        use std::io::Write;
        let out = match self {
            Api::Gh => {
                let mut c = std::process::Command::new("gh");
                c.current_dir(root).args(["api", "-X", method, path]);
                if let Some(b) = body {
                    c.arg("--input").arg(b);
                }
                c.output().context("running gh")?
            }
            Api::Curl(token) => {
                let mut c = std::process::Command::new("curl");
                c.current_dir(root)
                    .args(["-sS", "--fail-with-body", "-X", method, "-K", "-"])
                    .args(["-H", "Accept: application/vnd.github+json"])
                    .arg(format!("https://api.github.com/{path}"));
                if let Some(b) = body {
                    c.args(["-H", "Content-Type: application/json", "--data-binary"]).arg(format!("@{}", b.display()));
                }
                // The token goes through stdin, so it never shows in the process list.
                let mut child = c
                    .stdin(std::process::Stdio::piped())
                    .stdout(std::process::Stdio::piped())
                    .stderr(std::process::Stdio::piped())
                    .spawn()
                    .context("running curl")?;
                child
                    .stdin
                    .take()
                    .expect("piped")
                    .write_all(format!("header = \"Authorization: Bearer {token}\"\n").as_bytes())?;
                child.wait_with_output()?
            }
        };
        if !out.status.success() {
            let msg = String::from_utf8_lossy(&out.stdout).to_string() + &String::from_utf8_lossy(&out.stderr);
            bail!("GitHub API {method} {path}: {}", msg.trim());
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }
}

/// Post the last review on pull request `pr` (default: the open one for the
/// current branch). Uses `gh` when it is installed and signed in, else a token
/// from GH_TOKEN or GITHUB_TOKEN with curl. With neither, it saves the request
/// in `.revu/github-review.json` and says how to post it. Line comments only
/// land on lines that are part of the pull request's diff, so this is meant
/// for branch reviews (`revu --base <the PR's base>`) of committed work.
pub fn export_github(root: &Path, pr: Option<u64>, dry_run: bool) -> Result<String> {
    let Some(st) = state::load(root)? else {
        bail!("no review has been written yet");
    };
    let payload = github_review(&st);
    if dry_run {
        return Ok(serde_json::to_string_pretty(&payload)?);
    }
    let repo = github_repo(root)?;
    if st.base.is_none() {
        eprintln!(
            "revu: warning: review {} is not a branch review; its line numbers may not match the pull request.",
            st.id
        );
    }
    if !git(root).args(["diff", "--quiet", "HEAD"]).status()?.success() {
        eprintln!("revu: warning: uncommitted changes: comments may land on lines the pull request does not have yet.");
    }
    let file = state::ensure_dir(root)?.join("github-review.json");
    fs::write(&file, serde_json::to_vec_pretty(&payload)?)?;
    let rel = file.strip_prefix(root).unwrap_or(&file).display().to_string();
    let Some(api) = api_access() else {
        let n = pr.map_or("<PR number>".to_string(), |n| n.to_string());
        bail!(
            "cannot reach GitHub: the `gh` CLI is not installed or not signed in (`gh auth login`), and GH_TOKEN / \
             GITHUB_TOKEN is not set. The review is saved in {rel}; post it with either:\n  \
             gh api repos/{repo}/pulls/{n}/reviews --input {rel}\n  \
             curl -X POST -H \"Authorization: Bearer $GITHUB_TOKEN\" \
             https://api.github.com/repos/{repo}/pulls/{n}/reviews --data-binary @{rel}"
        );
    };
    let pr = match pr {
        Some(n) => n,
        None => current_pr(root, &api, &repo)?,
    };
    let out = api.call(root, "POST", &format!("repos/{repo}/pulls/{pr}/reviews"), Some(&file))?;
    let _ = fs::remove_file(&file);
    let v: serde_json::Value = serde_json::from_str(&out).unwrap_or_default();
    Ok(v["html_url"].as_str().map_or_else(|| format!("posted on pull request #{pr}"), str::to_string))
}

/// The open pull request whose head is the current branch.
fn current_pr(root: &Path, api: &Api, repo: &str) -> Result<u64> {
    let branch = git_out(root, &["rev-parse", "--abbrev-ref", "HEAD"])?.trim().to_string();
    let owner = repo.split('/').next().unwrap_or_default();
    let out = api.call(root, "GET", &format!("repos/{repo}/pulls?state=open&head={owner}:{branch}"), None)?;
    let v: serde_json::Value = serde_json::from_str(&out).context("reading the pull request list")?;
    match v.as_array().and_then(|a| a.first()).and_then(|p| p["number"].as_u64()) {
        Some(n) => Ok(n),
        None => bail!("no open pull request from branch {branch} in {repo}; pass --pr <number>"),
    }
}

#[cfg(test)]
mod tests {
    use super::parse_github_url;

    #[test]
    fn reads_owner_and_repo_from_remote_urls() {
        for url in [
            "git@github.com:Zzareb/revu.git",
            "https://github.com/Zzareb/revu",
            "https://github.com/Zzareb/revu.git/",
            "ssh://git@github.com/Zzareb/revu.git",
        ] {
            assert_eq!(parse_github_url(url).as_deref(), Some("Zzareb/revu"), "{url}");
        }
        assert_eq!(parse_github_url("https://gitlab.com/a/b"), None);
        assert_eq!(parse_github_url("https://github.com/a"), None);
    }
}
