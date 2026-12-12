//! `revu web`: the server's security checks, through the real binary and raw HTTP.
#![cfg(feature = "web")]

use serde_json::Value;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::process::{Child, Command, Stdio};

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git").current_dir(dir).args(args).output().unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
}

fn repo() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    git(root, &["init", "-q"]);
    git(root, &["config", "user.email", "t@example.com"]);
    git(root, &["config", "user.name", "t"]);
    fs::write(root.join("a.txt"), "one\ntwo\n").unwrap();
    git(root, &["add", "."]);
    git(root, &["commit", "-qm", "init"]);
    fs::write(root.join("a.txt"), "one\nTWO\n").unwrap();
    // A name that would run as script if the page inserted it as HTML.
    fs::write(root.join("<img src=x onerror=alert(1)>.txt"), "x\n").unwrap();
    tmp
}

struct Server {
    child: Child,
    _out: BufReader<std::process::ChildStdout>,
    port: u16,
    code: String,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Start `revu web` and read the link it prints.
fn start(dir: &Path, extra: &[&str]) -> Server {
    let mut child = Command::new(env!("CARGO_BIN_EXE_revu"))
        .current_dir(dir)
        .args(["web", "--no-open"])
        .args(extra)
        .env("XDG_CONFIG_HOME", dir.join(".no-config"))
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut line = String::new();
    let mut out = BufReader::new(child.stdout.take().unwrap());
    out.read_line(&mut line).unwrap();
    let url = line.split_whitespace().last().unwrap_or_else(|| panic!("no link in {line:?}")).to_string();
    let rest = url.strip_prefix("http://127.0.0.1:").unwrap_or_else(|| panic!("not loopback: {url}"));
    let (port, code) = rest.split_once("/#code=").unwrap();
    Server { child, _out: out, port: port.parse().unwrap(), code: code.to_string() }
}

/// Send one HTTP/1.1 request; returns (status, headers, body).
fn send(port: u16, method: &str, path: &str, headers: &[(&str, &str)], body: &str) -> (u16, String, String) {
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    let mut req = format!("{method} {path} HTTP/1.1\r\nConnection: close\r\nContent-Length: {}\r\n", body.len());
    if !headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("host")) {
        req.push_str(&format!("Host: 127.0.0.1:{port}\r\n"));
    }
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    req.push_str("\r\n");
    req.push_str(body);
    s.write_all(req.as_bytes()).unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).unwrap();
    let (head, body) = out.split_once("\r\n\r\n").unwrap_or((&out, ""));
    let status = head.split_whitespace().nth(1).unwrap().parse().unwrap();
    (status, head.to_ascii_lowercase(), body.to_string())
}

fn origin(port: u16) -> String {
    format!("http://127.0.0.1:{port}")
}

/// Swap the launch code for the token, as the page does.
fn login(s: &Server) -> String {
    let o = origin(s.port);
    let (st, _, body) = send(
        s.port,
        "POST",
        "/api/v1/session",
        &[("Origin", &o), ("Content-Type", "application/json")],
        &format!(r#"{{"code":"{}"}}"#, s.code),
    );
    assert_eq!(st, 200, "{body}");
    let v: Value = serde_json::from_str(&body).unwrap();
    v["token"].as_str().unwrap().to_string()
}

#[test]
fn the_page_and_api_need_the_token_and_the_right_host() {
    let tmp = repo();
    let s = start(tmp.path(), &[]);
    let p = s.port;

    // The page itself holds no data and loads without a token, with strict headers.
    let (st, head, body) = send(p, "GET", "/", &[], "");
    assert_eq!(st, 200);
    assert!(body.contains("/app.js"));
    assert!(head.contains("content-security-policy: default-src 'none'; script-src 'self'"), "{head}");
    assert!(head.contains("x-content-type-options: nosniff"));
    assert!(head.contains("x-frame-options: deny"));
    let (_, _, js) = send(p, "GET", "/app.js", &[], "");
    assert!(!js.contains("innerHTML"), "the page must never insert HTML");

    // No token, a wrong token: refused.
    assert_eq!(send(p, "GET", "/api/v1/files", &[], "").0, 401);
    assert_eq!(send(p, "GET", "/api/v1/files", &[("Authorization", "Bearer nope")], "").0, 401);

    let token = login(&s);
    let auth = format!("Bearer {token}");
    let (st, head, body) = send(p, "GET", "/api/v1/files", &[("Authorization", &auth)], "");
    assert_eq!(st, 200, "{body}");
    assert!(head.contains("cache-control: no-store"));
    let v: Value = serde_json::from_str(&body).unwrap();
    let paths: Vec<&str> = v["files"].as_array().unwrap().iter().map(|f| f["path"].as_str().unwrap()).collect();
    assert!(paths.contains(&"a.txt"), "{paths:?}");
    let (st, _, body) = send(p, "GET", "/api/v1/review", &[("Authorization", &auth)], "");
    assert_eq!(st, 200);
    assert_eq!(serde_json::from_str::<Value>(&body).unwrap()["changes"]["files"], 2);

    // A file's hunks: highlighted pieces, line numbers and the agent's note, as data (never HTML).
    let (st, _, body) = send(p, "GET", "/api/v1/files/0/hunks", &[("Authorization", &auth)], "");
    assert_eq!(st, 200, "{body}");
    let f: Value = serde_json::from_str(&body).unwrap();
    let h = &f["hunks"][0];
    assert_eq!(h["id"].as_str().unwrap().len(), 8);
    let lines = h["lines"].as_array().unwrap();
    assert!(lines.iter().any(|l| l["kind"] == "+" && l["new"] == 2), "{h}");
    let text: String = lines
        .iter()
        .filter(|l| l["kind"] == "+")
        .flat_map(|l| l["spans"].as_array().unwrap().iter().map(|s| s[1].as_str().unwrap().to_string()))
        .collect();
    assert_eq!(text, "TWO");
    assert_eq!(send(p, "GET", "/api/v1/files/99/hunks", &[("Authorization", &auth)], "").0, 404);
    assert_eq!(send(p, "GET", "/api/v1/files/0/hunks", &[], "").0, 401);

    // localhost and the IP both work; any domain name is refused, even with the token (DNS rebinding).
    let lh = format!("localhost:{p}");
    assert_eq!(send(p, "GET", "/api/v1/files", &[("Host", &lh), ("Authorization", &auth)], "").0, 200);
    for host in [format!("evil.example:{p}"), format!("127.0.0.1.nip.io:{p}"), "127.0.0.1:1".into(), String::new()] {
        let (st, _, _) = send(p, "GET", "/api/v1/files", &[("Host", &host), ("Authorization", &auth)], "");
        assert_eq!(st, 421, "host {host:?}");
    }
    assert_eq!(send(p, "GET", "/", &[("Host", &format!("evil.example:{p}"))], "").0, 421);
}

#[test]
fn the_launch_code_works_once_and_other_sites_cannot_post() {
    let tmp = repo();
    let s = start(tmp.path(), &[]);
    let p = s.port;
    let o = origin(p);
    let json = [("Origin", o.as_str()), ("Content-Type", "application/json")];
    let body = format!(r#"{{"code":"{}"}}"#, s.code);

    // A wrong code does not burn the right one.
    assert_eq!(send(p, "POST", "/api/v1/session", &json, r#"{"code":"guess"}"#).0, 401);
    // Another site posting the right code: no Origin match.
    let evil = [("Origin", "http://evil.example"), ("Content-Type", "application/json")];
    assert_eq!(send(p, "POST", "/api/v1/session", &evil, &body).0, 403);
    assert_eq!(send(p, "POST", "/api/v1/session", &[("Content-Type", "application/json")], &body).0, 403);
    // A plain form post (no preflight in browsers) is refused.
    let form = [("Origin", o.as_str()), ("Content-Type", "application/x-www-form-urlencoded")];
    assert_eq!(send(p, "POST", "/api/v1/session", &form, &format!("code={}", s.code)).0, 415);
    // No CORS: preflights are refused and never answered with Access-Control headers.
    let (st, head, _) = send(p, "OPTIONS", "/api/v1/session", &[("Origin", "http://evil.example")], "");
    assert_eq!(st, 405);
    assert!(!head.contains("access-control-allow"));

    let token = login(&s);
    assert_eq!(token.len(), 64);
    // The code is used up.
    assert_eq!(send(p, "POST", "/api/v1/session", &json, &body).0, 401);
}

#[test]
fn only_loopback_without_allow_remote() {
    let tmp = repo();
    let out = Command::new(env!("CARGO_BIN_EXE_revu"))
        .current_dir(tmp.path())
        .args(["web", "--no-open", "--host", "0.0.0.0"])
        .env("XDG_CONFIG_HOME", tmp.path().join(".no-config"))
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("--allow-remote"));

    // A repository's .revu.toml cannot open the server to the network.
    fs::write(tmp.path().join(".revu.toml"), "[web]\nhost = \"0.0.0.0\"\nallow_remote = true\n").unwrap();
    git(tmp.path(), &["add", ".revu.toml"]);
    git(tmp.path(), &["commit", "-qm", "web settings"]);
    let s = start(tmp.path(), &[]);
    assert!(s.port > 0);
}

fn api(s: &Server, token: &str, method: &str, path: &str, body: &str) -> (u16, Value) {
    let o = origin(s.port);
    let auth = format!("Bearer {token}");
    let mut h = vec![("Authorization", auth.as_str()), ("Origin", o.as_str())];
    if method != "GET" {
        h.push(("Content-Type", "application/json"));
    }
    let (st, _, b) = send(s.port, method, &format!("/api/v1/{path}"), &h, body);
    (st, serde_json::from_str(&b).unwrap_or(Value::Null))
}

fn git_out(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git").current_dir(dir).args(args).output().unwrap();
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[test]
fn decide_comment_undo_and_write_the_review() {
    let tmp = repo();
    let root = tmp.path();
    let s = start(root, &[]);
    let t = login(&s);

    let (st, files) = api(&s, &t, "GET", "files", "");
    assert_eq!(st, 200);
    let a = files["files"].as_array().unwrap().iter().position(|f| f["path"] == "a.txt").unwrap();
    let (_, f) = api(&s, &t, "GET", &format!("files/{a}/hunks"), "");
    let id = f["hunks"][0]["id"].as_str().unwrap().to_string();
    assert_eq!(f["hunks"][0]["decision"], "pending");

    // Bad input is refused without changing anything.
    assert_eq!(api(&s, &t, "PUT", &format!("hunks/{id}/decision"), r#"{"decision":"maybe"}"#).0, 400);
    assert_eq!(api(&s, &t, "PUT", "hunks/zzzz/decision", r#"{"decision":"accept"}"#).0, 404);
    assert_eq!(api(&s, &t, "PUT", &format!("hunks/{id}/decision"), r#"{"decision":"accept","lines":[0,99]}"#).0, 400);

    // Accept, then undo, then reject with a comment.
    let (st, out) = api(&s, &t, "PUT", &format!("hunks/{id}/decision"), r#"{"decision":"accept"}"#);
    assert_eq!(st, 200, "{out}");
    assert_eq!(out["hunk"]["decision"], "accept");
    assert_eq!(out["summary"]["accepted"], 1);
    let (_, out) = api(&s, &t, "POST", "undo", "{}");
    assert_eq!(out["undone"], true);
    assert_eq!(out["summary"]["accepted"], 0);
    // Improve (reject, keep in place) is a decision of its own, undone the same way.
    let (st, out) = api(&s, &t, "PUT", &format!("hunks/{id}/decision"), r#"{"decision":"improve"}"#);
    assert_eq!(st, 200, "{out}");
    assert_eq!(out["hunk"]["decision"], "improve");
    assert_eq!((out["summary"]["rejected"].as_u64(), out["summary"]["improve"].as_u64()), (Some(1), Some(1)));
    api(&s, &t, "POST", "undo", "{}");
    let (st, out) = api(&s, &t, "PUT", &format!("hunks/{id}/comment"), r#"{"text":"keep two lowercase","line":1}"#);
    assert_eq!(st, 200, "{out}");
    assert_eq!(out["hunk"]["comments"][0]["text"], "keep two lowercase");
    api(&s, &t, "PUT", &format!("hunks/{id}/decision"), r#"{"decision":"reject"}"#);
    // The rest of the review: the other file is accepted, the commented hunk keeps its decision.
    let (_, out) = api(&s, &t, "POST", "decisions", r#"{"scope":"rest_of_review","decision":"accept"}"#);
    assert_eq!((out["summary"]["accepted"].as_u64(), out["summary"]["rejected"].as_u64()), (Some(1), Some(1)));
    let (_, out) = api(&s, &t, "PUT", "note", r#"{"text":"thanks"}"#);
    assert_eq!(out["summary"]["note"], "thanks");

    // The draft is on disk, shared with the TUI.
    assert!(root.join(".revu/draft.json").exists() || root.join(".revu").read_dir().unwrap().count() > 0);

    // The preview: a page for people made from the decisions so far, writing nothing.
    assert_eq!(
        send(
            s.port,
            "POST",
            "/api/v1/preview",
            &[("Origin", &origin(s.port)), ("Content-Type", "application/json")],
            "{}"
        )
        .0,
        401
    );
    let (st, link) = api(&s, &t, "POST", "preview", "{}");
    assert_eq!(st, 200, "{link}");
    let (st, head, page) = send(s.port, "GET", link["url"].as_str().unwrap(), &[], "");
    assert_eq!(st, 200, "{page}");
    assert!(head.contains("style-src 'unsafe-inline'") && !head.contains("script-src"), "{head}");
    for want in [
        "✓ 1 accepted",
        "✗ 1 changes requested",
        "○ 0 undecided",
        "Changes requested (1)",
        "keep two lowercase",
        "thanks",
    ] {
        assert!(page.contains(want), "{want}: {page}");
    }
    assert!(page.contains("&lt;img src=x onerror=alert(1)&gt;.txt") && !page.contains("<img"), "{page}");
    assert!(!page.contains("agent"), "the preview is for people: {page}");
    assert!(!root.join(".revu/feedback.md").exists(), "the preview writes nothing");

    let (st, out) = api(&s, &t, "POST", "submit", "{}");
    assert_eq!(st, 200, "{out}");
    assert_eq!(out["summary"]["dirty"], false, "nothing new to write after writing");
    let r = &out["result"];
    assert_eq!((r["staged"].as_u64(), r["reverted"].as_u64()), (Some(1), Some(1)), "{r}");
    assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), "one\ntwo\n");
    assert!(git_out(root, &["diff", "--cached", "--name-only"]).contains("onerror"));
    let feedback = fs::read_to_string(root.join(".revu/feedback.md")).unwrap();
    assert!(feedback.contains("keep two lowercase") && feedback.contains("thanks"), "{feedback}");
}

#[test]
fn a_file_changed_on_disk_is_refused_until_reload() {
    let tmp = repo();
    let root = tmp.path();
    let s = start(root, &[]);
    let t = login(&s);
    let (_, files) = api(&s, &t, "GET", "files", "");
    let a = files["files"].as_array().unwrap().iter().position(|f| f["path"] == "a.txt").unwrap();
    let (_, f) = api(&s, &t, "GET", &format!("files/{a}/hunks"), "");
    let id = f["hunks"][0]["id"].as_str().unwrap().to_string();
    std::thread::sleep(std::time::Duration::from_millis(20));
    fs::write(root.join("a.txt"), "one\nTWO\nthree\n").unwrap();
    let (st, out) = api(&s, &t, "PUT", &format!("hunks/{id}/decision"), r#"{"decision":"reject"}"#);
    assert_eq!(st, 409, "{out}");
    assert_eq!(out["error"]["code"], "stale");
    let (st, _) = api(&s, &t, "POST", "reload", "{}");
    assert_eq!(st, 200);
    let (_, f) = api(&s, &t, "GET", &format!("files/{a}/hunks"), "");
    let id = f["hunks"][0]["id"].as_str().unwrap().to_string();
    assert_eq!(api(&s, &t, "PUT", &format!("hunks/{id}/decision"), r#"{"decision":"reject"}"#).0, 200);
}

#[test]
fn one_interactive_review_at_a_time() {
    let tmp = repo();
    let _s = start(tmp.path(), &[]);
    let out = Command::new(env!("CARGO_BIN_EXE_revu"))
        .current_dir(tmp.path())
        .args(["web", "--no-open"])
        .env("XDG_CONFIG_HOME", tmp.path().join(".no-config"))
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("another review is open"), "{out:?}");
}

#[test]
fn events_report_the_agents_edits_and_history_lists_reviews() {
    let tmp = repo();
    let root = tmp.path();
    let s = start(root, &[]);
    let t = login(&s);
    // Without `since`: the current fingerprint, right away.
    let (st, ev) = api(&s, &t, "GET", "events", "");
    assert_eq!(st, 200);
    let fp = ev["fingerprint"].as_str().unwrap().to_string();
    assert!(!fp.is_empty() && ev["changed"] == false);
    // An edit is reported within a few seconds.
    fs::write(root.join("b.txt"), "new\n").unwrap();
    let started = std::time::Instant::now();
    let (_, ev) = api(&s, &t, "GET", &format!("events?since={fp}"), "");
    assert_eq!(ev["changed"], true, "{ev}");
    assert!(started.elapsed() < std::time::Duration::from_secs(20));

    let (_, list) = api(&s, &t, "GET", "reviews", "");
    assert_eq!(list["reviews"].as_array().unwrap().len(), 0);
    // `t`: the next color theme, or one by name.
    let (st, th) = api(&s, &t, "POST", "theme", "{}");
    assert_eq!(st, 200);
    assert_ne!(th["name"], "OneHalfDark");
    assert_eq!(api(&s, &t, "POST", "theme", r#"{"name":"GitHub"}"#).1["name"], "GitHub");
    assert_eq!(api(&s, &t, "POST", "theme", r#"{"name":"nope"}"#).0, 400);
    assert_eq!(api(&s, &t, "GET", "reviews/123", "").0, 404);
    api(&s, &t, "POST", "decisions", r#"{"scope":"rest_of_review","decision":"accept"}"#);
    let (st, out) = api(&s, &t, "POST", "submit", "{}");
    assert_eq!(st, 200, "{out}");
    let id = out["result"]["review"].as_str().unwrap().to_string();
    let (_, list) = api(&s, &t, "GET", "reviews", "");
    assert_eq!(list["reviews"][0]["id"], id.as_str());
    let (st, one) = api(&s, &t, "GET", &format!("reviews/{id}"), "");
    assert_eq!(st, 200);
    assert!(one["markdown"].as_str().unwrap().contains("Code review feedback"));

    // Export: a token-checked POST gives a link with its own code; the link serves the review read-only.
    assert_eq!(api(&s, &t, "POST", &format!("reviews/{id}/export"), r#"{"format":"xml"}"#).0, 400);
    assert_eq!(api(&s, &t, "POST", &format!("reviews/{id}/export"), r#"{"format":"json"}"#).0, 200);
    let (st, _, _) = send(
        s.port,
        "POST",
        &format!("/api/v1/reviews/{id}/export"),
        &[("Origin", &origin(s.port)), ("Content-Type", "application/json")],
        r#"{"format":"json"}"#,
    );
    assert_eq!(st, 401, "export links need the token");
    let (_, link) = api(&s, &t, "POST", &format!("reviews/{id}/export"), r#"{"format":"json"}"#);
    let url = link["url"].as_str().unwrap();
    assert!(url.starts_with("/export/") && !url.contains(&t), "{url}");
    let (st, head, body) = send(s.port, "GET", url, &[], "");
    assert_eq!(st, 200, "{body}");
    assert!(head.to_lowercase().contains("application/json"), "{head}");
    let doc: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(doc["id"], id.as_str());
    let (_, link) = api(&s, &t, "POST", &format!("reviews/{id}/export"), r#"{"format":"html"}"#);
    let (st, head, body) = send(s.port, "GET", link["url"].as_str().unwrap(), &[], "");
    assert_eq!(st, 200);
    assert!(head.contains("style-src 'unsafe-inline'") && !head.contains("script-src"), "{head}");
    assert!(body.starts_with("<!DOCTYPE html>") && body.contains(&id), "{body}");
    assert_eq!(send(s.port, "GET", "/export/0123abcd", &[], "").0, 404);
}

#[test]
fn fingerprints_can_run_at_the_same_time() {
    // The web watcher, the agent's `revu feedback` and a submit used to share one temp index.
    let tmp = repo();
    let root = tmp.path().to_path_buf();
    let first = revu::state::fingerprint(&root).unwrap();
    let threads: Vec<_> = (0..8)
        .map(|_| {
            let r = root.clone();
            std::thread::spawn(move || (0..10).map(|_| revu::state::fingerprint(&r).unwrap()).collect::<Vec<_>>())
        })
        .collect();
    for t in threads {
        let got = t.join().unwrap();
        assert!(got.iter().all(|fp| *fp == first), "{first} vs {got:?}");
    }
    let left: Vec<_> = fs::read_dir(root.join(".revu")).unwrap().flatten().map(|e| e.file_name()).collect();
    assert!(!left.iter().any(|n| n.to_string_lossy().starts_with("fingerprint")), "{left:?}");
}

#[test]
fn theme_files_wrong_codes_and_stale_files_in_bulk() {
    let tmp = repo();
    let root = tmp.path();
    let s = start(root, &[]);
    let o = origin(s.port);
    let json = [("Origin", o.as_str()), ("Content-Type", "application/json")];
    let (_, _, body) = send(s.port, "POST", "/api/v1/session", &json, r#"{"code":"guess"}"#);
    assert!(body.contains("wrong launch code"), "{body}");
    let t = login(&s);
    // Only listed theme names: a path would read any file.
    let (st, out) = api(&s, &t, "POST", "theme", r#"{"name":"/etc/passwd"}"#);
    assert_eq!(st, 400, "{out}");
    assert_eq!(api(&s, &t, "POST", "theme", r#"{"name":"x.tmTheme"}"#).0, 400);
    assert_eq!(api(&s, &t, "POST", "theme", "{}").0, 200);

    let (_, files) = api(&s, &t, "GET", "files", "");
    let a = files["files"].as_array().unwrap().iter().position(|f| f["path"] == "a.txt").unwrap();
    let (_, f) = api(&s, &t, "GET", &format!("files/{a}/hunks"), "");
    let id = f["hunks"][0]["id"].as_str().unwrap().to_string();
    std::thread::sleep(std::time::Duration::from_millis(20));
    fs::write(root.join("a.txt"), "one\nTWO\nthree\n").unwrap();
    // Comments and decisions on the whole file check the file too.
    let (st, _) = api(&s, &t, "PUT", &format!("hunks/{id}/comment"), r#"{"text":"x"}"#);
    assert_eq!(st, 409);
    let body = format!(r#"{{"scope":"file","file":{a},"decision":"accept"}}"#);
    assert_eq!(api(&s, &t, "POST", "decisions", &body).0, 409);
    // The rest of the review skips the changed file and says so.
    let (st, out) = api(&s, &t, "POST", "decisions", r#"{"scope":"rest_of_review","decision":"accept"}"#);
    assert_eq!(st, 200, "{out}");
    assert_eq!(out["skipped"], serde_json::json!(["a.txt"]));
    let st = &out["summary"]["files"][a];
    assert_eq!(st["pending"], st["hunks"], "{out}");
}

#[test]
fn ctrl_c_stops_at_once_with_a_page_waiting() {
    let tmp = repo();
    let root = tmp.path();
    let mut s = start(root, &[]);
    let t = login(&s);
    let (_, ev) = api(&s, &t, "GET", "events", "");
    let fp = ev["fingerprint"].as_str().unwrap().to_string();
    let port = s.port;
    let auth = format!("Bearer {t}");
    let waiting = std::thread::spawn(move || {
        send(port, "GET", &format!("/api/v1/events?since={fp}"), &[("Authorization", auth.as_str())], "")
    });
    std::thread::sleep(std::time::Duration::from_millis(500));
    let started = std::time::Instant::now();
    Command::new("kill").args(["-INT", &s.child.id().to_string()]).status().unwrap();
    s.child.wait().unwrap();
    assert!(started.elapsed() < std::time::Duration::from_secs(5), "{:?}", started.elapsed());
    let _ = waiting.join();
    // The lock went with the process: another review can start.
    let _again = start(root, &[]);
}

#[test]
fn a_killed_server_leaves_no_lock_behind() {
    let tmp = repo();
    let mut s = start(tmp.path(), &[]);
    Command::new("kill").args(["-KILL", &s.child.id().to_string()]).status().unwrap();
    s.child.wait().unwrap();
    let _again = start(tmp.path(), &[]);
}

#[test]
fn events_notice_a_second_edit_of_a_changed_file() {
    let tmp = repo();
    let root = tmp.path();
    let s = start(root, &[]);
    let t = login(&s);
    let (_, ev) = api(&s, &t, "GET", "events", "");
    let fp = ev["fingerprint"].as_str().unwrap().to_string();
    // a.txt is already modified: git status reads the same, only its size and mtime change.
    fs::write(root.join("a.txt"), "one\nTWO\nthree\nfour\n").unwrap();
    let (_, ev) = api(&s, &t, "GET", &format!("events?since={fp}"), "");
    assert_eq!(ev["changed"], true, "{ev}");
}
