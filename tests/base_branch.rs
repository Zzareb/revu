//! Branch reviews: `--base <ref>` reviews everything since the branch split off.

use revu::apply;
use revu::diff::{self, Base};
use revu::review::{Decision, Review};
use revu::state;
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
    assert_eq!(code, 0, "revu {args:?}: {err}");
    serde_json::from_str(&out).unwrap()
}

fn numbered(n: usize) -> String {
    (1..=n).map(|i| format!("line {i}\n")).collect()
}

/// main: a.txt, other.txt. feat (checked out): a committed edit in two places of a.txt,
/// a committed new file, and an uncommitted edit. main then moves on separately.
fn repo() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    let r = tmp.path();
    git(r, &["init", "-q", "-b", "main"]);
    git(r, &["config", "user.email", "t@example.com"]);
    git(r, &["config", "user.name", "t"]);
    fs::write(r.join("a.txt"), numbered(40)).unwrap();
    fs::write(r.join("other.txt"), "main\n").unwrap();
    git(r, &["add", "."]);
    git(r, &["commit", "-qm", "init"]);

    git(r, &["checkout", "-qb", "feat"]);
    let edited = numbered(40).replace("line 3\n", "line THREE\n").replace("line 30\n", "line THIRTY\n");
    fs::write(r.join("a.txt"), edited).unwrap();
    fs::write(r.join("feature.rs"), "fn feature() {}\n").unwrap();
    git(r, &["add", "."]);
    git(r, &["commit", "-qm", "feature work"]);
    fs::write(r.join("other.txt"), "main\nuncommitted\n").unwrap();

    // main moves on; this must not show up in the branch review.
    git(r, &["stash", "-q"]);
    git(r, &["checkout", "-q", "main"]);
    fs::write(r.join("only_on_main.txt"), "x\n").unwrap();
    git(r, &["add", "."]);
    git(r, &["commit", "-qm", "main moves"]);
    git(r, &["checkout", "-q", "feat"]);
    git(r, &["stash", "pop", "-q"]);
    tmp
}

fn files(list: &Value) -> Vec<String> {
    list["hunks"].as_array().unwrap().iter().map(|h| h["file"].as_str().unwrap().to_string()).collect()
}

#[test]
fn lists_commits_and_uncommitted_work_since_the_merge_base() {
    let tmp = repo();
    let r = tmp.path();
    // Without --base only the uncommitted edit shows.
    assert_eq!(files(&json(r, &["list", "--json"])), ["other.txt"]);

    let list = json(r, &["list", "--json", "--base", "main"]);
    assert_eq!(files(&list), ["a.txt", "a.txt", "feature.rs", "other.txt"]);

    let st = json(r, &["status", "--json", "--base", "main"]);
    assert_eq!(st["changes"]["hunks"], 4);
    assert_eq!(st["changes"]["base"], "main");

    let (code, _, err) = revu(r, &["list", "--base", "nope"]);
    assert_eq!(code, 1);
    assert!(err.contains("unknown base"), "{err}");
}

#[test]
fn reject_stages_a_revert_and_accept_changes_nothing() {
    let tmp = repo();
    let r = tmp.path();
    let list = json(r, &["list", "--json", "--base", "main"]);
    let id = |i: usize| list["hunks"][i]["id"].as_str().unwrap().to_string();

    let before = git(r, &["status", "--porcelain"]);
    let (code, out, _) = revu(r, &["accept", "--base", "main", &id(0)]);
    assert_eq!(code, 0);
    assert!(out.contains("approved 1 hunk(s)"), "{out}");
    assert_eq!(git(r, &["status", "--porcelain"]), before);

    // Reject the committed "line THIRTY" hunk and the committed new file.
    let (code, out, err) = revu(r, &["reject", "--base", "main", &id(1), "--file", "feature.rs"]);
    assert_eq!(code, 0, "{out}{err}");
    assert!(out.contains("staged as a new change"), "{out}");
    let a = fs::read_to_string(r.join("a.txt")).unwrap();
    assert!(a.contains("line THREE") && a.contains("line 30\n") && !a.contains("THIRTY"));
    assert!(!r.join("feature.rs").exists());
    let staged = git(r, &["diff", "--cached"]);
    assert!(staged.contains("-line THIRTY") && staged.contains("deleted file mode"), "{staged}");
    // The uncommitted edit was untouched and is still unstaged.
    assert!(git(r, &["diff"]).contains("+uncommitted"));

    git(r, &["commit", "-qm", "revert rejected parts"]);
    assert_eq!(files(&json(r, &["list", "--json", "--base", "main"])), ["a.txt", "other.txt"]);
}

#[test]
fn branch_review_feedback_and_state_record_the_base() {
    let tmp = repo();
    let r = tmp.path();
    let base = Base::resolve(r, "main").unwrap();
    assert_eq!(base.branch, "feat");
    let mut review = Review::new(diff::load(r, &base.diff_args(), true, 3).unwrap());
    review.base = Some(base);
    review.decide(0, 0, Decision::Accept);
    review.decide(0, 1, Decision::Reject);
    review.comments.insert((0, 1, None), "keep line 30".into());
    let out = apply::write(r, &review, true).unwrap();
    assert!(out.errors.is_empty(), "{:?}", out.errors);
    assert_eq!((out.staged, out.reverted), (0, 1));

    let st = out.review.unwrap();
    assert_eq!(st.base.as_deref(), Some("main"));
    let md = state::markdown(r, &st).unwrap();
    assert!(md.contains("branch review of `feat` against `main`"), "{md}");
    assert!(md.contains("staged as a new change"));
    assert!(md.contains("keep line 30"));
    let (_, text, _) = revu(r, &["status"]);
    assert!(text.contains("branch review against main"), "{text}");
}

#[test]
fn rejecting_a_committed_hunk_with_uncommitted_edits_on_top_warns_it_is_not_staged() {
    let tmp = tempfile::tempdir().unwrap();
    let r = tmp.path();
    git(r, &["init", "-q", "-b", "main"]);
    git(r, &["config", "user.email", "t@t"]);
    git(r, &["config", "user.name", "t"]);
    fs::write(r.join("f.txt"), "a\nb\nc\n").unwrap();
    git(r, &["add", "."]);
    git(r, &["commit", "-qm", "init"]);
    git(r, &["checkout", "-qb", "feat"]);
    fs::write(r.join("f.txt"), "a\nB\nc\n").unwrap();
    git(r, &["commit", "-qam", "committed"]);
    fs::write(r.join("f.txt"), "a\nBB\nc\n").unwrap();

    let list = json(r, &["list", "--json", "--base", "main"]);
    let id = list["hunks"][0]["id"].as_str().unwrap().to_string();
    let (code, out, err) = revu(r, &["reject", "--base", "main", &id]);
    assert_eq!(code, 0, "{out}{err}");
    assert_eq!(fs::read_to_string(r.join("f.txt")).unwrap(), "a\nb\nc\n");
    assert!(err.contains("not staged") && err.contains("f.txt"), "{err}");

    // The working tree matches the base again; only the index still has the commit's line.
    assert!(files(&json(r, &["list", "--json", "--base", "main"])).is_empty());
    assert!(git(r, &["diff"]).contains("-B"));
}

#[test]
fn global_options_work_before_or_after_the_command() {
    let tmp = repo();
    let r = tmp.path();
    let after = json(r, &["list", "--json", "--base", "main"]);
    assert_eq!(json(r, &["--base", "main", "list", "--json"]), after);
    assert_eq!(json(r, &["-U", "3", "list", "--json"]), json(r, &["list", "--json", "-U", "3"]));

    // TUI-only options are refused with a command instead of silently ignored.
    let (code, _, err) = revu(r, &["--staged", "list"]);
    assert_eq!(code, 1);
    assert!(err.contains("--staged only applies to the interactive reviewer"), "{err}");
}
