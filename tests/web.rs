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
