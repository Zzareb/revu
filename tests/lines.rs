//! Deciding some lines of a hunk, comments on several lines, and the agent's replies.

use revu::apply;
use revu::diff::{self, LineKind};
use revu::review::{Decision, Review};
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

fn repo(before: &str, after: &str) -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    git(root, &["init", "-q"]);
    git(root, &["config", "user.email", "t@example.com"]);
    git(root, &["config", "user.name", "t"]);
    fs::write(root.join("f.txt"), before).unwrap();
    git(root, &["add", "."]);
    git(root, &["commit", "-qm", "init"]);
    fs::write(root.join("f.txt"), after).unwrap();
    tmp
}

/// Index of the line of hunk 0 with this kind and text.
fn line(r: &Review, kind: LineKind, text: &str) -> usize {
    r.files[0].hunks[0].lines.iter().position(|l| l.kind == kind && l.text == text).unwrap()
}

const BEFORE: &str = "a\nb\nc\nd\ne\n";
// One hunk: b -> B, a new line after c, d removed.
const AFTER: &str = "a\nB\nc\nnew\ne\n";

fn check(context: u32) {
    let tmp = repo(BEFORE, AFTER);
    let root = tmp.path();
    let mut r = Review::new(diff::load(root, &[], false, context).unwrap());
    assert_eq!(r.files[0].hunks.len(), if context == 0 { 2 } else { 1 });
    // Keep b -> B, reject the rest (in the same hunk, or the next one with -U0).
    r.decide(0, r.files[0].hunks.len() - 1, Decision::Reject);
    let (b, big_b) = (line(&r, LineKind::Del, "b"), line(&r, LineKind::Add, "B"));
    let n = r.files[0].hunks[0].lines.len();
    r.decide_lines(0, 0, 0, n - 1, Decision::Reject);
    r.decide_lines(0, 0, b.min(big_b), b.max(big_b), Decision::Accept);
    let out = apply::apply(root, &r).unwrap();
    assert!(out.errors.is_empty(), "{:?}", out.errors);
    assert_eq!(fs::read_to_string(root.join("f.txt")).unwrap(), "a\nB\nc\nd\ne\n");
    assert_eq!(git(root, &["show", ":f.txt"]), "a\nB\nc\nd\ne\n");
}

#[test]
fn some_lines_of_a_hunk_can_be_accepted_and_others_rejected() {
    check(3);
}

#[test]
fn deciding_lines_works_without_context_too() {
    check(0);
}

#[test]
fn a_hunk_decided_line_by_line_collapses_when_all_lines_agree() {
    let tmp = repo(BEFORE, AFTER);
    let mut r = Review::new(diff::load(tmp.path(), &[], false, 3).unwrap());
    let n = r.files[0].hunks[0].lines.len();
    r.decide_lines(0, 0, 0, 1, Decision::Accept);
    assert_eq!(r.decisions[0][0], Decision::Mixed);
    assert_eq!(r.counts(), (0, 0, 1));
    r.decide_lines(0, 0, 0, n - 1, Decision::Accept);
    assert_eq!(r.decisions[0][0], Decision::Accept);
    assert!(r.lines.is_empty());
}

#[test]
fn feedback_numbers_items_shows_ranges_and_partial_rejects() {
    let tmp = repo(BEFORE, AFTER);
    let root = tmp.path();
    let mut r = Review::new(diff::load(root, &[], false, 3).unwrap());
    let d = line(&r, LineKind::Del, "d");
    r.decide_lines(0, 0, d, d, Decision::Reject);
    let (b, big_b) = (line(&r, LineKind::Del, "b"), line(&r, LineKind::Add, "B"));
    r.comments.insert((0, 0, Some(big_b)), "why uppercase?".into());
    r.ranges.insert((0, 0, Some(big_b)), b);
    r.note = "tidy up".into();
    let (md, items) = revu::feedback::render_items(&r, false);
    assert_eq!(items.len(), 2, "{items:?}");
    assert!(md.contains("## 1. Overall note"), "{md}");
    assert!(md.contains("### 2. `f.txt`"), "{md}");
    assert!(md.contains("(some lines)"), "{md}");
    assert!(md.contains("removed line (was L2) to L2"), "{md}");
    // Only the rejected line shows as a change.
    assert!(md.contains("\n-d\n") && md.contains("\n B\n") && !md.contains("\n+B\n"), "{md}");
}

#[test]
fn the_agent_answers_items_and_the_person_sees_them() {
    let tmp = repo(BEFORE, AFTER);
    let root = tmp.path();
    let mut r = Review::new(diff::load(root, &[], false, 3).unwrap());
    r.note = "rename things".into();
    r.comments.insert((0, 0, None), "and this".into());
    let st = apply::write(root, &r, false).unwrap().review.unwrap();
    assert_eq!(st.items.len(), 2);
    let (code, out, err) = revu(root, &["reply", "1", "renamed", "everything"]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("still unanswered: 2"), "{out}");
    assert_eq!(revu(root, &["reply", "3", "nope"]).0, 2);
    let (_, out, _) = revu(root, &["feedback"]);
    assert!(out.contains("## Agent replies") && out.contains("1. Overall note: renamed everything"), "{out}");
    let (_, out, _) = revu(root, &["history"]);
    assert!(out.contains("1/2 replied"), "{out}");
    let (code, _, err) = revu(root, &["feedback", "--done", &st.id]);
    assert_eq!(code, 0);
    assert!(err.contains("1 item(s)"), "{err}");
    // Earlier reviews can still be answered.
    assert_eq!(revu(root, &["reply", "2", "done", "--id", &st.id]).0, 0);
    let (_, out, _) = revu(root, &["feedback", "--id", &st.id]);
    assert!(out.contains("2. `f.txt`") && out.contains(": done"), "{out}");
}

#[test]
fn a_zero_context_hunk_can_be_split() {
    let tmp = repo(BEFORE, AFTER);
    let root = tmp.path();
    let mut r = Review::new(diff::load(root, &[], false, 0).unwrap());
    // Hunk 1 is "-d +new": keep the new line, but keep d too.
    let lines = &r.files[0].hunks[1].lines;
    let d = lines.iter().position(|l| l.kind == LineKind::Del).unwrap();
    let new = lines.iter().position(|l| l.kind == LineKind::Add).unwrap();
    r.decide_lines(0, 1, d, d, Decision::Reject);
    r.decide_lines(0, 1, new, new, Decision::Accept);
    let out = apply::apply(root, &r).unwrap();
    assert!(out.errors.is_empty(), "{:?}", out.errors);
    assert_eq!(fs::read_to_string(root.join("f.txt")).unwrap(), "a\nB\nc\nd\nnew\ne\n");
    assert_eq!(git(root, &["show", ":f.txt"]), "a\nb\nc\nd\nnew\ne\n");
}

#[test]
fn line_decisions_and_ranges_survive_the_draft() {
    let tmp = repo(BEFORE, AFTER);
    let files = diff::load(tmp.path(), &[], false, 3).unwrap();
    let ids = revu::cli::hunk_ids(&files);
    let mut r = Review::new(files.clone());
    r.decide_lines(0, 0, 0, 1, Decision::Reject);
    r.comments.insert((0, 0, Some(3)), "x".into());
    r.ranges.insert((0, 0, Some(3)), 1);
    let d = revu::draft::capture(&r, &ids, "s").unwrap();
    let mut back = Review::new(files);
    revu::draft::restore(&mut back, &ids, &d);
    assert_eq!(back.decisions, r.decisions);
    assert_eq!(back.lines, r.lines);
    assert_eq!(back.ranges, r.ranges);
}
