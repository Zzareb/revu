use revu::apply;
use revu::diff::{self, FileKind};
use revu::review::{Decision, Review};
use std::fs;
use std::path::Path;
use std::process::Command;

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git").current_dir(dir).args(args).output().unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn numbered(n: usize) -> String {
    (1..=n).map(|i| format!("line {i}\n")).collect()
}

#[test]
fn stages_accepted_reverts_rejected_and_writes_feedback() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    git(root, &["init", "-q"]);
    git(root, &["config", "user.email", "t@example.com"]);
    git(root, &["config", "user.name", "t"]);
    fs::write(root.join("a.txt"), numbered(30)).unwrap();
    fs::write(root.join("gone.txt"), "bye\n").unwrap();
    git(root, &["add", "."]);
    git(root, &["commit", "-qm", "init"]);

    // Two separate hunks in a.txt, a deletion, and two new files.
    let edited = numbered(30).replace("line 2\n", "line TWO\n").replace("line 28\n", "line 28\nadded\n");
    fs::write(root.join("a.txt"), &edited).unwrap();
    fs::remove_file(root.join("gone.txt")).unwrap();
    fs::write(root.join("keep.rs"), "fn main() {}\n").unwrap();
    fs::create_dir(root.join("sub")).unwrap();
    fs::write(root.join("sub/junk.rs"), "// junk\n").unwrap();

    let files = diff::load(root, &[], true, 3).unwrap();
    let idx = |p: &str| files.iter().position(|f| f.path == p).unwrap();
    let (a, gone, keep, junk) = (idx("a.txt"), idx("gone.txt"), idx("keep.rs"), idx("sub/junk.rs"));
    assert_eq!(files[a].hunks.len(), 2);
    assert_eq!(files[gone].kind, FileKind::Deleted);
    assert_eq!(files[junk].kind, FileKind::Untracked);

    let mut r = Review::new(files);
    r.decide(a, 0, Decision::Accept);
    r.decide(a, 1, Decision::Reject);
    r.decide(gone, 0, Decision::Reject);
    r.decide(keep, 0, Decision::Accept);
    r.decide(junk, 0, Decision::Reject);
    r.comments.insert((a, 1, None), "don't add this line".into());
    r.comments.insert((a, 0, Some(2)), "nice rename".into());
    r.note = "Run the tests next time.".into();

    let out = apply::write(root, &r, true).unwrap();
    assert!(out.errors.is_empty(), "{:?}", out.errors);
    assert_eq!((out.staged, out.reverted), (2, 3));

    // Index has the accepted hunk only; worktree lost the rejected one.
    let staged = git(root, &["diff", "--cached", "--name-only"]);
    assert_eq!(staged.lines().collect::<Vec<_>>(), ["a.txt", "keep.rs"]);
    let a_now = fs::read_to_string(root.join("a.txt")).unwrap();
    assert!(a_now.contains("line TWO") && !a_now.contains("added"));
    assert_eq!(git(root, &["diff"]), "", "worktree should equal index");
    assert!(root.join("gone.txt").exists());
    assert!(!root.join("sub/junk.rs").exists());
    assert!(fs::read_dir(root.join(".revu/trash")).unwrap().count() == 1);

    let fb = fs::read_to_string(&out.feedback).unwrap();
    assert!(fb.contains("## 1. Overall note\n\nRun the tests next time."));
    assert!(fb.contains("`a.txt` — lines 26–") && fb.contains("**Reviewer:** don't add this line"));
    assert!(fb.contains("- L2 `line TWO` — nice rename"));
    assert!(fb.contains("+added"));
    assert!(fb.contains("`sub/junk.rs` — new file"));
    assert!(fb.contains("`gone.txt` — file deletion"));

    // .revu is excluded and not offered for review again.
    assert!(!git(root, &["status", "--porcelain"]).contains(".revu"));
    let again = diff::load(root, &[], true, 3).unwrap();
    assert!(again.is_empty(), "{:?}", again.iter().map(|f| &f.path).collect::<Vec<_>>());
}

#[test]
fn improve_leaves_the_change_in_place_unstaged_and_asks_the_agent_to_revise_it() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    git(root, &["init", "-q"]);
    git(root, &["config", "user.email", "t@example.com"]);
    git(root, &["config", "user.name", "t"]);
    fs::write(root.join("a.txt"), numbered(30)).unwrap();
    git(root, &["add", "."]);
    git(root, &["commit", "-qm", "init"]);
    let edited = numbered(30).replace("line 2\n", "line TWO\n").replace("line 28\n", "line 28\nslow loop\n");
    fs::write(root.join("a.txt"), &edited).unwrap();
    fs::write(root.join("new.rs"), "fn draft() {}\n").unwrap();

    let files = diff::load(root, &[], true, 3).unwrap();
    let idx = |p: &str| files.iter().position(|f| f.path == p).unwrap();
    let (a, new) = (idx("a.txt"), idx("new.rs"));
    let mut r = Review::new(files);
    r.decide(a, 0, Decision::Accept);
    r.decide(a, 1, Decision::Improve);
    r.decide(new, 0, Decision::Improve);
    r.comments.insert((a, 1, None), "use an index instead".into());
    assert_eq!(r.counts(), (1, 2, 0));
    assert_eq!(r.improve_count(), 2);

    let out = apply::write(root, &r, true).unwrap();
    assert!(out.errors.is_empty(), "{:?}", out.errors);
    assert_eq!((out.staged, out.reverted), (1, 0));
    // The accepted hunk is staged; the one to improve is still in the working tree, unstaged.
    assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), edited);
    assert!(git(root, &["diff", "--cached"]).contains("+line TWO"));
    assert!(!git(root, &["diff", "--cached"]).contains("slow loop"));
    assert!(git(root, &["diff"]).contains("+slow loop"));
    assert!(root.join("new.rs").exists(), "a new file to improve is not trashed");
    assert!(!root.join(".revu/trash").exists());

    let fb = fs::read_to_string(&out.feedback).unwrap();
    assert!(fb.contains("1 accepted, 2 rejected (2 to improve), 0 pending"), "{fb}");
    assert!(fb.contains("## Changes to improve (left in place)"), "{fb}");
    assert!(fb.contains("**Reviewer:** use an index instead") && fb.contains("+slow loop"), "{fb}");
    assert!(fb.contains("`new.rs` — new file") && fb.contains("_No note given"), "{fb}");
    assert!(!fb.contains("## Rejected changes"), "{fb}");

    let st = revu::state::load(root).unwrap().unwrap();
    assert_eq!((st.rejected, st.improve), (2, 2));
    assert!(st.items.iter().all(|t| t.ends_with("to improve")), "{:?}", st.items);
    assert!(st.comments.iter().any(|c| c.body.starts_with("**To improve.** use an index")), "{:?}", st.comments);
    let doc = revu::export::document(root, None).unwrap();
    assert_eq!(doc.counts.improve, 2);
}
