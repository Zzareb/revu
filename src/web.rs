//! `revu web`: the review in a browser, served over HTTP from this machine.
//!
//! The server can stage and revert code, so it treats every request as hostile:
//!
//! - It listens on 127.0.0.1 by default. Any other address needs `--allow-remote`.
//! - The `Host` header must be `localhost` or an IP literal with the bound port:
//!   a DNS rebinding attack always arrives with a domain name.
//! - Every `/api/` call needs the session token in `Authorization: Bearer`. The
//!   token is never in a URL: the browser gets a single-use launch code in the
//!   URL fragment (not sent to servers, not in logs or `Referer`) and swaps it
//!   for the token with `POST /api/v1/session` within 60 seconds.
//! - Requests other than GET and HEAD need an `Origin` equal to this server and a
//!   JSON body, so another site cannot send one (no cookies, no CORS headers).
//! - Responses carry a strict Content-Security-Policy and `nosniff`; the page
//!   inserts every string from the repository as text, never as HTML.
//! - Export (`POST /api/v1/reviews/{id}/export`) answers with a link holding a
//!   fresh random code, not the token: `GET /export/{code}` serves that one review
//!   as JSON or HTML for 10 minutes, read-only, so the browser can show it in a tab.
//!   `POST /api/v1/preview` does the same for the review in progress: a page for
//!   people, made when asked (a snapshot), that writes nothing.

use crate::diff::{FileDiff, LineKind};
use crate::highlight::{self, Highlighter};
use crate::ops::{self, Ctx, Session};
use anyhow::{bail, Context, Result};
use axum::extract::{DefaultBodyLimit, Path, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path as FsPath, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How long the launch code in the URL stays valid.
const LAUNCH_TTL: Duration = Duration::from_secs(60);
/// The largest request body accepted.
const BODY_LIMIT: usize = 1 << 20;
/// How long an export link works.
const EXPORT_TTL: Duration = Duration::from_secs(10 * 60);
/// The exported HTML has its own inline stylesheet and no script.
const EXPORT_CSP: &str =
    "default-src 'none'; style-src 'unsafe-inline'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'";

const INDEX: &str = include_str!("../web/index.html");
const APP_JS: &str = include_str!("../web/app.js");
const APP_CSS: &str = include_str!("../web/app.css");

const CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self'; connect-src 'self'; \
                   frame-ancestors 'none'; base-uri 'none'; form-action 'none'";

/// Where and how to serve.
#[derive(Debug, Clone)]
pub struct Options {
    pub host: Option<String>,
    pub port: Option<u16>,
    pub allow_remote: bool,
    pub open: bool,
    /// Discard the saved draft instead of resuming it.
    pub fresh: bool,
    /// Color theme of the code (default: `theme` in the config, else OneHalfDark).
    pub theme: Option<String>,
}

/// Choose the address to listen on: loopback unless remote access is asked for explicitly.
pub fn bind_addr(host: Option<&str>, port: Option<u16>, allow_remote: bool) -> Result<SocketAddr> {
    let ip = match host.map(str::trim) {
        None | Some("") => IpAddr::V4(Ipv4Addr::LOCALHOST),
        Some("localhost") => IpAddr::V4(Ipv4Addr::LOCALHOST),
        Some(h) => h
            .trim_start_matches('[')
            .trim_end_matches(']')
            .parse::<IpAddr>()
            .with_context(|| format!("--host {h:?} is not an IP address (use e.g. 127.0.0.1 or ::1)"))?,
    };
    if !ip.is_loopback() && !allow_remote {
        bail!(
            "--host {ip} is reachable from other machines. The diff and the token would travel unencrypted; \
             add --allow-remote if that is what you want."
        );
    }
    Ok(SocketAddr::new(ip, port.unwrap_or(0)))
}

/// A random token: 32 bytes from the OS, as hex.
fn token() -> Result<String> {
    let mut b = [0u8; 32];
    getrandom::fill(&mut b).map_err(|e| anyhow::anyhow!("no random source: {e}"))?;
    Ok(b.iter().map(|x| format!("{x:02x}")).collect())
}

/// Compare without stopping at the first difference.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// Whether a `Host` header names this server: `localhost` or an IP literal that
/// reaches the bound address, with the bound port. Domain names are refused,
/// which defeats DNS rebinding.
pub fn host_ok(host: &str, bound: SocketAddr) -> bool {
    let (name, port) = match host.rsplit_once(':') {
        Some((n, p)) if !n.is_empty() && (!n.contains(':') || n.ends_with(']')) => (n, p),
        _ => return false,
    };
    if port.parse::<u16>().ok() != Some(bound.port()) {
        return false;
    }
    if name.eq_ignore_ascii_case("localhost") {
        return bound.ip().is_loopback() || bound.ip().is_unspecified();
    }
    let Ok(ip) = name.trim_start_matches('[').trim_end_matches(']').parse::<IpAddr>() else {
        return false;
    };
    let b = bound.ip();
    if name.starts_with('[') != ip.is_ipv6() {
        return false;
    }
    ip == b || b.is_unspecified() || (b.is_loopback() && ip.is_loopback())
}

struct Shared {
    ctx: Ctx,
    session: Mutex<Session>,
    /// Held while serving: no TUI on the same repository meanwhile.
    _lock: ops::Lock,
    hl: Mutex<Highlighter>,
    /// Highlighted lines per file, for the current theme and load (cleared on reload, submit, theme).
    spans: Mutex<HashMap<usize, Arc<Vec<Vec<highlight::Spans>>>>>,
    addr: SocketAddr,
    token: String,
    /// The single-use launch code and when it was made; `None` once used.
    launch: Mutex<Option<(String, Instant)>>,
    /// Export links: code -> (what, made at).
    exports: Mutex<HashMap<String, (Export, Instant)>>,
    /// The working tree's fingerprint, refreshed every few seconds (for `/events`).
    tree: tokio::sync::watch::Receiver<String>,
    /// When the page last called the API.
    seen: Mutex<Instant>,
    /// Becomes true when the server stops: ends the `/events` waits at once.
    stopping: tokio::sync::watch::Receiver<bool>,
    /// The private page that sends the browser to the launch link (see `launch_file`).
    launch_file: Option<PathBuf>,
}

/// How often the working tree is checked for edits.
const WATCH_EVERY: Duration = Duration::from_secs(2);
/// How long `/events` waits before answering that nothing changed.
const EVENTS_WAIT: Duration = Duration::from_secs(25);
/// The server stops after this long without a request (no page open).
const IDLE: Duration = Duration::from_secs(30 * 60);

type St = Arc<Shared>;

fn error(status: StatusCode, code: &str, message: &str) -> Response {
    (status, Json(json!({ "error": { "code": code, "message": message } }))).into_response()
}

/// Host, Origin, Content-Type and token checks, in that order.
async fn guard(State(s): State<St>, req: Request, next: Next) -> Response {
    let h = req.headers();
    let host = h.get(header::HOST).and_then(|v| v.to_str().ok()).unwrap_or_default().to_string();
    if !host_ok(&host, s.addr) {
        return error(StatusCode::MISDIRECTED_REQUEST, "bad_host", "this server answers only to its own address");
    }
    let method = req.method().clone();
    if method == Method::OPTIONS {
        return error(StatusCode::METHOD_NOT_ALLOWED, "no_cors", "cross-origin requests are not allowed");
    }
    if method != Method::GET && method != Method::HEAD {
        let origin = h.get(header::ORIGIN).and_then(|v| v.to_str().ok()).unwrap_or_default();
        if origin != format!("http://{host}") {
            return error(StatusCode::FORBIDDEN, "bad_origin", "requests must come from the revu page");
        }
        let ct = h.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or_default();
        if !ct.split(';').next().is_some_and(|t| t.trim().eq_ignore_ascii_case("application/json")) {
            return error(StatusCode::UNSUPPORTED_MEDIA_TYPE, "json_only", "send application/json");
        }
    }
    let path = req.uri().path();
    if path.starts_with("/api/") && path != "/api/v1/session" && !authorized(h, &s.token) {
        return error(StatusCode::UNAUTHORIZED, "no_token", "missing or wrong session token");
    }
    let api = path.starts_with("/api/");
    if api {
        *s.seen.lock().expect("lock") = Instant::now();
    }
    let export = path.starts_with("/export/");
    let mut res = next.run(req).await;
    let hs = res.headers_mut();
    for (k, v) in [
        ("content-security-policy", if export { EXPORT_CSP } else { CSP }),
        ("x-content-type-options", "nosniff"),
        ("referrer-policy", "no-referrer"),
        ("cross-origin-resource-policy", "same-origin"),
        ("cross-origin-opener-policy", "same-origin"),
        ("x-frame-options", "DENY"),
    ] {
        hs.insert(k, HeaderValue::from_static(v));
    }
    if api || export {
        hs.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    res
}

fn authorized(h: &HeaderMap, token: &str) -> bool {
    h.get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .is_some_and(|t| same(t.trim().as_bytes(), token.as_bytes()))
}

/// Swap the launch code for the session token, once.
async fn session(State(s): State<St>, Json(body): Json<Value>) -> Response {
    let code = body["code"].as_str().unwrap_or_default();
    let mut launch = s.launch.lock().expect("lock");
    match launch.as_ref() {
        Some((c, at)) if at.elapsed() < LAUNCH_TTL && same(c.as_bytes(), code.as_bytes()) => {
            *launch = None;
            if let Some(p) = &s.launch_file {
                let _ = std::fs::remove_file(p);
            }
            Json(json!({ "token": s.token })).into_response()
        }
        Some((_, at)) if at.elapsed() >= LAUNCH_TTL => {
            *launch = None;
            error(StatusCode::UNAUTHORIZED, "code_expired", "the launch link expired: restart `revu web`")
        }
        Some(_) => error(StatusCode::UNAUTHORIZED, "bad_code", "wrong launch code: open the link `revu web` printed"),
        None => error(StatusCode::UNAUTHORIZED, "code_used", "the launch link was already used: restart `revu web`"),
    }
}

/// A failed request: its status, a stable code and a message.
struct Failure(StatusCode, &'static str, String);

impl From<anyhow::Error> for Failure {
    fn from(e: anyhow::Error) -> Self {
        Failure(StatusCode::INTERNAL_SERVER_ERROR, "failed", format!("{e:#}"))
    }
}

/// Run blocking work (git, files) off the async threads and turn errors into JSON.
async fn blocking(s: &St, f: impl FnOnce(&Shared) -> Result<Value, Failure> + Send + 'static) -> Response {
    let s = s.clone();
    match tokio::task::spawn_blocking(move || f(&s)).await {
        Ok(Ok(v)) => Json(v).into_response(),
        Ok(Err(Failure(status, code, msg))) => error(status, code, &msg),
        Err(_) => error(StatusCode::INTERNAL_SERVER_ERROR, "failed", "the request crashed"),
    }
}

/// `#rrggbb` for a color of the theme.
fn hex(c: ratatui::style::Color) -> Value {
    match c {
        ratatui::style::Color::Rgb(r, g, b) => json!(format!("#{r:02x}{g:02x}{b:02x}")),
        _ => Value::Null,
    }
}

/// The theme's page colors, for the stylesheet.
fn theme_json(hl: &Highlighter) -> Value {
    let t = &hl.theme().settings;
    let c = |x: Option<syntect::highlighting::Color>| x.map(highlight::rgb).map(hex).unwrap_or(Value::Null);
    json!({ "name": hl.name(), "background": c(t.background), "foreground": c(t.foreground),
            "selection": c(t.selection), "gutter": c(t.gutter_foreground), "line_highlight": c(t.line_highlight) })
}

/// Every hunk of file `fi`: lines with their numbers, highlighted pieces and the
/// changed part, the agent's note, the decision and the comments.
fn hunks_json(s: &Shared, sess: &Session, fi: usize) -> Value {
    let f: &FileDiff = &sess.review.files[fi];
    let (notes, spans) = (crate::notes::load(&s.ctx.root), spans_of(s, sess, fi));
    let hunks: Vec<Value> = (0..f.hunks.len()).map(|hi| hunk_json(sess, fi, hi, &notes, &spans)).collect();
    json!({ "index": fi, "path": f.path, "kind": f.label(), "whole_file": f.whole_file(),
            "splittable": sess.review.splittable(fi), "hunks": hunks })
}

/// The highlighted lines of file `fi`, computed once per load and theme: a big
/// file takes a while, and every decision would redo it.
fn spans_of(s: &Shared, sess: &Session, fi: usize) -> Arc<Vec<Vec<highlight::Spans>>> {
    if let Some(v) = s.spans.lock().expect("lock").get(&fi) {
        return v.clone();
    }
    let v = Arc::new(s.hl.lock().expect("lock").file(&sess.review.files[fi]));
    s.spans.lock().expect("lock").insert(fi, v.clone());
    v
}

/// One hunk: lines with their numbers, highlighted pieces and the changed part,
/// the agent's note, the decision and the comments.
fn hunk_json(sess: &Session, fi: usize, hi: usize, notes: &ops::Notes, spans: &[Vec<highlight::Spans>]) -> Value {
    let f: &FileDiff = &sess.review.files[fi];
    let ids = &sess.ids[fi];
    let h = &f.hunks[hi];
    let parts = highlight::changed_parts(h);
    let lines: Vec<Value> = h
        .lines
        .iter()
        .enumerate()
        .map(|(li, l)| {
            let kind = match l.kind {
                LineKind::Add => "+",
                LineKind::Del => "-",
                LineKind::Context => " ",
                LineKind::NoNewline => "\\",
            };
            let pieces: Vec<Value> = highlight::split_spans(&spans[hi][li], parts[li])
                .into_iter()
                .map(|(c, t, changed)| json!([hex(c), t, changed]))
                .collect();
            json!({ "kind": kind, "old": l.old_no, "new": l.new_no, "spans": pieces })
        })
        .collect();
    let (added, removed) = ops::counts(f, hi);
    let mut v = json!({
        "id": ids[hi], "header": h.header, "synthetic": h.synthetic, "note": notes.get(&ids[hi]),
        "added": added, "removed": removed, "lines": lines,
    });
    if let (Value::Object(m), Value::Object(st)) = (&mut v, sess.hunk_state(fi, hi)) {
        m.extend(st);
    }
    v
}

/// Work on the review in memory, then save the draft if it changed.
async fn with_session(
    s: &St,
    f: impl FnOnce(&Shared, &mut Session) -> Result<Value, Failure> + Send + 'static,
) -> Response {
    blocking(s, move |s| {
        let mut sess = s.session.lock().map_err(|_| {
            Failure(
                StatusCode::INTERNAL_SERVER_ERROR,
                "failed",
                "an earlier request crashed: restart `revu web`".into(),
            )
        })?;
        let v = f(s, &mut sess)?;
        sess.save_draft(&s.ctx.root)?;
        Ok(v)
    })
    .await
}

fn bad(msg: impl Into<String>) -> Failure {
    Failure(StatusCode::BAD_REQUEST, "bad_request", msg.into())
}

/// The file of a hunk id, refusing a file that changed on disk since it was loaded.
fn hunk_of(s: &Shared, sess: &Session, id: &str) -> Result<(usize, usize), Failure> {
    let (f, h) = sess.find(id).map_err(|e| Failure(StatusCode::NOT_FOUND, "no_hunk", e))?;
    fresh(s, sess, f)?;
    Ok((f, h))
}

/// Whether file `f` changed on disk since it was loaded.
fn stale(s: &Shared, sess: &Session, f: usize) -> bool {
    let path = &sess.review.files[f].path;
    sess.review.stamps.iter().find(|st| &st.path == path).is_some_and(|st| crate::stamp::changed(&s.ctx.root, st))
}

/// Refuse to decide on file `f` when it changed on disk since it was loaded.
fn fresh(s: &Shared, sess: &Session, f: usize) -> Result<(), Failure> {
    if stale(s, sess, f) {
        let path = &sess.review.files[f].path;
        return Err(Failure(
            StatusCode::CONFLICT,
            "stale",
            format!("{path} changed since it was loaded: reload to see the new version"),
        ));
    }
    Ok(())
}

/// The file and the counts after a change to file `f`.
fn changed_file(s: &Shared, sess: &Session, f: usize) -> Value {
    json!({ "file": hunks_json(s, sess, f), "summary": sess.summary() })
}

/// One hunk and the counts after a change to hunk (f, h): a big file is not sent again.
fn changed_hunk(s: &Shared, sess: &Session, f: usize, h: usize) -> Value {
    let spans = spans_of(s, sess, f);
    let hunk = hunk_json(sess, f, h, &crate::notes::load(&s.ctx.root), &spans);
    json!({ "hunk": hunk, "file_index": f, "hunk_index": h, "summary": sess.summary() })
}

/// The hunks of file `n` (its place in `/files`).
async fn file_hunks(State(s): State<St>, Path(n): Path<usize>) -> Response {
    with_session(&s, move |s, sess| {
        if n >= sess.review.files.len() {
            return Err(Failure(StatusCode::NOT_FOUND, "no_file", format!("no file {n}: reload the list")));
        }
        Ok(hunks_json(s, sess, n))
    })
    .await
}

/// The repository, the base of a branch review and the state of the review.
async fn review(State(s): State<St>) -> Response {
    with_session(&s, |s, sess| {
        let ctx = &s.ctx;
        let conflicts = crate::diff::unmerged(&ctx.root)?;
        let mut v = ops::status(&ctx.root, &sess.review.files, ctx.base.as_ref(), &conflicts)?;
        v["repo"] = json!(ctx.root.file_name().map(|n| n.to_string_lossy().into_owned()));
        v["version"] = json!(env!("CARGO_PKG_VERSION"));
        v["theme"] = theme_json(&s.hl.lock().expect("lock"));
        v["session"] = sess.summary();
        v["restored"] = match sess.restored.take() {
            Some(r) => json!({ "decisions": r.decisions, "comments": r.comments, "dropped": r.dropped }),
            None => Value::Null,
        };
        v["pre_accepted"] = json!(sess.pre_accepted);
        v["notice"] = json!(ctx.config.notice);
        Ok(v)
    })
    .await
}

/// The changed files with their counts and status.
async fn files(State(s): State<St>) -> Response {
    with_session(&s, |_, sess| Ok(sess.summary())).await
}

/// `{"decision": "accept"|"reject"|"improve"|"pending", "lines": [from, to]?}` on one hunk.
async fn decide(State(s): State<St>, Path(id): Path<String>, Json(b): Json<Value>) -> Response {
    with_session(&s, move |s, sess| {
        let d = b["decision"]
            .as_str()
            .and_then(ops::parse_decision)
            .ok_or_else(|| bad("decision: accept, reject, improve or pending"))?;
        let (f, h) = hunk_of(s, sess, &id)?;
        let lines = match b["lines"].as_array().map(|a| a.iter().map(Value::as_u64).collect::<Vec<_>>()) {
            None => None,
            Some(v) => match v.as_slice() {
                [Some(a), Some(z)] if (*a.max(z) as usize) < sess.review.files[f].hunks[h].lines.len() => {
                    Some((*a as usize, *z as usize))
                }
                _ => return Err(bad("lines: [first, last], indexes of lines in the hunk")),
            },
        };
        sess.decide(f, h, d, lines);
        Ok(changed_hunk(s, sess, f, h))
    })
    .await
}

/// `{"scope": "file"|"rest"|"rest_of_review", "file": n, "decision": ...}`: many hunks at once.
/// `file` decides every hunk of the file; `rest` the pending hunks of the file without a
/// comment; `rest_of_review` those of every file.
async fn decide_many(State(s): State<St>, Json(b): Json<Value>) -> Response {
    with_session(&s, move |s, sess| {
        let d = b["decision"]
            .as_str()
            .and_then(ops::parse_decision)
            .ok_or_else(|| bad("decision: accept, reject, improve or pending"))?;
        let n = sess.review.files.len();
        let file = b["file"].as_u64().map(|f| f as usize).filter(|f| *f < n);
        let mut skipped = Vec::new();
        match (b["scope"].as_str(), file) {
            (Some("file" | "rest"), Some(f)) => fresh(s, sess, f)?,
            (Some("rest_of_review"), _) => {}
            _ => return Err(bad("scope: file or rest (with file), or rest_of_review")),
        }
        match (b["scope"].as_str(), file) {
            (Some("file"), Some(f)) => {
                sess.checkpoint();
                sess.review.decide_file(f, d);
            }
            (Some("rest"), Some(f)) => {
                sess.checkpoint();
                sess.review.decide_rest(f, d);
            }
            (Some("rest_of_review"), _) => {
                sess.checkpoint();
                for f in 0..n {
                    // A file edited since it was loaded: what the person saw is not there any more.
                    if stale(s, sess, f) {
                        skipped.push(sess.review.files[f].path.clone());
                    } else {
                        sess.review.decide_rest(f, d);
                    }
                }
            }
            _ => unreachable!("checked above"),
        }
        let mut v = match file {
            Some(f) => changed_file(s, sess, f),
            None => json!({ "summary": sess.summary() }),
        };
        v["skipped"] = json!(skipped);
        Ok(v)
    })
    .await
}

/// `{"text": ..., "line": n?, "start": n?}`: the comment on a hunk, a line or lines `start..=line`.
/// Empty text removes it.
async fn comment(State(s): State<St>, Path(id): Path<String>, Json(b): Json<Value>) -> Response {
    with_session(&s, move |s, sess| {
        let text = b["text"].as_str().ok_or_else(|| bad("text is required"))?;
        let (f, h) = hunk_of(s, sess, &id)?;
        let len = sess.review.files[f].hunks[h].lines.len();
        let idx = |k: &str| b[k].as_u64().map(|x| x as usize);
        if idx("line").is_some_and(|l| l >= len) || idx("start").is_some_and(|l| l >= len) {
            return Err(bad("line out of range"));
        }
        sess.comment(f, h, idx("line"), idx("start"), text);
        Ok(changed_hunk(s, sess, f, h))
    })
    .await
}

/// `{"text": ...}`: the overall note for the agent.
async fn note(State(s): State<St>, Json(b): Json<Value>) -> Response {
    with_session(&s, move |_, sess| {
        let text = b["text"].as_str().ok_or_else(|| bad("text is required"))?;
        sess.checkpoint();
        sess.review.note = text.trim().to_string();
        Ok(json!({ "summary": sess.summary() }))
    })
    .await
}

/// Take back the last decision, comment or note.
async fn undo(State(s): State<St>) -> Response {
    with_session(&s, |_, sess| Ok(json!({ "undone": sess.undo(), "summary": sess.summary() }))).await
}

/// Load the changes again, keeping the decisions of hunks that are still there.
async fn reload(State(s): State<St>) -> Response {
    with_session(&s, |s, sess| {
        let r = sess.reload(&s.ctx)?;
        s.spans.lock().expect("lock").clear();
        Ok(json!({ "kept": r.decisions + r.comments, "dropped": r.dropped, "summary": sess.summary() }))
    })
    .await
}

/// Apply the review and record it for the agent, then start again on what is left.
async fn submit(State(s): State<St>) -> Response {
    with_session(&s, |s, sess| {
        let out = sess.submit(&s.ctx.root)?;
        // Start over on what is left (hunks to improve, files that changed): the
        // written decisions and the note went out with the review. Only the
        // decisions that could not be applied come back, from their draft.
        *sess = Session::open(&s.ctx, false)?;
        sess.restored = None;
        s.spans.lock().expect("lock").clear();
        Ok(json!({ "result": out, "summary": sess.summary() }))
    })
    .await
}

/// Wait until the working tree differs from `?since=<fingerprint>` (or 25 s pass),
/// then answer the current fingerprint. The page calls it in a loop to notice the
/// agent's edits, like `revu --watch`.
async fn events(State(s): State<St>, uri: axum::http::Uri) -> Response {
    let mut rx = s.tree.clone();
    let since = uri.query().unwrap_or_default().split('&').find_map(|kv| kv.strip_prefix("since=")).unwrap_or_default();
    let since = since.to_string();
    let changed = |fp: &String| !since.is_empty() && !fp.is_empty() && *fp != since;
    if !since.is_empty() && !changed(&rx.borrow()) {
        let mut stop = s.stopping.clone();
        tokio::select! {
            _ = tokio::time::timeout(EVENTS_WAIT, rx.wait_for(|fp| changed(fp))) => {}
            _ = stop.wait_for(|v| *v) => {}
        }
    }
    let fp = rx.borrow().clone();
    Json(json!({ "fingerprint": fp, "changed": changed(&fp) })).into_response()
}

/// Every review written in this repository, newest first, with the agent's replies.
async fn reviews(State(s): State<St>) -> Response {
    blocking(&s, |s| Ok(ops::history(&s.ctx.root)?)).await
}

fn outcome(o: ops::Outcome) -> Result<Value, Failure> {
    match o.error() {
        Some(e) => Err(Failure(StatusCode::NOT_FOUND, "no_review", e.to_string())),
        None => Ok(o.value),
    }
}

/// One review with its markdown and replies.
async fn one_review(State(s): State<St>, Path(id): Path<String>) -> Response {
    blocking(&s, move |s| outcome(ops::show_review(&s.ctx.root, &id)?)).await
}

/// Make an earlier review the open one again, for the agent to address.
async fn reopen(State(s): State<St>, Path(id): Path<String>) -> Response {
    blocking(&s, move |s| outcome(ops::reopen(&s.ctx.root, &id)?)).await
}

/// What an export link shows.
#[derive(Clone)]
enum Export {
    /// A written review, as JSON or (true) HTML.
    Review(String, bool),
    /// A page made in advance (the preview of the review in progress).
    Page(String),
}

/// A short-lived link to `what`.
fn export_url(s: &Shared, what: Export) -> Result<String, Failure> {
    let code = token().map_err(|e| Failure(StatusCode::INTERNAL_SERVER_ERROR, "failed", format!("{e:#}")))?;
    let mut exports = s.exports.lock().expect("lock");
    exports.retain(|_, (_, at)| at.elapsed() < EXPORT_TTL);
    exports.insert(code.clone(), (what, Instant::now()));
    Ok(format!("/export/{code}"))
}

/// A link to the review in progress as one page for people (accepted, changes
/// requested, undecided), in a new tab. Nothing is written.
async fn preview(State(s): State<St>) -> Response {
    with_session(&s, |s, sess| {
        let repo = s.ctx.root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let page = crate::export::preview_html(&sess.review, &repo, crate::state::now());
        Ok(json!({ "url": export_url(s, Export::Page(page))? }))
    })
    .await
}

/// `{"format": "json"|"html"}`: a link that shows review `id` exported (as `revu export`) in a new tab.
async fn export_link(State(s): State<St>, Path(id): Path<String>, Json(b): Json<Value>) -> Response {
    let html = match b["format"].as_str() {
        Some("json") => false,
        Some("html") => true,
        _ => return error(StatusCode::BAD_REQUEST, "bad_format", "format must be \"json\" or \"html\""),
    };
    match export_url(&s, Export::Review(id, html)) {
        Ok(url) => Json(json!({ "url": url })).into_response(),
        Err(Failure(st, code, msg)) => error(st, code, &msg),
    }
}

/// Serve an export link made by `export_link`.
async fn export_page(State(s): State<St>, Path(code): Path<String>) -> Response {
    let found = s.exports.lock().expect("lock").iter().find_map(|(c, (what, at))| {
        (at.elapsed() < EXPORT_TTL && same(c.as_bytes(), code.as_bytes())).then(|| what.clone())
    });
    let (id, html) = match found {
        Some(Export::Review(id, html)) => (id, html),
        Some(Export::Page(page)) => {
            return ([(header::CONTENT_TYPE, "text/html; charset=utf-8")], page).into_response()
        }
        None => {
            return error(
                StatusCode::NOT_FOUND,
                "export_expired",
                "this export link expired: export again from revu web",
            )
        }
    };
    let s2 = s.clone();
    let doc = match tokio::task::spawn_blocking(move || crate::export::document(&s2.ctx.root, Some(&id))).await {
        Ok(Ok(d)) => d,
        Ok(Err(e)) => return error(StatusCode::NOT_FOUND, "no_review", &format!("{e:#}")),
        Err(_) => return error(StatusCode::INTERNAL_SERVER_ERROR, "failed", "the request crashed"),
    };
    match html {
        true => ([(header::CONTENT_TYPE, "text/html; charset=utf-8")], crate::export::html(&doc)).into_response(),
        false => {
            ([(header::CONTENT_TYPE, "application/json; charset=utf-8")], crate::export::json(&doc)).into_response()
        }
    }
}

/// `{"name": ...}` sets the color theme, `{}` moves to the next one (the TUI's `t`).
async fn theme(State(s): State<St>, Json(b): Json<Value>) -> Response {
    blocking(&s, move |s| {
        let mut hl = s.hl.lock().expect("lock");
        match b["name"].as_str() {
            // Only the themes revu lists: a path would read any file (a FIFO hangs, /dev/zero never ends).
            Some(name) if name.contains(['/', '\\']) || name.to_ascii_lowercase().ends_with(".tmtheme") => {
                return Err(bad("theme: a name from `revu --list-themes`, not a file"));
            }
            Some(name) => hl.set_theme(name).map_err(|e| bad(format!("{e:#}")))?,
            None => hl.cycle(),
        }
        s.spans.lock().expect("lock").clear();
        Ok(theme_json(&hl))
    })
    .await
}

fn asset(kind: &'static str, body: &'static str) -> Response {
    ([(header::CONTENT_TYPE, kind), (header::CACHE_CONTROL, "no-cache")], body).into_response()
}

fn router(s: St) -> Router {
    Router::new()
        .route("/", get(|| async { asset("text/html; charset=utf-8", INDEX) }))
        .route("/app.js", get(|| async { asset("text/javascript; charset=utf-8", APP_JS) }))
        .route("/app.css", get(|| async { asset("text/css; charset=utf-8", APP_CSS) }))
        .route("/api/v1/session", post(session))
        .route("/api/v1/review", get(review))
        .route("/api/v1/files", get(files))
        .route("/api/v1/files/{n}/hunks", get(file_hunks))
        .route("/api/v1/hunks/{id}/decision", axum::routing::put(decide))
        .route("/api/v1/hunks/{id}/comment", axum::routing::put(comment))
        .route("/api/v1/decisions", post(decide_many))
        .route("/api/v1/note", axum::routing::put(note))
        .route("/api/v1/undo", post(undo))
        .route("/api/v1/reload", post(reload))
        .route("/api/v1/submit", post(submit))
        .route("/api/v1/preview", post(preview))
        .route("/api/v1/events", get(events))
        .route("/api/v1/theme", post(theme))
        .route("/api/v1/reviews", get(reviews))
        .route("/api/v1/reviews/{id}", get(one_review))
        .route("/api/v1/reviews/{id}/reopen", post(reopen))
        .route("/api/v1/reviews/{id}/export", post(export_link))
        .route("/export/{code}", get(export_page))
        .fallback(|| async { error(StatusCode::NOT_FOUND, "not_found", "no such page") })
        .layer(middleware::from_fn_with_state(s.clone(), guard))
        .layer(DefaultBodyLimit::max(BODY_LIMIT))
        .with_state(s)
}

/// A cheap signature of the working tree for `/events`: `git status` (no lock on
/// the index, no objects written) plus the size and mtime of every listed file.
/// The full fingerprint runs `git add -A`, too heavy to repeat every 2 seconds.
pub fn tree_signature(root: &FsPath) -> Result<String> {
    use std::hash::{Hash, Hasher};
    let out = std::process::Command::new("git")
        .args(["status", "--porcelain=v2", "-z", "--branch", "--untracked-files=all"])
        .env("GIT_OPTIONAL_LOCKS", "0")
        .current_dir(root)
        .stderr(std::process::Stdio::null())
        .output()?;
    if !out.status.success() {
        bail!("git status failed");
    }
    let mut h = std::collections::hash_map::DefaultHasher::new();
    out.stdout.hash(&mut h);
    let text = String::from_utf8_lossy(&out.stdout);
    let mut records = text.split('\0');
    while let Some(r) = records.next() {
        // The path is the last field; a rename (`2`) is followed by its old path.
        let path = match r.split_once(' ') {
            Some(("1", rest)) => rest.splitn(8, ' ').nth(7),
            Some(("2", rest)) => {
                records.next();
                rest.splitn(9, ' ').nth(8)
            }
            Some(("u", rest)) => rest.splitn(10, ' ').nth(9),
            Some(("?", rest)) => Some(rest),
            _ => None,
        };
        if let Some(m) = path.and_then(|p| std::fs::symlink_metadata(root.join(p)).ok()) {
            m.len().hash(&mut h);
            m.modified().ok().hash(&mut h);
        }
    }
    Ok(format!("{:016x}", h.finish()))
}

/// A page only this user can read that sends the browser to `url`: the browser
/// opens its path, so the launch code is not on a command line other accounts can
/// read in the process list.
fn launch_page(root: &FsPath, url: &str) -> Result<PathBuf> {
    use std::io::Write;
    let path = crate::state::ensure_dir(root)?.join("web-launch.html");
    let _ = std::fs::remove_file(&path);
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    let mut f = o.open(&path)?;
    write!(
        f,
        "<!DOCTYPE html><meta charset=utf-8><meta name=referrer content=no-referrer>\
         <meta http-equiv=refresh content=\"0;url={url}\"><title>revu</title><a href=\"{url}\">Open revu</a>"
    )?;
    Ok(path)
}

/// Open `url` (or a file) in the default browser, without waiting for it.
fn open_browser(url: &str) {
    let program = if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
    let _ = std::process::Command::new(program)
        .arg(url)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
}

/// Serve until interrupted.
pub fn serve(ctx: Ctx, opts: Options) -> Result<i32> {
    let want = bind_addr(opts.host.as_deref(), opts.port, opts.allow_remote)?;
    let listener = std::net::TcpListener::bind(want).with_context(|| format!("listening on {want}"))?;
    listener.set_nonblocking(true)?;
    let addr = listener.local_addr()?;
    let code = token()?;
    let hl = Highlighter::new(opts.theme.as_deref().or(ctx.config.theme.as_deref()).unwrap_or("OneHalfDark"))?;
    let lock = ops::Lock::take(&ctx.root, "revu web")?;
    let session = Session::open(&ctx, opts.fresh)?;
    if session.review.files.is_empty() {
        match &ctx.base {
            Some(b) => println!("revu: no changes on {} since {}.", b.branch, b.name),
            None => println!("revu: no changes to review."),
        }
        return Ok(0);
    }
    let launch = Mutex::new(Some((code.clone(), Instant::now())));
    let (tx, tree) = tokio::sync::watch::channel(tree_signature(&ctx.root).unwrap_or_default());
    let (stop_tx, stopping) = tokio::sync::watch::channel(false);
    let root = ctx.root.clone();
    let shown = match addr.ip() {
        ip if ip.is_unspecified() => SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), addr.port()),
        _ => addr,
    };
    let url = format!("http://{shown}/#code={code}");
    let launch_file = match opts.open {
        true => Some(launch_page(&ctx.root, &url)?),
        false => None,
    };
    let s = Arc::new(Shared {
        ctx,
        session: Mutex::new(session),
        _lock: lock,
        hl: Mutex::new(hl),
        spans: Mutex::new(HashMap::new()),
        addr,
        token: token()?,
        launch,
        exports: Mutex::new(HashMap::new()),
        tree,
        seen: Mutex::new(Instant::now()),
        stopping,
        launch_file,
    });
    if !addr.ip().is_loopback() {
        eprintln!(
            "revu: warning: listening on {addr}, reachable from other machines. Traffic is not encrypted: \
             anyone on the network can read the diff and the token."
        );
    }
    // The server outlives whoever reads its output (a closed pipe must not stop it).
    use std::io::Write;
    let mut out = std::io::stdout();
    let _ = writeln!(out, "revu: reviewing in the browser at {url}");
    let _ = writeln!(out, "revu: the link works once, for {} seconds. Ctrl-C stops the server.", LAUNCH_TTL.as_secs());
    let _ = out.flush();
    if let Some(p) = &s.launch_file {
        open_browser(&p.to_string_lossy());
    }
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build()?;
    let idle = s.clone();
    rt.block_on(async move {
        let listener = tokio::net::TcpListener::from_std(listener)?;
        // Watch the working tree; stop when nobody has used the page for a while.
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(WATCH_EVERY).await;
                let r = root.clone();
                if let Ok(Ok(fp)) = tokio::task::spawn_blocking(move || tree_signature(&r)).await {
                    tx.send_if_modified(|old| (*old != fp).then(|| *old = fp).is_some());
                }
            }
        });
        let stop = async move {
            let quiet = async {
                loop {
                    tokio::time::sleep(Duration::from_secs(5)).await;
                    if idle.seen.lock().expect("lock").elapsed() > IDLE {
                        break format!("no page open for {} minutes", IDLE.as_secs() / 60);
                    }
                    // Nobody opened the link: free the repository for the TUI instead of holding it.
                    if idle.launch.lock().expect("lock").as_ref().is_some_and(|(_, at)| at.elapsed() >= LAUNCH_TTL) {
                        break "the link expired without being opened".to_string();
                    }
                }
            };
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {}
                why = quiet => eprintln!("revu: {why}; stopping (your draft is kept)."),
            }
            // End the pages' waits now rather than in up to 25 seconds; a second Ctrl-C quits at once.
            let _ = stop_tx.send(true);
            if let Some(p) = &idle.launch_file {
                let _ = std::fs::remove_file(p);
            }
            tokio::spawn(async {
                let _ = tokio::signal::ctrl_c().await;
                std::process::exit(130);
            });
        };
        axum::serve(listener, router(s)).with_graceful_shutdown(stop).await?;
        Ok::<_, anyhow::Error>(())
    })?;
    // The draft is saved after every change: run revu web or revu again to resume.
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(s: &str) -> SocketAddr {
        s.parse().unwrap()
    }

    #[test]
    fn loopback_by_default_and_remote_only_when_asked() {
        assert_eq!(bind_addr(None, None, false).unwrap(), at("127.0.0.1:0"));
        assert_eq!(bind_addr(Some("::1"), Some(7420), false).unwrap(), at("[::1]:7420"));
        assert_eq!(bind_addr(Some("127.0.0.2"), None, false).unwrap(), at("127.0.0.2:0"));
        assert!(bind_addr(Some("0.0.0.0"), None, false).is_err());
        assert!(bind_addr(Some("192.168.1.5"), None, false).is_err());
        assert_eq!(bind_addr(Some("0.0.0.0"), Some(8080), true).unwrap(), at("0.0.0.0:8080"));
        assert!(bind_addr(Some("example.com"), None, true).is_err());
    }

    #[test]
    fn host_header_must_name_this_server() {
        let b = at("127.0.0.1:7420");
        assert!(host_ok("127.0.0.1:7420", b));
        assert!(host_ok("localhost:7420", b));
        assert!(host_ok("LOCALHOST:7420", b));
        assert!(!host_ok("127.0.0.1:7421", b));
        assert!(!host_ok("127.0.0.1", b));
        assert!(!host_ok("evil.example:7420", b));
        assert!(!host_ok("127.0.0.1.nip.io:7420", b));
        assert!(!host_ok("192.168.1.5:7420", b));
        assert!(!host_ok("", b));
        let v6 = at("[::1]:7420");
        assert!(host_ok("[::1]:7420", v6));
        assert!(!host_ok("::1:7420", v6));
        let any = at("0.0.0.0:7420");
        assert!(host_ok("192.168.1.5:7420", any));
        assert!(host_ok("localhost:7420", any));
        assert!(!host_ok("my-laptop.local:7420", any));
        let lan = at("192.168.1.5:7420");
        assert!(host_ok("192.168.1.5:7420", lan));
        assert!(!host_ok("localhost:7420", lan));
    }

    #[test]
    fn tokens_are_random_and_compared_in_full() {
        let (a, b) = (token().unwrap(), token().unwrap());
        assert_eq!(a.len(), 64);
        assert_ne!(a, b);
        assert!(same(a.as_bytes(), a.as_bytes()));
        assert!(!same(a.as_bytes(), &a.as_bytes()[..63]));
    }
}
