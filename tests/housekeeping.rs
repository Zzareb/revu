//! revu commit, revu export --dry-run, revu clean.

use revu::apply;
use revu::diff::{self, Base};
use revu::review::{Decision, Review};
use serde_json::Value;
use std::fs;
use std::path::Path;
use std::process::Command;

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git").current_dir(dir).args(args).output().unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn revu(dir: &Path, args: &[&str]) -> (i32, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_revu")).current_dir(dir).args(args).output().unwrap();
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

fn branch_repo() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    git(root, &["init", "-q", "-b", "main"]);
    git(root, &["config", "user.email", "t@example.com"]);
    git(root, &["config", "user.name", "t"]);
    fs::write(root.join("a.txt"), "1\n2\n3\n4\n5\n6\n7\n8\n9\n10\n").unwrap();
    git(root, &["add", "."]);
    git(root, &["commit", "-qm", "init"]);
    git(root, &["checkout", "-qb", "feature"]);
    fs::write(root.join("a.txt"), "1\nTWO\n3\n4\n5\n6\n7\n8\nNINE\n10\n").unwrap();
    git(root, &["commit", "-qam", "work"]);
    tmp
}

fn branch_review(root: &Path) -> revu::state::ReviewState {
    let base = Base::resolve(root, "main").unwrap();
    let mut r = Review::new(diff::load(root, &base.diff_args(), true, 1).unwrap());
    r.base = Some(base);
    assert_eq!(r.files[0].hunks.len(), 2);
    r.decide(0, 0, Decision::Accept);
    r.decide(0, 1, Decision::Reject);
    let nine = r.files[0].hunks[1].lines.iter().position(|l| l.text == "NINE").unwrap();
    r.comments.insert((0, 1, Some(nine)), "keep 9 as a digit".into());
    r.comments.insert((0, 0, None), "fine".into());
    r.note = "Looks good otherwise.".into();
    apply::write(root, &r, true).unwrap().review.unwrap()
}

#[test]
fn commit_uses_a_message_from_the_review() {
    let tmp = branch_repo();
    let root = tmp.path();
    let st = branch_review(root);
    let (_, msg, _) = revu(root, &["commit", "--dry-run"]);
    assert!(msg.starts_with("Revert changes rejected in review against main\n"), "{msg}");
    assert!(msg.contains(&st.id) && msg.contains("Rejected:") && msg.contains("Looks good otherwise."), "{msg}");
    let (code, _, err) = revu(root, &["commit"]);
    assert_eq!(code, 0, "{err}");
    assert!(git(root, &["log", "-1", "--format=%s"]).starts_with("Revert changes rejected"));
    assert_eq!(git(root, &["show", "HEAD:a.txt"]), "1\nTWO\n3\n4\n5\n6\n7\n8\n9\n10\n");
    let (code, _, err) = revu(root, &["commit"]);
    assert_eq!(code, 1);
    assert!(err.contains("nothing is staged"), "{err}");
}

#[test]
fn export_builds_a_github_review_with_inline_comments() {
    let tmp = branch_repo();
    let root = tmp.path();
    branch_review(root);
    let (code, out, err) = revu(root, &["export", "--dry-run"]);
    assert_eq!(code, 0, "{err}");
    let v: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["event"], "COMMENT");
    assert!(v["body"].as_str().unwrap().starts_with("Looks good otherwise."));
    let c = v["comments"].as_array().unwrap();
    assert_eq!(c.len(), 2, "{c:?}");
    let nine = c.iter().find(|c| c["body"].as_str().unwrap().contains("digit")).unwrap();
    assert_eq!(
        (nine["path"].as_str(), nine["side"].as_str(), nine["line"].as_u64()),
        (Some("a.txt"), Some("RIGHT"), Some(9))
    );
    assert!(nine["body"].as_str().unwrap().starts_with("**Rejected.**"));
}

#[test]
fn clean_keeps_the_newest_reviews_and_drops_old_backups() {
    let tmp = branch_repo();
    let root = tmp.path();
    branch_review(root);
    let d = root.join(".revu");
    fs::write(d.join("backup-1000000000000.patch"), "old").unwrap();
    fs::create_dir_all(d.join("trash/1000000000000")).unwrap();
    fs::write(d.join("history/1000000000.md"), "# old review\n").unwrap();
    let (_, out, _) = revu(root, &["clean", "--keep", "1", "--dry-run"]);
    assert!(out.contains("would delete 3 item(s)"), "{out}");
    assert!(d.join("backup-1000000000000.patch").exists());
    let (code, out, _) = revu(root, &["clean", "--keep", "1"]);
    assert_eq!(code, 0);
    assert!(out.contains("deleted 3 item(s)"), "{out}");
    assert!(!d.join("backup-1000000000000.patch").exists() && !d.join("trash/1000000000000").exists());
    assert!(!d.join("history/1000000000.md").exists());
    assert_eq!(revu(root, &["feedback"]).0, 0, "the open review stays");
}

#[test]
fn export_without_gh_or_token_saves_the_review_and_explains() {
    let tmp = branch_repo();
    let root = tmp.path();
    branch_review(root);
    git(root, &["remote", "add", "origin", "git@github.com:someone/shop.git"]);
    // Only git on PATH: no gh, no curl token.
    let git_bin =
        String::from_utf8(Command::new("sh").args(["-c", "command -v git"]).output().unwrap().stdout).unwrap();
    let dir = Path::new(git_bin.trim()).parent().unwrap();
    let bin = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink(dir.join("git"), bin.path().join("git")).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_revu"))
        .current_dir(root)
        .args(["export", "--pr", "7"])
        .env("PATH", bin.path())
        .env_remove("GH_TOKEN")
        .env_remove("GITHUB_TOKEN")
        .output()
        .unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{err}");
    assert!(err.contains("gh api repos/someone/shop/pulls/7/reviews --input .revu/github-review.json"), "{err}");
    let saved: Value =
        serde_json::from_str(&fs::read_to_string(root.join(".revu/github-review.json")).unwrap()).unwrap();
    assert_eq!(saved["event"], "COMMENT");
}

#[test]
fn revu_pr_fetches_the_pull_request_and_switches_to_it() {
    let tmp = tempfile::tempdir().unwrap();
    let up = tmp.path().join("up.git");
    let work = tmp.path().join("work");
    let g = |dir: &std::path::Path, args: &[&str]| {
        let out = std::process::Command::new("git").current_dir(dir).args(args).output().unwrap();
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };
    g(tmp.path(), &["init", "-q", "--bare", "-b", "main", up.to_str().unwrap()]);
    g(tmp.path(), &["init", "-q", "-b", "main", work.to_str().unwrap()]);
    g(&work, &["config", "user.email", "t@example.com"]);
    g(&work, &["config", "user.name", "t"]);
    // A github.com remote, served from the local bare repository.
    g(&work, &["config", &format!("url.{}.insteadOf", up.display()), "https://github.com/o/r"]);
    g(&work, &["remote", "add", "origin", "https://github.com/o/r"]);
    std::fs::write(work.join("a.txt"), "one\n").unwrap();
    g(&work, &["add", "."]);
    g(&work, &["commit", "-qm", "init"]);
    g(&work, &["push", "-q", "origin", "main"]);
    // The pull request: a commit published as refs/pull/7/head.
    g(&work, &["switch", "-q", "-c", "feature"]);
    std::fs::write(work.join("a.txt"), "one\ntwo\n").unwrap();
    g(&work, &["commit", "-qam", "feature"]);
    let head = g(&work, &["rev-parse", "HEAD"]);
    g(&work, &["push", "-q", "origin", "feature:refs/pull/7/head"]);
    g(&work, &["switch", "-q", "main"]);
    g(&work, &["branch", "-q", "-D", "feature"]);

    let out = std::process::Command::new(env!("CARGO_BIN_EXE_revu"))
        .current_dir(&work)
        .args(["pr", "7"])
        .env_remove("GH_TOKEN")
        .env_remove("GITHUB_TOKEN")
        .env("PATH", std::env::var("PATH").unwrap())
        .output()
        .unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("pull request #7 is on branch pr-7, reviewed against origin/main"), "{err}");
    assert_eq!(g(&work, &["branch", "--show-current"]), "pr-7");
    assert_eq!(g(&work, &["rev-parse", "HEAD"]), head);

    // Uncommitted changes stop it before switching branches.
    g(&work, &["switch", "-q", "main"]);
    std::fs::write(work.join("a.txt"), "dirty\n").unwrap();
    let out =
        std::process::Command::new(env!("CARGO_BIN_EXE_revu")).current_dir(&work).args(["pr", "7"]).output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("commit or stash"));
}
