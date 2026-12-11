//! Per-file stamps (modification time + MD5): files edited while the reviewer
//! is open are not touched, and every review in the history tells which of its
//! files changed since.

use revu::apply;
use revu::diff;
use revu::review::{Decision, Review};
use revu::stamp;
use serde_json::Value;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, SystemTime};

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git").current_dir(dir).args(args).output().unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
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

/// a.txt and b.txt committed, then both edited.
fn repo() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    git(root, &["init", "-q"]);
    git(root, &["config", "user.email", "t@example.com"]);
    git(root, &["config", "user.name", "t"]);
    fs::write(root.join("a.txt"), "a\n").unwrap();
    fs::write(root.join("b.txt"), "b\n").unwrap();
    git(root, &["add", "."]);
    git(root, &["commit", "-qm", "init"]);
    fs::write(root.join("a.txt"), "a2\n").unwrap();
    fs::write(root.join("b.txt"), "b2\n").unwrap();
    tmp
}

fn age(root: &Path, path: &str) {
    let f = fs::File::options().write(true).open(root.join(path)).unwrap();
    f.set_modified(SystemTime::now() - Duration::from_secs(60)).unwrap();
}

#[test]
fn files_edited_while_the_review_is_open_are_left_alone() {
    let tmp = repo();
    let root = tmp.path();
    let mut r = Review::new(diff::load(root, &[], true, 3).unwrap());
    r.stamp(root);
    r.decide(0, 0, Decision::Reject);
    r.decide(1, 0, Decision::Reject);
    // The agent edits a.txt while the person is still reviewing.
    fs::write(root.join("a.txt"), "a2\nagent was here\n").unwrap();

    let out = apply::write(root, &r, true).unwrap();
    assert_eq!(out.failed, ["a.txt"]);
    assert!(out.errors[0].contains("changed after the review was loaded"), "{:?}", out.errors);
    assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), "a2\nagent was here\n");
    assert_eq!(fs::read_to_string(root.join("b.txt")).unwrap(), "b\n");
    let md = fs::read_to_string(root.join(".revu/feedback.md")).unwrap();
    assert!(md.contains("## Not applied") && md.contains("`a.txt`"), "{md}");
}

#[test]
fn a_touched_but_identical_file_is_not_a_change() {
    let tmp = repo();
    let root = tmp.path();
    age(root, "a.txt");
    let s = stamp::take(root, "a.txt");
    assert!(!stamp::changed(root, &s));
    // Same content, new modification time: the MD5 decides.
    fs::write(root.join("a.txt"), "a2\n").unwrap();
    assert!(!stamp::changed(root, &s));
    fs::write(root.join("a.txt"), "a3\n").unwrap();
    assert!(stamp::changed(root, &s));
    fs::remove_file(root.join("a.txt")).unwrap();
    assert!(stamp::changed(root, &s));
}

#[test]
fn history_lists_reviews_with_the_files_changed_since() {
    let tmp = repo();
    let root = tmp.path();
    let r = Review::new(diff::load(root, &[], true, 3).unwrap());
    let first = apply::write(root, &r, false).unwrap().review.unwrap();
    assert_eq!(revu(root, &["feedback", "--done", &first.id]).0, 0);
    // The ids are seconds; make sure the second review sorts after the first.
    std::thread::sleep(Duration::from_millis(1100));
    let mut r = Review::new(diff::load(root, &[], true, 3).unwrap());
    r.note = "second one".into();
    let second = apply::write(root, &r, false).unwrap().review.unwrap();

    fs::write(root.join("b.txt"), "b3\n").unwrap();
    let h = json(root, &["history", "--json"]);
    let reviews = h["reviews"].as_array().unwrap();
    assert_eq!(reviews.len(), 2);
    assert_eq!(reviews[0]["id"], second.id.as_str());
    assert_eq!(reviews[0]["status"], "stale");
    assert_eq!(reviews[1]["status"], "done");
    assert_eq!(reviews[1]["changed_files"], serde_json::json!(["b.txt"]));
    let (_, text, _) = revu(root, &["history"]);
    assert!(text.contains("1 changed since: b.txt"), "{text}");

    // Load the done review: it says which files changed in between.
    let (code, text, _) = revu(root, &["feedback", "--id", &first.id]);
    assert_eq!(code, 0);
    assert!(text.contains("(done,") && text.contains("**Changed since this review:** `b.txt`"), "{text}");
    assert_eq!(revu(root, &["feedback", "--id", "999"]).0, 2);

    // Reopen it: it becomes the open review again; the newer one is kept as replaced.
    assert_eq!(revu(root, &["feedback", "--reopen", &first.id]).0, 0);
    let fb = json(root, &["feedback", "--json"]);
    assert_eq!(fb["id"], first.id.as_str());
    let h = json(root, &["history", "--json"]);
    assert_eq!(h["reviews"][0]["status"], "replaced");
    assert_eq!(h["reviews"][1]["status"], "stale");
}
