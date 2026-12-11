//! `revu mcp`: a Model Context Protocol server on stdin/stdout, so agents call
//! revu as tools instead of parsing terminal output. Each tool runs the matching
//! `revu ... --json` command in the server's working directory and returns its
//! output.

use anyhow::Result;
use serde_json::{json, Value};
use std::io::{BufRead, Write};
use std::path::PathBuf;

const PROTOCOL: &str = "2025-06-18";

fn prop(kind: &str, desc: &str) -> Value {
    json!({ "type": kind, "description": desc })
}

fn ids_prop() -> Value {
    json!({ "type": "array", "items": { "type": "string" }, "description": "Hunk ids from list_hunks (unique prefixes of 4+ characters work)" })
}

fn base_prop() -> Value {
    prop("string", "Work on the whole branch since it split from this ref (like --base), e.g. main")
}

/// The tools: name, description, input schema.
fn tools() -> Vec<Value> {
    let sel = json!({
        "type": "object",
        "properties": {
            "ids": ids_prop(),
            "files": { "type": "array", "items": { "type": "string" }, "description": "Every hunk of these files (paths relative to the repo root)" },
            "all": prop("boolean", "Every hunk"),
            "base": base_prop(),
        },
    });
    vec![
        json!({ "name": "status", "description": "Unstaged hunks and the state of the review (none, open, stale, done).",
                "inputSchema": { "type": "object", "properties": { "base": base_prop() } } }),
        json!({ "name": "list_hunks", "description": "Every hunk with its id, file, header, counts and the agent's note.",
                "inputSchema": { "type": "object", "properties": { "diff": prop("boolean", "Include each hunk's diff"), "base": base_prop() } } }),
        json!({ "name": "show_hunks", "description": "The diff of the given hunks.", "inputSchema": sel }),
        json!({ "name": "accept", "description": "Stage the given hunks (with base: approve them, nothing changes).", "inputSchema": sel }),
        json!({ "name": "reject", "description": "Revert the given hunks (backed up in .revu/; `revu undo` puts them back).", "inputSchema": sel }),
        json!({ "name": "annotate", "description": "Explain a hunk to the reviewer; shown above it until its lines change. Empty text removes the note.",
                "inputSchema": { "type": "object", "required": ["id", "text"], "properties": { "id": prop("string", "Hunk id"), "text": prop("string", "One sentence: why this change") } } }),
        json!({ "name": "feedback", "description": "The open review: decisions, comments and numbered items to address, with its id.",
                "inputSchema": { "type": "object", "properties": {} } }),
        json!({ "name": "reply", "description": "Answer item n of the open review: what you changed, or why not.",
                "inputSchema": { "type": "object", "required": ["item", "text"], "properties": { "item": prop("integer", "Item number from feedback"), "text": prop("string", "The answer") } } }),
        json!({ "name": "done", "description": "Mark the open review as addressed, once every item is.",
                "inputSchema": { "type": "object", "required": ["id"], "properties": { "id": prop("string", "The review id printed by feedback") } } }),
    ]
}

fn strings(v: &Value, key: &str) -> Vec<String> {
    v[key].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default()
}

/// The `revu` arguments for a tool call.
fn command(name: &str, a: &Value) -> std::result::Result<Vec<String>, String> {
    let s = |k: &str| a[k].as_str().map(str::to_string);
    let mut args: Vec<String> = match name {
        "status" => vec!["status".into()],
        "list_hunks" => {
            let mut v = vec!["list".to_string()];
            if a["diff"].as_bool() == Some(true) {
                v.push("--diff".into());
            }
            v
        }
        "show_hunks" | "accept" | "reject" => {
            let cmd = match name {
                "show_hunks" => "show",
                n => n,
            };
            let mut v = vec![cmd.to_string()];
            v.extend(strings(a, "ids"));
            for f in strings(a, "files") {
                v.extend(["--file".to_string(), f]);
            }
            if a["all"].as_bool() == Some(true) {
                v.push("--all".into());
            }
            v
        }
        "annotate" => vec!["annotate".into(), s("id").ok_or("id is required")?, s("text").unwrap_or_default()],
        "feedback" => vec!["feedback".into()],
        "reply" => {
            let n = a["item"].as_u64().ok_or("item is required")?;
            vec!["reply".into(), n.to_string(), s("text").ok_or("text is required")?]
        }
        "done" => vec!["feedback".into(), "--done".into(), s("id").ok_or("id is required")?],
        other => return Err(format!("unknown tool {other:?}")),
    };
    if let Some(b) = s("base") {
        args.extend(["--base".into(), b]);
    }
    args.push("--json".into());
    Ok(args)
}

fn call(exe: &PathBuf, name: &str, a: &Value) -> Value {
    let args = match command(name, a) {
        Ok(a) => a,
        Err(e) => return json!({ "content": [{ "type": "text", "text": e }], "isError": true }),
    };
    match std::process::Command::new(exe).args(&args).output() {
        Ok(out) => {
            let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
            let text = [stdout, stderr].into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join("\n");
            json!({ "content": [{ "type": "text", "text": text }], "isError": !out.status.success() })
        }
        Err(e) => json!({ "content": [{ "type": "text", "text": format!("running revu: {e}") }], "isError": true }),
    }
}

/// Answer one JSON-RPC message; `None` for notifications.
pub fn handle(exe: &PathBuf, msg: &Value) -> Option<Value> {
    let id = msg.get("id")?.clone();
    let method = msg["method"].as_str().unwrap_or_default();
    let result = match method {
        "initialize" => json!({
            "protocolVersion": msg["params"]["protocolVersion"].as_str().unwrap_or(PROTOCOL),
            "capabilities": { "tools": {} },
            "serverInfo": { "name": "revu", "version": env!("CARGO_PKG_VERSION") },
            "instructions": "Review loop: annotate non-obvious hunks, then the person reviews in `revu`. \
                Read `feedback`, address every item, `reply` to each, then `done` with the review id.",
        }),
        "ping" => json!({}),
        "tools/list" => json!({ "tools": tools() }),
        "tools/call" => {
            let p = &msg["params"];
            call(exe, p["name"].as_str().unwrap_or_default(), &p["arguments"])
        }
        _ => {
            return Some(json!({ "jsonrpc": "2.0", "id": id,
                "error": { "code": -32601, "message": format!("method not found: {method}") } }))
        }
    };
    Some(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
}

/// Serve until stdin closes.
pub fn serve() -> Result<()> {
    let exe = std::env::current_exe()?;
    let stdin = std::io::stdin();
    let mut out = std::io::stdout().lock();
    for line in stdin.lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let reply = match serde_json::from_str::<Value>(&line) {
            Ok(msg) => handle(&exe, &msg),
            Err(e) => {
                Some(json!({ "jsonrpc": "2.0", "id": null, "error": { "code": -32700, "message": e.to_string() } }))
            }
        };
        if let Some(r) = reply {
            writeln!(out, "{r}")?;
            out.flush()?;
        }
    }
    Ok(())
}
