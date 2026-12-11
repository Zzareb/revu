//! Files that are awkward for a diff tool: binary, not UTF-8, quoted names,
//! broken symlinks, merge conflicts. Run through the real binary.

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
    serde_json::from_str(&out).unwrap_or_else(|e| panic!("bad json from {args:?}: {e}\n{out}"))
}

fn repo() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    git(root, &["init", "-q", "-b", "main"]);
    git(root, &["config", "user.email", "t@example.com"]);
    git(root, &["config", "user.name", "t"]);
    fs::write(root.join("seed.txt"), "seed\n").unwrap();
    git(root, &["add", "."]);
    git(root, &["commit", "-qm", "init"]);
    tmp
}

fn commit_all(root: &Path) {
    git(root, &["add", "-A"]);
    git(root, &["commit", "-qm", "c"]);
}

/// Every file under `.revu/trash/`, relative to its timestamp folder.
fn trashed(root: &Path) -> Vec<(String, Vec<u8>)> {
    let mut out = Vec::new();
    let Ok(stamps) = fs::read_dir(root.join(".revu/trash")) else { return out };
    for stamp in stamps {
        let stamp = stamp.unwrap().path();
        for e in fs::read_dir(&stamp).unwrap() {
            let p = e.unwrap().path();
            let name = p.file_name().unwrap().to_string_lossy().into_owned();
            out.push((name, fs::read(&p).unwrap_or_default()));
        }
    }
    out
}

#[test]
fn rejecting_a_binary_change_keeps_a_copy_in_trash() {
    let tmp = repo();
    let root = tmp.path();
    fs::write(root.join("img.bin"), b"\x00\x01old").unwrap();
    commit_all(root);
    fs::write(root.join("img.bin"), b"\x00\x02new content").unwrap();

    let (code, _, err) = revu(root, &["reject", "--file", "img.bin"]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(fs::read(root.join("img.bin")).unwrap(), b"\x00\x01old");
    assert_eq!(trashed(root), vec![("img.bin".to_string(), b"\x00\x02new content".to_vec())]);
}

#[test]
fn branch_review_rejecting_a_binary_change_keeps_a_copy_in_trash() {
    let tmp = repo();
    let root = tmp.path();
    fs::write(root.join("img.bin"), b"\x00\x01old").unwrap();
    commit_all(root);
    git(root, &["checkout", "-qb", "feature"]);
    fs::write(root.join("img.bin"), b"\x00\x02branch").unwrap();
    commit_all(root);

    let (code, _, err) = revu(root, &["reject", "--base", "main", "--file", "img.bin"]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(fs::read(root.join("img.bin")).unwrap(), b"\x00\x01old");
    assert_eq!(trashed(root), vec![("img.bin".to_string(), b"\x00\x02branch".to_vec())]);
}

#[test]
fn files_that_are_not_utf8_can_be_accepted_and_rejected() {
    let tmp = repo();
    let root = tmp.path();
    fs::write(root.join("latin1.txt"), b"caf\xe9\nline 2\n\n\n\n\n\n\nline 9\n").unwrap();
    commit_all(root);
    fs::write(root.join("latin1.txt"), b"caf\xe9!\nline 2\n\n\n\n\n\n\nLINE 9 \xe9\n").unwrap();

    let list = json(root, &["list", "--json"]);
    let ids: Vec<&str> = list["hunks"].as_array().unwrap().iter().map(|h| h["id"].as_str().unwrap()).collect();
    assert_eq!(ids.len(), 2);
    let (code, _, err) = revu(root, &["accept", ids[0]]);
    assert_eq!(code, 0, "{err}");
    let (code, _, err) = revu(root, &["reject", ids[1]]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(fs::read(root.join("latin1.txt")).unwrap(), b"caf\xe9!\nline 2\n\n\n\n\n\n\nline 9\n");
    let staged = Command::new("git").current_dir(root).args(["show", ":latin1.txt"]).output().unwrap().stdout;
    assert_eq!(staged, b"caf\xe9!\nline 2\n\n\n\n\n\n\nline 9\n");
}

#[test]
fn quoted_file_names_are_read_back_correctly() {
    let tmp = repo();
    let root = tmp.path();
    fs::write(root.join("say \"hi\".txt"), "a\n").unwrap();
    fs::write(root.join("tab\there.txt"), "a\n").unwrap();
    commit_all(root);
    fs::write(root.join("say \"hi\".txt"), "b\n").unwrap();
    fs::write(root.join("tab\there.txt"), "b\n").unwrap();

    let list = json(root, &["list", "--json"]);
    let mut files: Vec<&str> = list["hunks"].as_array().unwrap().iter().map(|h| h["file"].as_str().unwrap()).collect();
    files.sort();
    assert_eq!(files, ["say \"hi\".txt", "tab\there.txt"]);
    let (code, _, err) = revu(root, &["reject", "--file", "say \"hi\".txt"]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(fs::read_to_string(root.join("say \"hi\".txt")).unwrap(), "a\n");
}

#[cfg(unix)]
#[test]
fn rejecting_a_broken_symlink_moves_it_to_trash() {
    let tmp = repo();
    let root = tmp.path();
    std::os::unix::fs::symlink("nowhere", root.join("dangling")).unwrap();

    let (code, _, err) = revu(root, &["reject", "--file", "dangling"]);
    assert_eq!(code, 0, "{err}");
    assert!(fs::symlink_metadata(root.join("dangling")).is_err(), "link should be gone");
    let kept = fs::read_dir(root.join(".revu/trash")).unwrap().next().unwrap().unwrap().path().join("dangling");
    assert_eq!(fs::read_link(kept).unwrap(), Path::new("nowhere"));
}

#[test]
fn a_patch_that_no_longer_applies_is_reported_as_failed() {
    let tmp = repo();
    let root = tmp.path();
    fs::write(root.join("a.txt"), "one\n").unwrap();
    commit_all(root);
    fs::write(root.join("a.txt"), "two\n").unwrap();
    let files = revu::diff::load(root, &[], true, 3).unwrap();
    // The file changes again while the review is open, so the patch no longer applies.
    fs::write(root.join("a.txt"), "three\n").unwrap();
    let mut review = revu::review::Review::new(files);
    review.decide(0, 0, revu::review::Decision::Reject);
    let out = revu::apply::apply(root, &review).unwrap();
    assert_eq!(out.reverted, 0);
    assert_eq!(out.failed, ["a.txt"]);
    assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), "three\n");
}

#[test]
fn merge_conflicts_stop_the_review_with_a_clear_message() {
    let tmp = repo();
    let root = tmp.path();
    git(root, &["checkout", "-qb", "other"]);
    fs::write(root.join("seed.txt"), "theirs\n").unwrap();
    commit_all(root);
    git(root, &["checkout", "-q", "main"]);
    fs::write(root.join("seed.txt"), "ours\n").unwrap();
    commit_all(root);
    let merged = Command::new("git").current_dir(root).args(["merge", "-q", "other"]).output().unwrap();
    assert!(!merged.status.success());

    let (code, _, err) = revu(root, &["list"]);
    assert_eq!(code, 1);
    assert!(err.contains("merge conflicts: seed.txt"), "{err}");
    let st = json(root, &["status", "--json"]);
    assert_eq!(st["changes"]["conflicts"], serde_json::json!(["seed.txt"]));
}

fn numbered(n: usize) -> String {
    (1..=n).map(|i| format!("{i}\n")).collect()
}

#[test]
fn zero_context_hunks_can_be_accepted_and_rejected() {
    let tmp = repo();
    let root = tmp.path();
    fs::write(root.join("f.txt"), numbered(30)).unwrap();
    commit_all(root);
    fs::write(root.join("f.txt"), numbered(30).replace("\n5\n", "\nfive\n").replace("\n20\n", "\ntwenty\n")).unwrap();
    let list = json(root, &["-U0", "list", "--json"]);
    let ids: Vec<&str> = list["hunks"].as_array().unwrap().iter().map(|h| h["id"].as_str().unwrap()).collect();
    assert_eq!(ids.len(), 2);
    let (code, _, err) = revu(root, &["-U0", "reject", ids[0]]);
    assert_eq!(code, 0, "{err}");
    let (code, _, err) = revu(root, &["-U0", "accept", ids[1]]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(fs::read_to_string(root.join("f.txt")).unwrap(), numbered(30).replace("\n20\n", "\ntwenty\n"));
    assert!(git(root, &["diff", "--cached"]).contains("+twenty"));
    assert_eq!(git(root, &["diff"]), "");
}

#[test]
fn rejecting_a_submodule_fails_instead_of_pretending() {
    let tmp = repo();
    let root = tmp.path();
    let sub = root.join("sub-src");
    fs::create_dir(&sub).unwrap();
    git(&sub, &["init", "-q"]);
    git(&sub, &["config", "user.email", "t@example.com"]);
    git(&sub, &["config", "user.name", "t"]);
    for n in ["1", "2"] {
        fs::write(sub.join("s"), n).unwrap();
        git(&sub, &["add", "."]);
        git(&sub, &["commit", "-qm", n]);
    }
    git(root, &["-c", "protocol.file.allow=always", "submodule", "-q", "add", "./sub-src", "sm"]);
    git(root, &["commit", "-qm", "sub"]);
    git(&root.join("sm"), &["checkout", "-q", "HEAD~1"]);
    let list = json(root, &["list", "--json"]);
    let sm: Vec<&Value> = list["hunks"].as_array().unwrap().iter().filter(|h| h["file"] == "sm").collect();
    assert_eq!(sm[0]["kind"], "submodule");
    let (code, _, err) = revu(root, &["reject", "--file", "sm"]);
    assert_eq!(code, 1);
    assert!(err.contains("git submodule update"), "{err}");
    // Accepting stages the new commit pointer.
    let (code, _, err) = revu(root, &["accept", "--file", "sm"]);
    assert_eq!(code, 0, "{err}");
    assert!(git(root, &["diff", "--cached", "--name-only"]).contains("sm"));
}

#[test]
fn a_failed_reject_leaves_accepted_hunks_of_the_file_unstaged() {
    let tmp = repo();
    let root = tmp.path();
    fs::write(root.join("f.txt"), numbered(40)).unwrap();
    commit_all(root);
    let edited = numbered(40).replace("\n3\n", "\nthree\n").replace("\n30\n", "\nthirty\n");
    fs::write(root.join("f.txt"), &edited).unwrap();
    let files = revu::diff::load(root, &[], true, 3).unwrap();
    let mut review = revu::review::Review::new(files);
    review.decide(0, 0, revu::review::Decision::Accept);
    review.decide(0, 1, revu::review::Decision::Reject);
    // The rejected hunk no longer matches the file.
    fs::write(root.join("f.txt"), edited.replace("thirty", "THIRTY")).unwrap();
    let out = revu::apply::apply(root, &review).unwrap();
    assert_eq!(out.failed, vec!["f.txt".to_string()]);
    assert_eq!(out.staged, 0);
    assert_eq!(git(root, &["diff", "--cached"]), "");
}

#[test]
fn nested_repos_symlinks_and_large_files_are_shown_for_what_they_are() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let run = |dir: &std::path::Path, args: &[&str]| {
        let out = std::process::Command::new("git").current_dir(dir).args(args).output().unwrap();
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    };
    run(root, &["init", "-q"]);
    run(root, &["config", "user.email", "t@example.com"]);
    run(root, &["config", "user.name", "t"]);
    std::fs::write(root.join("a.txt"), "a\n").unwrap();
    run(root, &["add", "."]);
    run(root, &["commit", "-qm", "init"]);
    let sub = root.join("sub");
    std::fs::create_dir(&sub).unwrap();
    run(&sub, &["init", "-q"]);
    std::fs::write(sub.join("y"), "y\n").unwrap();
    run(&sub, &["add", "."]);
    run(&sub, &["-c", "user.email=t@e", "-c", "user.name=t", "commit", "-qm", "i"]);
    #[cfg(unix)]
    std::os::unix::fs::symlink("/etc/passwd", root.join("link")).unwrap();
    let big: String = (0..40_000).map(|i| format!("echo line {i}\n")).collect();
    std::fs::write(root.join("big.sh"), big).unwrap();

    let bin = env!("CARGO_BIN_EXE_revu");
    let out = std::process::Command::new(bin).current_dir(root).args(["list", "--json"]).output().unwrap();
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let hunks = v["hunks"].as_array().unwrap();
    let find = |f: &str| hunks.iter().find(|h| h["file"] == f).unwrap_or_else(|| panic!("{f}: {hunks:?}")).clone();
    assert!(find("sub/").to_string().contains("nested git repository"));
    #[cfg(unix)]
    assert!(find("link")["kind"].as_str().unwrap().contains("symlink"));
    assert!(find("big.sh").to_string().contains("first 2000 lines shown"));

    let out = std::process::Command::new(bin).current_dir(root).args(["show", "--file", "big.sh"]).output().unwrap();
    let shown = String::from_utf8_lossy(&out.stdout);
    assert!(
        shown.contains("echo line 1999") && !shown.contains("echo line 2000\n"),
        "{}",
        &shown[..300.min(shown.len())]
    );

    // Neither accepted nor rejected: the nested repository stays as it is.
    let out = std::process::Command::new(bin).current_dir(root).args(["reject", "--file", "sub/"]).output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(sub.join(".git").exists() && sub.join("y").exists());
}
