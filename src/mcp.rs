//! `revu mcp`: a Model Context Protocol server on stdin/stdout, so agents call
//! revu as tools instead of parsing terminal output. Each tool calls the same
//! core as the matching `revu ... --json` command (see `ops`), in this process
//! and in the server's working directory, and returns the same JSON.

use crate::diff;
use crate::ops::{self, Ctx, Outcome, Selection};
use crate::review::Decision;
use anyhow::Result;
use serde_json::{json, Value};
use std::io::{BufRead, Write};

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
        json!({ "name": "reject", "description": "Reject and discard: revert the given hunks (backed up in .revu/; `revu undo` puts them back). Changes a person rejects to improve are left in place and listed in feedback.", "inputSchema": sel }),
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

/// The selection of a tool call: hunk ids, whole files, or everything.
fn selection(a: &Value) -> Selection {
    Selection { ids: strings(a, "ids"), files: strings(a, "files"), all: a["all"].as_bool() == Some(true) }
}

/// Run one tool in this process, in the repository of the working directory.
fn run(name: &str, a: &Value) -> Result<Outcome> {
    let s = |k: &str| a[k].as_str().map(str::to_string);
    let missing = |k: &str| Ok(Outcome::err(1, format!("{k} is required")));
    if !matches!(
        name,
        "status" | "list_hunks" | "show_hunks" | "accept" | "reject" | "annotate" | "feedback" | "reply" | "done"
    ) {
        return Ok(Outcome::err(1, format!("unknown tool {name:?}")));
    }
    let ctx = Ctx::open(s("base").as_deref())?;
    let root = &ctx.root;
    // Reading and answering the review works during a merge; looking at or changing hunks does not.
    let conflicts = if matches!(name, "status" | "feedback" | "reply" | "done") {
        diff::unmerged(root)?
    } else {
        ctx.check_conflicts()?
    };
    let notes = || crate::notes::load(root);
    Ok(match name {
        "status" => Outcome::ok(ops::status(root, &ctx.files()?, ctx.base.as_ref(), &conflicts)?),
        "list_hunks" => Outcome::ok(ops::list(&ctx.files()?, a["diff"].as_bool() == Some(true), &notes())),
        "show_hunks" => ops::show(&ctx.files()?, &selection(a), &notes()),
        "accept" | "reject" => {
            let d = if name == "accept" { Decision::Accept } else { Decision::Reject };
            ops::decide(root, ctx.files()?, &selection(a), d, ctx.base.clone())?
        }
        "annotate" => match s("id") {
            Some(id) => ops::annotate(root, &ctx.files()?, &id, &s("text").unwrap_or_default())?,
            None => return missing("id"),
        },
        "feedback" => Outcome::ok(ops::feedback(root)?),
        "reply" => match (a["item"].as_u64(), s("text")) {
            (Some(n), Some(text)) => ops::reply(root, n as usize, &text, None)?,
            (None, _) => return missing("item"),
            _ => return missing("text"),
        },
        _ => match s("id") {
            Some(id) => ops::done(root, Some(id.as_str()).filter(|s| !s.is_empty()))?,
            None => return missing("id"),
        },
    })
}

fn call(name: &str, a: &Value) -> Value {
    let (text, failed) = match run(name, a) {
        Ok(o) => (serde_json::to_string_pretty(&o.value).expect("json"), o.code != 0),
        Err(e) => (format!("revu: {e:#}"), true),
    };
    json!({ "content": [{ "type": "text", "text": text }], "isError": failed })
}

/// Answer one JSON-RPC message; `None` for notifications.
pub fn handle(msg: &Value) -> Option<Value> {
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
            call(p["name"].as_str().unwrap_or_default(), &p["arguments"])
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
    let stdin = std::io::stdin();
    let mut out = std::io::stdout().lock();
    for line in stdin.lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let reply = match serde_json::from_str::<Value>(&line) {
            Ok(msg) => handle(&msg),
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
