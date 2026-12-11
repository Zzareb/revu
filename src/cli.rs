//! Non-interactive commands for agents and scripts.
//!
//! Exit codes: 0 success, 1 error, 2 bad selection (unknown/ambiguous id),
//! 3 no open review (`revu feedback` in text mode).

use crate::apply;
use crate::diff::{Base, FileDiff, LineKind};
use crate::review::{Decision, Review};
use crate::state::{self, Live};
use anyhow::Result;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::IsTerminal;
use std::path::Path;

pub const EXIT_SELECTION: i32 = 2;
pub const EXIT_NO_REVIEW: i32 = 3;
/// `revu feedback --done` refused: the open review was not read yet, or is
/// not the one named.
pub const EXIT_NOT_READ: i32 = 4;

fn fnv1a(parts: &[&[u8]]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for p in parts {
        for b in *p {
            h ^= *b as u64;
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
        h ^= 0xff;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// Stable short ids for every hunk. They hash the file path and the hunk's
/// lines but not its `@@` line numbers, so an id survives other hunks of the
/// same file being accepted or reverted.
pub fn hunk_ids(files: &[FileDiff]) -> Vec<Vec<String>> {
    let mut seen: HashMap<u64, usize> = HashMap::new();
    files
        .iter()
        .map(|f| {
            f.hunks
                .iter()
                .map(|h| {
                    let body = if h.synthetic {
                        format!("{:?}{}", f.kind, h.header)
                    } else {
                        h.raw.split_once('\n').map(|(_, b)| b.to_string()).unwrap_or_default()
                    };
                    let mut x = fnv1a(&[f.path.as_bytes(), body.as_bytes()]);
                    let n = seen.entry(x).or_insert(0);
                    *n += 1;
                    if *n > 1 {
                        x = fnv1a(&[f.path.as_bytes(), body.as_bytes(), n.to_string().as_bytes()]);
                    }
                    format!("{:08x}", (x >> 32) as u32 ^ x as u32)
                })
                .collect()
        })
        .collect()
}

#[derive(Debug, Default, Clone)]
pub struct Selection {
    pub ids: Vec<String>,
    pub files: Vec<String>,
    pub all: bool,
}

/// Resolve a selection to (file, hunk) pairs. Ids may be unique prefixes (min 4 chars).
pub fn resolve(
    files: &[FileDiff],
    ids: &[Vec<String>],
    sel: &Selection,
) -> std::result::Result<Vec<(usize, usize)>, String> {
    let all: Vec<(usize, usize)> =
        ids.iter().enumerate().flat_map(|(f, hs)| (0..hs.len()).map(move |h| (f, h))).collect();
    if sel.all {
        return Ok(all);
    }
    let mut out = Vec::new();
    for raw in &sel.ids {
        let id = raw.trim().to_ascii_lowercase();
        if id.len() < 4 {
            return Err(format!("hunk id {raw:?} is too short (use at least 4 characters)"));
        }
        let m: Vec<_> = all.iter().copied().filter(|&(f, h)| ids[f][h].starts_with(&id)).collect();
        match m.len() {
            0 => return Err(format!("no hunk with id {raw:?} (run `revu list` for current ids)")),
            1 => out.push(m[0]),
            _ => return Err(format!("hunk id {raw:?} is ambiguous; use more characters")),
        }
    }
    for p in &sel.files {
        let p = p.trim_start_matches("./");
        let Some(fi) = files.iter().position(|f| f.path == p) else {
            return Err(format!("no changes in file {p:?} (paths are relative to the repo root)"));
        };
        out.extend((0..files[fi].hunks.len()).map(|h| (fi, h)));
    }
    if out.is_empty() {
        return Err("nothing selected: give hunk ids, --file PATH or --all".into());
    }
    out.sort();
    out.dedup();
    Ok(out)
}

fn counts(f: &FileDiff, hi: usize) -> (usize, usize) {
    let h = &f.hunks[hi];
    let add = h.lines.iter().filter(|l| l.kind == LineKind::Add).count();
    let del = h.lines.iter().filter(|l| l.kind == LineKind::Del).count();
    (add, del)
}

/// The agent's notes on hunks, by hunk id (`revu annotate`).
pub type Notes = std::collections::BTreeMap<String, String>;

fn hunk_json(f: &FileDiff, hi: usize, id: &str, with_diff: bool, notes: &Notes) -> Value {
    let h = &f.hunks[hi];
    let (add, del) = counts(f, hi);
    let mut v = json!({
        "id": id,
        "file": f.path,
        "kind": f.label(),
        "header": h.header,
        "old_start": h.old_start,
        "old_lines": h.old_len,
        "new_start": h.new_start,
        "new_lines": h.new_len,
        "added": add,
        "removed": del,
        "whole_file": f.whole_file(),
        "note": notes.get(id),
    });
    if with_diff {
        v["diff"] = if h.synthetic { Value::Null } else { Value::String(h.raw.clone()) };
    }
    v
}

fn print_json(v: &Value) {
    println!("{}", serde_json::to_string_pretty(v).expect("json"));
}

pub fn list(files: &[FileDiff], json_out: bool, with_diff: bool, notes: &Notes) -> i32 {
    let ids = hunk_ids(files);
    if json_out {
        let hunks: Vec<Value> = files
            .iter()
            .enumerate()
            .flat_map(|(fi, f)| (0..f.hunks.len()).map(move |hi| (fi, f, hi)))
            .map(|(fi, f, hi)| hunk_json(f, hi, &ids[fi][hi], with_diff, notes))
            .collect();
        print_json(&json!({ "files": files.len(), "hunks": hunks }));
        return 0;
    }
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
    let ids = hunk_ids(files);
    let picked = match resolve(files, &ids, sel) {
        Ok(p) => p,
        Err(e) => return selection_error(&e, json_out),
    };
    if json_out {
        let hunks: Vec<Value> = picked.iter().map(|&(f, h)| hunk_json(&files[f], h, &ids[f][h], true, notes)).collect();
        print_json(&json!({ "hunks": hunks }));
        return 0;
    }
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
    let ids = hunk_ids(&files);
    let picked = match resolve(&files, &ids, sel) {
        Ok(p) => p,
        Err(e) => return Ok(selection_error(&e, json_out)),
    };
    let mut review = Review::new(files);
    review.base = base;
    for &(f, h) in &picked {
        review.decide(f, h, d);
    }
    // Whole-file changes expand to every hunk of the file; report what actually happens.
    let affected: Vec<(usize, usize)> = review
        .decisions
        .iter()
        .enumerate()
        .flat_map(|(f, ds)| ds.iter().enumerate().filter(|(_, x)| **x == d).map(move |(h, _)| (f, h)))
        .collect::<Vec<_>>();
    let out = apply::apply(root, &review)?;
    // Report only what was applied: a file whose patch failed is left as it was.
    let (done, not_done): (Vec<_>, Vec<_>) =
        affected.into_iter().partition(|&(f, _)| !out.failed.contains(&review.files[f].path));
    let affected: Vec<String> = done.into_iter().map(|(f, h)| ids[f][h].clone()).collect();
    let failed: Vec<String> = not_done.into_iter().map(|(f, h)| ids[f][h].clone()).collect();
    let rel = |p: &Path| p.strip_prefix(root).unwrap_or(p).display().to_string();
    let action = if d == Decision::Accept { "accept" } else { "reject" };
    let branch = review.base.is_some();
    if json_out {
        print_json(&json!({
            "action": action,
            "base": review.base.as_ref().map(|b| b.name.clone()),
            "hunks": affected,
            "failed": failed,
            "staged": out.staged,
            "reverted": out.reverted,
            "backup": out.backup.as_deref().map(rel),
            "errors": out.errors,
            "unstaged": out.unstaged,
            "undo": out.undo,
        }));
    } else {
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
        if let Some(b) = &out.backup {
            println!("original diff saved: {}", rel(b));
        }
        if out.undo.is_some() {
            println!("undo with: revu undo");
        }
        for p in &out.unstaged {
            eprintln!("revu: warning: {}", apply::unstaged_note(p));
        }
        for e in &out.errors {
            eprintln!("revu: error: {e}");
        }
        if !failed.is_empty() {
            eprintln!("revu: not applied, still pending: {}", failed.join(" "));
        }
    }
    Ok(if out.errors.is_empty() { 0 } else { 1 })
}

/// Undo the last change revu made, or list them.
pub fn undo(root: &Path, list: bool, force: bool, json_out: bool) -> Result<i32> {
    if list {
        let all = crate::undo::list(root)?;
        if json_out {
            let v: Vec<Value> = all
                .iter()
                .map(|e| json!({ "id": e.id, "created": e.created, "command": e.command, "files": e.paths, "undone": e.undone }))
                .collect();
            print_json(&json!({ "changes": v }));
        } else if all.is_empty() {
            println!("Nothing to undo yet.");
        } else {
            for e in &all {
                let state = if e.undone { "undone" } else { "      " };
                println!("{}  {state}  {:>8}  {}  ({} file(s))", e.id, state::ago(e.created), e.command, e.paths.len());
            }
        }
        return Ok(0);
    }
    match crate::undo::undo(root, force) {
        Ok(u) => {
            if json_out {
                print_json(
                    &json!({ "undone": u.entry.command, "id": u.entry.id, "files": u.entry.paths, "forced": u.forced }),
                );
            } else {
                println!("revu: undid `{}`: {} file(s) are back as they were.", u.entry.command, u.entry.paths.len());
                for p in &u.entry.paths {
                    println!("  {p}");
                }
                if !u.forced.is_empty() {
                    println!("  edits made since were overwritten; copies are in .revu/trash/undo-{}/", u.entry.id);
                }
            }
            Ok(0)
        }
        Err(e) => {
            report_error(&e.to_string(), json_out);
            Ok(1)
        }
    }
}

fn review_json(root: &Path, st: Option<&state::ReviewState>, live: Live, with_markdown: bool) -> Result<Value> {
    let mut v = json!({ "status": live.as_str() });
    if let Some(st) = st {
        v["id"] = json!(st.id);
        v["created"] = json!(st.created);
        v["created_ago"] = json!(state::ago(st.created));
        v["applied"] = json!(st.applied);
        v["accepted"] = json!(st.accepted);
        v["rejected"] = json!(st.rejected);
        v["pending"] = json!(st.pending);
        v["path"] =
            json!(state::history_path(root, &st.id).strip_prefix(root).unwrap_or(Path::new("")).display().to_string());
        if let Some(d) = st.done_at {
            v["done_at"] = json!(d);
        }
        if let Some(b) = &st.base {
            v["base"] = json!(b);
        }
        v["files"] = json!(st.files.iter().map(|f| &f.path).collect::<Vec<_>>());
        v["items"] = json!(st.items);
        v["replies"] = json!(st.replies);
        v["changed_files"] = json!(st.changed_files(root));
        if with_markdown && matches!(live, Live::Open | Live::Stale) {
            v["markdown"] = json!(state::markdown(root, st)?);
        }
    }
    Ok(v)
}

const STALE_BANNER: &str = "> **Stale review:** files changed after this review was written. \
Line numbers and diffs below may not match the code any more; re-read the code before editing.\n\n";

fn report_error(e: &str, json_out: bool) {
    if json_out {
        print_json(&json!({ "error": e }));
    } else {
        eprintln!("revu: {e}");
    }
}

/// Close the open review. With `id`, only if it is that review; without,
/// only if `revu feedback` printed it, so a review written while the agent
/// was working on an earlier one is not closed unread.
pub fn done(root: &Path, id: Option<&str>, json_out: bool) -> Result<i32> {
    let st = match state::load(root)? {
        Some(st) if st.status == state::Status::Open => st,
        Some(st) => {
            report_error(&format!("no open review (the latest, {}, is already done)", st.id), json_out);
            return Ok(EXIT_NO_REVIEW);
        }
        None => {
            report_error("no review has been written yet", json_out);
            return Ok(EXIT_NO_REVIEW);
        }
    };
    match id {
        Some(id) if !st.id.starts_with(id.trim()) || id.trim().is_empty() => {
            report_error(
                &format!(
                    "review {id} is not the open review: the open one is {}. Read it with `revu feedback`.",
                    st.id
                ),
                json_out,
            );
            return Ok(EXIT_NOT_READ);
        }
        None if !st.read => {
            report_error(
                &format!(
                    "review {} has not been read yet (it may have been written while you worked). \
                     Run `revu feedback`, address it, then `revu feedback --done {}`.",
                    st.id, st.id
                ),
                json_out,
            );
            return Ok(EXIT_NOT_READ);
        }
        _ => {}
    }
    let unanswered = (1..=st.items.len()).filter(|i| !st.replies.contains_key(i)).count();
    if !st.replies.is_empty() && unanswered > 0 && !json_out {
        eprintln!("revu: note: {unanswered} item(s) of review {} have no reply (`revu reply <n> ...`).", st.id);
    }
    let st = state::mark_done(root)?;
    if json_out {
        print_json(&review_json(root, Some(&st), Live::Done, false)?);
    } else {
        println!("revu: review {} marked done.", st.id);
    }
    Ok(0)
}

/// Leave the agent's note on a hunk (an empty text removes it).
pub fn annotate(root: &Path, files: &[FileDiff], id: &str, text: &str, json_out: bool) -> Result<i32> {
    let ids = hunk_ids(files);
    let sel = Selection { ids: vec![id.to_string()], ..Default::default() };
    let (f, h) = match resolve(files, &ids, &sel) {
        Ok(p) => p[0],
        Err(e) => return Ok(selection_error(&e, json_out)),
    };
    let full = &ids[f][h];
    crate::notes::set(root, full, text, &ids)?;
    let removed = text.trim().is_empty();
    if json_out {
        print_json(&json!({ "hunk": full, "file": files[f].path, "note": (!removed).then(|| text.trim()) }));
    } else if removed {
        println!("note removed from {full} ({})", files[f].path);
    } else {
        println!("note added to {full} ({})", files[f].path);
    }
    Ok(0)
}

/// Answer item `n` of the open review (or of review `id`).
pub fn reply(root: &Path, n: usize, text: &str, id: Option<&str>, json_out: bool) -> Result<i32> {
    let st = match id {
        Some(id) => match find_review(root, id, json_out) {
            Ok(st) => st,
            Err(code) => return Ok(code),
        },
        None => match state::load(root)? {
            Some(st) if st.status == state::Status::Open => st,
            _ => {
                report_error("no open review to reply to (pass --id for an earlier one)", json_out);
                return Ok(EXIT_NO_REVIEW);
            }
        },
    };
    if text.trim().is_empty() {
        report_error("the reply is empty", json_out);
        return Ok(EXIT_SELECTION);
    }
    let st = match state::reply(root, &st, n, text) {
        Ok(st) => st,
        Err(e) => {
            report_error(&e.to_string(), json_out);
            return Ok(EXIT_SELECTION);
        }
    };
    let left: Vec<usize> = (1..=st.items.len()).filter(|i| !st.replies.contains_key(i)).collect();
    if json_out {
        print_json(
            &json!({ "id": st.id, "item": n, "replied": st.replies.len(), "items": st.items.len(), "unanswered": left }),
        );
    } else if left.is_empty() {
        println!("revu: replied to item {n} of review {}; every item has a reply.", st.id);
    } else {
        let left: Vec<String> = left.iter().map(usize::to_string).collect();
        println!("revu: replied to item {n} of review {}; still unanswered: {}.", st.id, left.join(", "));
    }
    Ok(0)
}

/// Print the open review.
pub fn feedback(root: &Path, json_out: bool) -> Result<i32> {
    let (st, live) = state::live(root)?;
    if json_out {
        print_json(&review_json(root, st.as_ref(), live, true)?);
        if let (Live::Open | Live::Stale, Some(st)) = (live, &st) {
            state::mark_read(root, st)?;
        }
        return Ok(0);
    }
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
    let st = match find_review(root, id, json_out) {
        Ok(st) => st,
        Err(code) => return Ok(code),
    };
    let standing = state::history(root)?.into_iter().find(|(s, _)| s.id == st.id).map(|(_, s)| s);
    let status = standing.map_or("done", |s| s.as_str());
    if json_out {
        let mut v = review_json(root, Some(&st), Live::Done, false)?;
        v["status"] = json!(status);
        v["markdown"] = json!(state::markdown(root, &st)?);
        print_json(&v);
        return Ok(0);
    }
    println!("> Review {} ({status}, written {}).\n", st.id, state::ago(st.created));
    print_changed(root, &st);
    print!("{}", state::markdown(root, &st)?);
    print!("{}", state::replies_markdown(&st));
    Ok(0)
}

/// Make an earlier review the open one again.
pub fn reopen(root: &Path, id: &str, json_out: bool) -> Result<i32> {
    if let Err(code) = find_review(root, id, json_out) {
        return Ok(code);
    }
    let st = state::reopen(root, id)?;
    let (_, live) = state::live(root)?;
    if json_out {
        print_json(&review_json(root, Some(&st), live, false)?);
    } else {
        println!("revu: review {} is open again ({}). Read it with `revu feedback`.", st.id, live.as_str());
    }
    Ok(0)
}

/// Every review written in this repo, newest first.
pub fn history(root: &Path, json_out: bool) -> Result<i32> {
    let all = state::history(root)?;
    if json_out {
        let reviews: Vec<Value> = all
            .iter()
            .map(|(st, standing)| {
                let mut v = review_json(root, Some(st), Live::Done, false)?;
                v["status"] = json!(standing.as_str());
                Ok(v)
            })
            .collect::<Result<_>>()?;
        print_json(&json!({ "reviews": reviews }));
        return Ok(0);
    }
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
    let hunks: usize = files.iter().map(|f| f.hunks.len()).sum();
    let (st, live) = state::live(root)?;
    if json_out {
        print_json(&json!({
            "changes": {
                "files": files.len(),
                "hunks": hunks,
                "base": base.map(|b| b.name.clone()),
                "merge_base": base.map(|b| b.merge_base.clone()),
                "conflicts": conflicts,
            },
            "review": review_json(root, st.as_ref(), live, false)?,
        }));
        return Ok(0);
    }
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
            "open ({}{}): {} rejected, {} accepted. Read it with `revu feedback`.",
            state::ago(st.created),
            st.base.as_ref().map(|b| format!(", branch review against {b}")).unwrap_or_default(),
            st.rejected,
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
