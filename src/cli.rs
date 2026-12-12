//! Non-interactive commands for agents and scripts.
//!
//! Exit codes: 0 success, 1 error, 2 bad selection (unknown/ambiguous id),
//! 3 no open review (`revu feedback` in text mode).

use crate::apply;
use crate::diff::{Base, FileDiff};
use crate::ops::{self, counts, Outcome};
use crate::review::Decision;
use crate::state::{self, Live};
use anyhow::Result;
use serde_json::{json, Value};
use std::io::IsTerminal;
use std::path::Path;

pub use crate::ops::{hunk_ids, resolve, Notes, Selection, EXIT_NOT_READ, EXIT_NO_REVIEW, EXIT_SELECTION};

fn print_json(v: &Value) {
    println!("{}", serde_json::to_string_pretty(v).expect("json"));
}

/// Print an outcome as JSON and return its exit code.
fn emit(o: Outcome) -> i32 {
    print_json(&o.value);
    o.code
}

/// Print an outcome as JSON, or its error as text.
fn emit_as(o: Outcome, json_out: bool) -> i32 {
    match o.error() {
        Some(e) if !json_out => {
            eprintln!("revu: {e}");
            o.code
        }
        _ => emit(o),
    }
}

/// The strings of a JSON array.
fn strs(v: &Value) -> Vec<String> {
    v.as_array().into_iter().flatten().filter_map(|x| x.as_str().map(str::to_string)).collect()
}

pub fn list(files: &[FileDiff], json_out: bool, with_diff: bool, notes: &Notes) -> i32 {
    if json_out {
        print_json(&ops::list(files, with_diff, notes));
        return 0;
    }
    let ids = hunk_ids(files);
    if files.is_empty() {
        println!("No changes.");
        return 0;
    }
    let w = files.iter().map(|f| f.path.chars().count()).max().unwrap_or(0);
    let mut n = 0;
    for (f, file_ids) in files.iter().zip(&ids) {
        for (hi, id) in file_ids.iter().enumerate() {
            n += 1;
            let (add, del) = counts(f, hi);
            let what = if f.hunks[hi].synthetic {
                f.hunks[hi].header.clone()
            } else {
                let tag = if f.whole_file() { format!("[{}] ", f.label()) } else { String::new() };
                format!("{tag}{}  +{add} -{del}", f.hunks[hi].header)
            };
            println!("{id}  {:<w$}  {what}", f.path);
            if let Some(n) = notes.get(id) {
                println!("          note: {n}");
            }
            if with_diff && !f.hunks[hi].synthetic {
                print!("{}", f.hunks[hi].raw);
                println!();
            }
        }
    }
    if std::io::stdout().is_terminal() {
        eprintln!(
            "\n{n} hunk(s) in {} file(s). `revu show <id>` · `revu accept <id>` · `revu reject <id>`",
            files.len()
        );
    }
    0
}

pub fn show(files: &[FileDiff], sel: &Selection, json_out: bool, notes: &Notes) -> i32 {
    if json_out {
        return emit(ops::show(files, sel, notes));
    }
    let ids = hunk_ids(files);
    let picked = match resolve(files, &ids, sel) {
        Ok(p) => p,
        Err(e) => return selection_error(&e, json_out),
    };
    for (i, &(fi, hi)) in picked.iter().enumerate() {
        let f = &files[fi];
        if i > 0 {
            println!();
        }
        println!("# {}  {}  ({})", ids[fi][hi], f.path, f.label());
        if let Some(n) = notes.get(&ids[fi][hi]) {
            println!("# note: {n}");
        }
        let h = &f.hunks[hi];
        if h.synthetic {
            println!("{}", h.header);
            // A preview (the start of a large new file).
            h.lines.iter().for_each(|l| println!("+{}", l.text));
        } else {
            print!("{}", h.raw);
        }
    }
    0
}

fn selection_error(e: &str, json_out: bool) -> i32 {
    if json_out {
        print_json(&json!({ "error": e }));
    } else {
        eprintln!("revu: {e}");
    }
    EXIT_SELECTION
}

/// Accept (stage) or reject (revert) the selected hunks right away. With a
/// base branch, accept only approves and reject stages a revert.
pub fn decide(
    root: &Path,
    files: Vec<FileDiff>,
    sel: &Selection,
    d: Decision,
    json_out: bool,
    base: Option<Base>,
) -> Result<i32> {
    let branch = base.is_some();
    let o = ops::decide(root, files, sel, d, base)?;
    if json_out || o.error().is_some() {
        return Ok(emit_as(o, json_out));
    }
    let v = &o.value;
    let affected = strs(&v["hunks"]);
    let failed = strs(&v["failed"]);
    if affected.is_empty() {
        // Nothing applied; the errors below say why.
    } else if d == Decision::Accept && branch {
        println!(
            "approved {} hunk(s): {} (with --base, accepted hunks stay as they are)",
            affected.len(),
            affected.join(" ")
        );
    } else if d == Decision::Accept {
        println!("staged {} hunk(s): {}", affected.len(), affected.join(" "));
    } else if branch {
        println!("reverted {} hunk(s): {} (staged as a new change; commit it)", affected.len(), affected.join(" "));
    } else {
        println!("reverted {} hunk(s): {}", affected.len(), affected.join(" "));
    }
    if let Some(b) = v["backup"].as_str() {
        println!("original diff saved: {b}");
    }
    if !v["undo"].is_null() {
        println!("undo with: revu undo");
    }
    for p in strs(&v["unstaged"]) {
        eprintln!("revu: warning: {}", apply::unstaged_note(&p));
    }
    for e in strs(&v["errors"]) {
        eprintln!("revu: error: {e}");
    }
    if !failed.is_empty() {
        eprintln!("revu: not applied, still pending: {}", failed.join(" "));
    }
    Ok(o.code)
}

/// Undo the last change revu made, or list them.
pub fn undo(root: &Path, list: bool, force: bool, json_out: bool) -> Result<i32> {
    if list {
        if json_out {
            print_json(&ops::undo_list(root)?);
            return Ok(0);
        }
        let all = crate::undo::list(root)?;
        if all.is_empty() {
            println!("Nothing to undo yet.");
        } else {
            for e in &all {
                let state = if e.undone { "undone" } else { "      " };
                println!("{}  {state}  {:>8}  {}  ({} file(s))", e.id, state::ago(e.created), e.command, e.paths.len());
            }
        }
        return Ok(0);
    }
    let o = ops::undo(root, force);
    if json_out || o.error().is_some() {
        return Ok(emit_as(o, json_out));
    }
    let v = &o.value;
    let files = strs(&v["files"]);
    println!(
        "revu: undid `{}`: {} file(s) are back as they were.",
        v["undone"].as_str().unwrap_or_default(),
        files.len()
    );
    for p in &files {
        println!("  {p}");
    }
    if v["forced"].as_array().is_some_and(|f| !f.is_empty()) {
        println!(
            "  edits made since were overwritten; copies are in .revu/trash/undo-{}/",
            v["id"].as_str().unwrap_or_default()
        );
    }
    Ok(0)
}

const STALE_BANNER: &str = "> **Stale review:** files changed after this review was written. \
Line numbers and diffs below may not match the code any more; re-read the code before editing.\n\n";

/// Close the open review. With `id`, only if it is that review; without,
/// only if `revu feedback` printed it, so a review written while the agent
/// was working on an earlier one is not closed unread.
pub fn done(root: &Path, id: Option<&str>, json_out: bool) -> Result<i32> {
    if !json_out {
        if let Some(st) = state::load(root)?.filter(|st| st.status == state::Status::Open && !st.replies.is_empty()) {
            let unanswered = (1..=st.items.len()).filter(|i| !st.replies.contains_key(i)).count();
            let would_close = match id {
                Some(id) => !id.trim().is_empty() && st.id.starts_with(id.trim()),
                None => st.read,
            };
            if unanswered > 0 && would_close {
                eprintln!("revu: note: {unanswered} item(s) of review {} have no reply (`revu reply <n> ...`).", st.id);
            }
        }
    }
    let o = ops::done(root, id)?;
    if json_out || o.error().is_some() {
        return Ok(emit_as(o, json_out));
    }
    println!("revu: review {} marked done.", o.value["id"].as_str().unwrap_or_default());
    Ok(0)
}

/// Leave the agent's note on a hunk (an empty text removes it).
pub fn annotate(root: &Path, files: &[FileDiff], id: &str, text: &str, json_out: bool) -> Result<i32> {
    let o = ops::annotate(root, files, id, text)?;
    if json_out || o.error().is_some() {
        return Ok(emit_as(o, json_out));
    }
    let (full, file) = (o.value["hunk"].as_str().unwrap_or_default(), o.value["file"].as_str().unwrap_or_default());
    if o.value["note"].is_null() {
        println!("note removed from {full} ({file})");
    } else {
        println!("note added to {full} ({file})");
    }
    Ok(0)
}

/// Answer item `n` of the open review (or of review `id`).
pub fn reply(root: &Path, n: usize, text: &str, id: Option<&str>, json_out: bool) -> Result<i32> {
    let o = ops::reply(root, n, text, id)?;
    if json_out || o.error().is_some() {
        return Ok(emit_as(o, json_out));
    }
    let id = o.value["id"].as_str().unwrap_or_default();
    let left: Vec<String> = o.value["unanswered"].as_array().into_iter().flatten().map(|v| v.to_string()).collect();
    if left.is_empty() {
        println!("revu: replied to item {n} of review {id}; every item has a reply.");
    } else {
        println!("revu: replied to item {n} of review {id}; still unanswered: {}.", left.join(", "));
    }
    Ok(0)
}

/// Print the open review.
pub fn feedback(root: &Path, json_out: bool) -> Result<i32> {
    if json_out {
        print_json(&ops::feedback(root)?);
        return Ok(0);
    }
    let (st, live) = state::live(root)?;
    match (live, st) {
        (Live::Open | Live::Stale, Some(st)) => {
            state::mark_read(root, &st)?;
            if live == Live::Stale {
                print!("{STALE_BANNER}");
            }
            println!(
                "> Review {} ({}). When it is addressed: `revu feedback --done {}`\n",
                st.id,
                live.as_str(),
                st.id
            );
            print_changed(root, &st);
            print!("{}", state::markdown(root, &st)?);
            print!("{}", state::replies_markdown(&st));
            Ok(0)
        }
        (Live::Done, Some(st)) => {
            eprintln!(
                "revu: no open review (the last one, {}, was marked done {}).",
                st.id,
                state::ago(st.done_at.unwrap_or(st.created))
            );
            Ok(EXIT_NO_REVIEW)
        }
        _ => {
            eprintln!("revu: no review yet. A person writes one by running `revu` and pressing w.");
            Ok(EXIT_NO_REVIEW)
        }
    }
}

/// A note listing the reviewed files whose content changed since the review.
fn print_changed(root: &Path, st: &state::ReviewState) {
    if let Some(changed) = st.changed_files(root).filter(|c| !c.is_empty()) {
        let list: Vec<String> = changed.iter().map(|p| format!("`{p}`")).collect();
        print!("> **Changed since this review:** {}\n\n", list.join(", "));
    }
}

fn find_review(root: &Path, id: &str, json_out: bool) -> std::result::Result<state::ReviewState, i32> {
    state::find(root, id).map_err(|e| selection_error(&e.to_string(), json_out))
}

/// Print any review from the history, with the files changed since.
pub fn show_review(root: &Path, id: &str, json_out: bool) -> Result<i32> {
    if json_out {
        return Ok(emit(ops::show_review(root, id)?));
    }
    let st = match find_review(root, id, json_out) {
        Ok(st) => st,
        Err(code) => return Ok(code),
    };
    let status = ops::standing(root, &st.id)?;
    println!("> Review {} ({status}, written {}).\n", st.id, state::ago(st.created));
    print_changed(root, &st);
    print!("{}", state::markdown(root, &st)?);
    print!("{}", state::replies_markdown(&st));
    Ok(0)
}

/// Make an earlier review the open one again.
pub fn reopen(root: &Path, id: &str, json_out: bool) -> Result<i32> {
    let o = ops::reopen(root, id)?;
    if json_out || o.error().is_some() {
        return Ok(emit_as(o, json_out));
    }
    println!(
        "revu: review {} is open again ({}). Read it with `revu feedback`.",
        o.value["id"].as_str().unwrap_or_default(),
        o.value["status"].as_str().unwrap_or_default()
    );
    Ok(0)
}

/// Every review written in this repo, newest first.
pub fn history(root: &Path, json_out: bool) -> Result<i32> {
    if json_out {
        print_json(&ops::history(root)?);
        return Ok(0);
    }
    let all = state::history(root)?;
    if all.is_empty() {
        println!("No reviews yet. A person writes one by running `revu` and pressing w.");
        return Ok(0);
    }
    for (st, standing) in &all {
        let changed = match st.changed_files(root) {
            None => "files: unknown".to_string(),
            Some(c) if c.is_empty() => format!("{} file(s), none changed since", st.files.len()),
            Some(c) => format!("{} file(s), {} changed since: {}", st.files.len(), c.len(), c.join(", ")),
        };
        let base = st.base.as_ref().map(|b| format!(" vs {b}")).unwrap_or_default();
        let replies = if st.replies.is_empty() {
            String::new()
        } else {
            format!("  {}/{} replied", st.replies.len(), st.items.len())
        };
        println!(
            "{}  {:<8} {:>8}{base}  {}✓ {}✗ {}○  {changed}{replies}",
            st.id,
            standing.as_str(),
            state::ago(st.created),
            st.accepted,
            st.rejected,
            st.pending
        );
    }
    Ok(0)
}

/// One-shot overview of pending changes and the review state.
pub fn status(
    root: &Path,
    files: &[FileDiff],
    json_out: bool,
    base: Option<&Base>,
    conflicts: &[String],
) -> Result<i32> {
    if json_out {
        print_json(&ops::status(root, files, base, conflicts)?);
        return Ok(0);
    }
    let hunks: usize = files.iter().map(|f| f.hunks.len()).sum();
    let (st, live) = state::live(root)?;
    match base {
        Some(b) => println!(
            "changes: {} file(s), {hunks} hunk(s) on {} since {} ({})",
            files.len(),
            b.branch,
            b.name,
            b.short()
        ),
        None => println!("changes: {} file(s), {hunks} hunk(s) not staged", files.len()),
    }
    let line = match (&st, live) {
        (Some(st), Live::Open) => format!(
            "open ({}{}): {} rejected{}, {} accepted. Read it with `revu feedback`.",
            state::ago(st.created),
            st.base.as_ref().map(|b| format!(", branch review against {b}")).unwrap_or_default(),
            st.rejected,
            if st.improve > 0 { format!(" ({} to improve)", st.improve) } else { String::new() },
            st.accepted
        ),
        (Some(st), Live::Stale) => format!(
            "stale ({}): files changed since it was written. Read it with `revu feedback`.",
            state::ago(st.created)
        ),
        (Some(st), Live::Done) => format!("done ({})", state::ago(st.done_at.unwrap_or(st.created))),
        _ => "none".into(),
    };
    if !conflicts.is_empty() {
        println!(
            "conflicts: {} unmerged file(s): {}. Resolve them before reviewing.",
            conflicts.len(),
            conflicts.join(", ")
        );
    }
    println!("review:  {line}");
    Ok(0)
}

pub const GUIDE: &str = include_str!("../docs/agent-guide.md");
