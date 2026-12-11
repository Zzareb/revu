//! `--since-review`: only what changed after the last review was written.

use revu::apply;
use revu::diff::{self, Base};
use revu::review::Review;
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

fn json(dir: &Path, args: &[&str]) -> Value {
    let (code, out, err) = revu(dir, args);
    assert!(code == 0, "revu {args:?} exited {code}: {err}");
    serde_json::from_str(&out).unwrap()
}

fn files(list: &Value) -> Vec<String> {
    let mut v: Vec<String> =
        list["hunks"].as_array().unwrap().iter().map(|h| h["file"].as_str().unwrap().to_string()).collect();
    v.dedup();
    v
}

#[test]
fn after_a_branch_review_only_the_follow_up_is_shown() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    git(root, &["init", "-q", "-b", "main"]);
    git(root, &["config", "user.email", "t@example.com"]);
    git(root, &["config", "user.name", "t"]);
    fs::write(root.join("a.txt"), "1\n2\n3\n").unwrap();
    fs::write(root.join("b.txt"), "x\n").unwrap();
    git(root, &["add", "."]);
    git(root, &["commit", "-qm", "init"]);
    git(root, &["checkout", "-qb", "feature"]);
    fs::write(root.join("a.txt"), "1\nTWO\n3\n").unwrap();
    fs::write(root.join("b.txt"), "y\n").unwrap();
    git(root, &["commit", "-qam", "feature work"]);

    assert_eq!(revu(root, &["list", "--since-review"]).0, 1, "no review yet");

    // The person writes a branch review without rejecting anything.
    let base = Base::resolve(root, "main").unwrap();
    let mut r = Review::new(diff::load(root, &base.diff_args(), true, 3).unwrap());
    r.base = Some(base);
    r.note = "rename things".into();
    apply::write(root, &r, true).unwrap();

    // The agent follows up: edits a.txt and adds a file.
    fs::write(root.join("a.txt"), "1\nTWO\n3\nfour\n").unwrap();
    fs::write(root.join("new.txt"), "new\n").unwrap();
    assert_eq!(files(&json(root, &["list", "--base", "main", "--json"])), ["a.txt", "b.txt", "new.txt"]);
    assert_eq!(files(&json(root, &["list", "--since-review", "--json"])), ["a.txt", "new.txt"]);

    // Rejecting reverts in the working tree only; a new file goes to trash.
    let (code, _, err) = revu(root, &["reject", "--since-review", "--all"]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), "1\nTWO\n3\n");
    assert!(!root.join("new.txt").exists());
    assert!(git(root, &["diff", "--cached", "--name-only"]).is_empty());
    let (_, out, _) = revu(root, &["list", "--since-review"]);
    assert!(out.contains("No changes"), "{out}");
    assert!(revu(root, &["list", "--since-review", "--base", "main"]).2.contains("cannot be used with"));
}

#[test]
fn the_review_snapshot_survives_git_gc() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    git(root, &["init", "-q", "-b", "main"]);
    git(root, &["config", "user.email", "t@example.com"]);
    git(root, &["config", "user.name", "t"]);
    fs::write(root.join("a.txt"), "1\n").unwrap();
    git(root, &["add", "."]);
    git(root, &["commit", "-qm", "init"]);
    // An edit that only lives in the working tree, so the snapshot is the only reference to it.
    fs::write(root.join("a.txt"), "1\nreviewed\n").unwrap();
    let r = Review::new(diff::load(root, &[], true, 3).unwrap());
    let st = apply::write(root, &r, false).unwrap().review.unwrap();
    assert!(git(root, &["for-each-ref", "refs/revu/"]).contains(&st.id));
    git(root, &["-c", "gc.reflogExpire=now", "gc", "-q", "--prune=now"]);
    fs::write(root.join("a.txt"), "1\nreviewed\nfollow-up\n").unwrap();
    assert_eq!(files(&json(root, &["list", "--since-review", "--json"])), ["a.txt"]);
}
