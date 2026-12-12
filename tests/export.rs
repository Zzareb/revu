//! revu export --format json / html, and the JSON Schema of the JSON document.

use revu::apply;
use revu::diff::{self, Base};
use revu::review::{Decision, Review};
use serde_json::Value;
use std::fs;
use std::path::Path;
use std::process::Command;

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

/// A branch review of a.txt: one hunk accepted with a comment, one rejected
/// with a comment that holds HTML, an overall note, and a reply to item 2.
fn reviewed_repo() -> (tempfile::TempDir, String) {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    git(root, &["init", "-q", "-b", "main"]);
    git(root, &["config", "user.email", "t@example.com"]);
    git(root, &["config", "user.name", "t"]);
    fs::write(root.join("a.txt"), "1\n2\n3\n4\n5\n6\n7\n8\n9\n10\n").unwrap();
    git(root, &["add", "."]);
    git(root, &["commit", "-qm", "init"]);
    git(root, &["checkout", "-qb", "feature"]);
    fs::write(root.join("a.txt"), "1\nTWO\n3\n4\n5\n6\n7\n8\n<b>NINE</b>\n10\n").unwrap();
    git(root, &["commit", "-qam", "work"]);
    let base = Base::resolve(root, "main").unwrap();
    let mut r = Review::new(diff::load(root, &base.diff_args(), true, 1).unwrap());
    r.base = Some(base);
    r.decide(0, 0, Decision::Accept);
    r.decide(0, 1, Decision::Reject);
    let nine = r.files[0].hunks[1].lines.iter().position(|l| l.text.contains("NINE")).unwrap();
    r.comments.insert((0, 1, Some(nine)), "no <script>alert(1)</script> here".into());
    r.comments.insert((0, 0, None), "fine".into());
    r.note = "Looks good otherwise.".into();
    let st = apply::write(root, &r, true).unwrap().review.unwrap();
    let (code, _, err) = revu(root, &["reply", "2", "kept 9 & reverted"]);
    assert_eq!(code, 0, "{err}");
    (tmp, st.id)
}

/// Checks `v` against the parts of JSON Schema that docs/review.schema.json
/// uses: type, const, enum, required, properties, items. Also fails on a
/// property the schema does not describe, so the schema cannot fall behind.
fn check(schema: &Value, v: &Value, at: &str) {
    if let Some(c) = schema.get("const") {
        assert_eq!(v, c, "{at}");
    }
    if let Some(e) = schema.get("enum") {
        assert!(e.as_array().unwrap().contains(v), "{at}: {v} not in {e}");
    }
    if let Some(t) = schema.get("type") {
        let types: Vec<&str> = match t {
            Value::String(s) => vec![s.as_str()],
            Value::Array(a) => a.iter().map(|x| x.as_str().unwrap()).collect(),
            _ => panic!("{at}: bad type"),
        };
        let ok = types.iter().any(|t| match *t {
            "object" => v.is_object(),
            "array" => v.is_array(),
            "string" => v.is_string(),
            "integer" => v.is_u64() || v.is_i64(),
            "boolean" => v.is_boolean(),
            "null" => v.is_null(),
            _ => panic!("{at}: unknown type {t}"),
        });
        assert!(ok, "{at}: {v} is not {types:?}");
    }
    if let (Some(props), Some(obj)) = (schema.get("properties"), v.as_object()) {
        for r in schema.get("required").and_then(Value::as_array).into_iter().flatten() {
            assert!(obj.contains_key(r.as_str().unwrap()), "{at}: missing {r}");
        }
        for (k, val) in obj {
            let sub = props.get(k).unwrap_or_else(|| panic!("{at}: {k} is not in the schema"));
            check(sub, val, &format!("{at}.{k}"));
        }
    }
    if let (Some(items), Some(arr)) = (schema.get("items"), v.as_array()) {
        for (i, x) in arr.iter().enumerate() {
            check(items, x, &format!("{at}[{i}]"));
        }
    }
}

#[test]
fn json_export_follows_its_schema() {
    let (tmp, id) = reviewed_repo();
    let root = tmp.path();
    let (code, out, err) = revu(root, &["export", "--format", "json"]);
    assert_eq!(code, 0, "{err}");
    let v: Value = serde_json::from_str(&out).unwrap();
    let (_, schema, _) = revu(root, &["export", "--schema"]);
    let schema: Value = serde_json::from_str(&schema).unwrap();
    assert_eq!(schema, serde_json::from_str::<Value>(revu::export::SCHEMA).unwrap());
    check(&schema, &v, "$");
    assert_eq!(v["$schema"], schema["$id"]);
    assert_eq!(v["schema_version"], 1);
    assert_eq!(v["id"], id.as_str());
    assert_eq!(v["status"], "open");
    assert_eq!(v["base"], "main");
    assert_eq!(v["counts"]["accepted"], 1);
    assert_eq!(v["counts"]["rejected"], 1);
    assert_eq!(v["note"], "Looks good otherwise.");
    let items = v["items"].as_array().unwrap();
    assert_eq!(items[0]["title"], "Overall note");
    assert_eq!(items[1]["reply"], "kept 9 & reverted");
    assert!(items[0]["reply"].is_null());
    let nine =
        v["comments"].as_array().unwrap().iter().find(|c| c["body"].as_str().unwrap().contains("script")).unwrap();
    assert_eq!((nine["side"].as_str(), nine["line"].as_u64()), (Some("RIGHT"), Some(9)));
    assert_eq!(v["files"][0]["path"], "a.txt");
    assert!(v["markdown"].as_str().unwrap().starts_with("# Code review feedback"));

    // Done and changed since: still follows the schema.
    revu(root, &["feedback"]);
    assert_eq!(revu(root, &["feedback", "--done", &id]).0, 0);
    fs::write(root.join("a.txt"), "changed\n").unwrap();
    let (_, out, _) = revu(root, &["export", "--format", "json", "--id", &id]);
    let v: Value = serde_json::from_str(&out).unwrap();
    check(&schema, &v, "$");
    assert_eq!(v["status"], "done");
    assert!(v["done_at"].is_u64());
    assert_eq!(v["files"][0]["changed_since"], true);
}

#[test]
fn html_export_is_one_escaped_self_contained_page() {
    let (tmp, id) = reviewed_repo();
    let root = tmp.path();
    let (code, html, err) = revu(root, &["export", "--format", "html"]);
    assert_eq!(code, 0, "{err}");
    assert!(html.starts_with("<!DOCTYPE html>") && html.trim_end().ends_with("</html>"));
    assert!(html.contains(&format!("<title>Code review {id}</title>")));
    // Nothing loaded from elsewhere: the page works offline and as an attachment.
    for outside in ["<script", "<link", "src=", "@import", "url("] {
        assert!(!html.contains(outside), "{outside} in the page");
    }
    assert!(html.contains("no &lt;script&gt;alert(1)&lt;/script&gt; here"), "{html}");
    assert!(html.contains("<span class=\"a\">+&lt;b&gt;NINE&lt;/b&gt;</span>"), "{html}");
    assert!(html.contains("Looks good otherwise."));
    assert!(html.contains("kept 9 &amp; reverted") && html.contains("1/3 answered"), "{html}");
    assert!(html.contains("branch review against <code>main</code>"));
    // The instructions for the agent are not for the people reading the page.
    assert!(!html.contains("revu feedback --done") && !html.contains("revu reply"), "{html}");

    let file = root.join("out.html");
    let (code, out, err) = revu(root, &["export", "--format", "html", "--id", &id, "-o", "out.html"]);
    assert_eq!(code, 0, "{err}");
    assert!(out.is_empty() && err.contains("out.html"), "{err}");
    assert_eq!(fs::read_to_string(file).unwrap(), html);
}

#[test]
fn export_rejects_options_of_the_other_formats() {
    let (tmp, _) = reviewed_repo();
    let root = tmp.path();
    let (code, _, err) = revu(root, &["export", "--format", "json", "--pr", "3"]);
    assert_eq!(code, 1);
    assert!(err.contains("--format github"), "{err}");
    let (code, _, err) = revu(root, &["export", "--id", "1", "--dry-run"]);
    assert_eq!(code, 1);
    assert!(err.contains("--format json and html"), "{err}");
    let (code, _, err) = revu(root, &["export", "--format", "json", "--id", "999"]);
    assert_ne!(code, 0);
    assert!(!err.is_empty());
}

#[test]
fn export_without_a_review_says_so() {
    let tmp = tempfile::tempdir().unwrap();
    git(tmp.path(), &["init", "-q"]);
    let (code, _, err) = revu(tmp.path(), &["export", "--format", "html"]);
    assert_eq!(code, 1);
    assert!(err.contains("no review has been written yet"), "{err}");
}
