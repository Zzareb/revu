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

use crate::ops::{self, Ctx};
use anyhow::{bail, Context, Result};
use axum::extract::{DefaultBodyLimit, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{json, Value};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How long the launch code in the URL stays valid.
const LAUNCH_TTL: Duration = Duration::from_secs(60);
/// The largest request body accepted.
const BODY_LIMIT: usize = 1 << 20;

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
    addr: SocketAddr,
    token: String,
    /// The single-use launch code and when it was made; `None` once used.
    launch: Mutex<Option<(String, Instant)>>,
}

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
    let mut res = next.run(req).await;
    let hs = res.headers_mut();
    for (k, v) in [
        ("content-security-policy", CSP),
        ("x-content-type-options", "nosniff"),
        ("referrer-policy", "no-referrer"),
        ("cross-origin-resource-policy", "same-origin"),
        ("cross-origin-opener-policy", "same-origin"),
        ("x-frame-options", "DENY"),
    ] {
        hs.insert(k, HeaderValue::from_static(v));
    }
    if api {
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
            Json(json!({ "token": s.token })).into_response()
        }
        Some((_, at)) if at.elapsed() >= LAUNCH_TTL => {
            *launch = None;
            error(StatusCode::UNAUTHORIZED, "code_expired", "the launch link expired: restart `revu web`")
        }
        _ => error(StatusCode::UNAUTHORIZED, "bad_code", "the launch link was already used: restart `revu web`"),
    }
}

/// Run blocking work (git, files) off the async threads and turn errors into JSON.
async fn blocking(s: &St, f: impl FnOnce(&Ctx) -> Result<Value> + Send + 'static) -> Response {
    let s = s.clone();
    match tokio::task::spawn_blocking(move || f(&s.ctx)).await {
        Ok(Ok(v)) => Json(v).into_response(),
        Ok(Err(e)) => error(StatusCode::INTERNAL_SERVER_ERROR, "failed", &format!("{e:#}")),
        Err(_) => error(StatusCode::INTERNAL_SERVER_ERROR, "failed", "the request crashed"),
    }
}

/// The repository, the base of a branch review and the state of the review.
async fn review(State(s): State<St>) -> Response {
    blocking(&s, |ctx| {
        let files = ctx.files()?;
        let conflicts = crate::diff::unmerged(&ctx.root)?;
        let mut v = ops::status(&ctx.root, &files, ctx.base.as_ref(), &conflicts)?;
        v["repo"] = json!(ctx.root.file_name().map(|n| n.to_string_lossy().into_owned()));
        v["version"] = json!(env!("CARGO_PKG_VERSION"));
        Ok(v)
    })
    .await
}

/// The changed files with their counts.
async fn files(State(s): State<St>) -> Response {
    blocking(&s, |ctx| {
        let files = ctx.files()?;
        let list: Vec<Value> = files
            .iter()
            .map(|f| json!({ "path": f.path, "kind": f.label(), "hunks": f.hunks.len(), "added": f.adds, "removed": f.dels }))
            .collect();
        Ok(json!({ "files": list }))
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
        .fallback(|| async { error(StatusCode::NOT_FOUND, "not_found", "no such page") })
        .layer(middleware::from_fn_with_state(s.clone(), guard))
        .layer(DefaultBodyLimit::max(BODY_LIMIT))
        .with_state(s)
}

/// Open `url` in the default browser, without waiting for it.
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
    let s = Arc::new(Shared { ctx, addr, token: token()?, launch: Mutex::new(Some((code.clone(), Instant::now()))) });
    let shown = match addr.ip() {
        ip if ip.is_unspecified() => SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), addr.port()),
        _ => addr,
    };
    let url = format!("http://{shown}/#code={code}");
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
    if opts.open {
        open_browser(&url);
    }
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build()?;
    rt.block_on(async move {
        let listener = tokio::net::TcpListener::from_std(listener)?;
        axum::serve(listener, router(s)).await?;
        Ok::<_, anyhow::Error>(())
    })?;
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
