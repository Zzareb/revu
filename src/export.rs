//! `revu export --format json|html`: a written review as a versioned JSON
//! document for scripts and agents, or as one self-contained HTML page to
//! share with a person. `preview_html` shows a review before it is written.

use crate::feedback::line_label;
use crate::review::{Decision, FileStatus, Review};
use crate::state::{self, LineComment, ReviewState};
use anyhow::{bail, Result};
use serde::Serialize;
use std::fmt::Write;
use std::path::Path;

/// Bumped when a field is removed or changes meaning. Adding a field does not
/// bump it: readers must ignore fields they do not know.
pub const SCHEMA_VERSION: u32 = 1;

/// JSON Schema (draft 2020-12) of the document `revu export --format json` prints.
pub const SCHEMA: &str = include_str!("../docs/review.schema.json");

pub const SCHEMA_URL: &str = "https://raw.githubusercontent.com/Zzareb/revu/main/docs/review.schema.json";

#[derive(Serialize)]
pub struct Document {
    #[serde(rename = "$schema")]
    pub schema: &'static str,
    pub schema_version: u32,
    pub generator: Generator,
    pub id: String,
    /// open, stale, done or replaced.
    pub status: String,
    /// Unix seconds.
    pub created: u64,
    /// The same time, RFC 3339 in UTC.
    pub created_at: String,
    pub done_at: Option<u64>,
    /// Whether the decisions were applied to the repository (false for review-only modes).
    pub applied: bool,
    /// The base branch of a branch review.
    pub base: Option<String>,
    pub counts: Counts,
    pub note: String,
    pub items: Vec<Item>,
    pub comments: Vec<LineComment>,
    pub files: Vec<File>,
    /// The feedback exactly as the agent reads it.
    pub markdown: String,
}

#[derive(Serialize)]
pub struct Generator {
    pub name: &'static str,
    pub version: &'static str,
}

#[derive(Serialize)]
pub struct Counts {
    pub accepted: usize,
    /// Every rejected hunk: discarded ones and those to improve.
    pub rejected: usize,
    pub pending: usize,
    /// Of the rejected hunks, those left in place for the agent to improve.
    pub improve: usize,
}

#[derive(Serialize)]
pub struct Item {
    pub number: usize,
    pub title: String,
    pub reply: Option<String>,
}

#[derive(Serialize)]
pub struct File {
    pub path: String,
    /// Whether the file changed since the review was written.
    pub changed_since: bool,
}

/// The review `id`, or the latest one.
pub fn document(root: &Path, id: Option<&str>) -> Result<Document> {
    let st = match id {
        Some(id) => state::find(root, id)?,
        None => match state::load(root)? {
            Some(st) => st,
            None => bail!("no review has been written yet. Run `revu` and press w first."),
        },
    };
    let status = state::history(root)?
        .into_iter()
        .find(|(s, _)| s.id == st.id)
        .map_or_else(|| "done".to_string(), |(_, s)| s.as_str().to_string());
    let markdown = state::markdown(root, &st)?;
    Ok(build(root, &st, status, markdown))
}

fn build(root: &Path, st: &ReviewState, status: String, markdown: String) -> Document {
    let changed = st.changed_files(root).unwrap_or_default();
    Document {
        schema: SCHEMA_URL,
        schema_version: SCHEMA_VERSION,
        generator: Generator { name: "revu", version: env!("CARGO_PKG_VERSION") },
        id: st.id.clone(),
        status,
        created: st.created,
        created_at: rfc3339(st.created),
        done_at: st.done_at,
        applied: st.applied,
        base: st.base.clone(),
        counts: Counts { accepted: st.accepted, rejected: st.rejected, pending: st.pending, improve: st.improve },
        note: st.note.clone(),
        items: st
            .items
            .iter()
            .enumerate()
            .map(|(i, t)| Item { number: i + 1, title: t.clone(), reply: st.replies.get(&(i + 1)).cloned() })
            .collect(),
        comments: st.comments.clone(),
        files: st
            .files
            .iter()
            .map(|f| File { path: f.path.clone(), changed_since: changed.contains(&f.path) })
            .collect(),
        markdown,
    }
}

pub fn json(doc: &Document) -> String {
    serde_json::to_string_pretty(doc).expect("json") + "\n"
}

/// Unix seconds as `YYYY-MM-DDTHH:MM:SSZ`.
pub fn rfc3339(t: u64) -> String {
    let (days, secs) = (t / 86400, t % 86400);
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", secs / 3600, secs / 60 % 60, secs % 60)
}

fn esc(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '"' => o.push_str("&quot;"),
            '\'' => o.push_str("&#39;"),
            c => o.push(c),
        }
    }
    o
}

/// Inline markdown of revu's feedback: `code`, **bold**, and a line that is
/// all `_italic_`. Everything else is text.
fn inline(s: &str) -> String {
    let t = s.trim();
    if t.len() > 2 && t.starts_with('_') && t.ends_with('_') && !t[1..t.len() - 1].contains('_') {
        return format!("<em>{}</em>", inline(&t[1..t.len() - 1]));
    }
    let mut out = String::new();
    for (i, part) in s.split('`').enumerate() {
        if i % 2 == 1 && i < s.split('`').count() - 1 {
            let _ = write!(out, "<code>{}</code>", esc(part));
            continue;
        }
        let part = if i % 2 == 1 { format!("`{part}") } else { part.to_string() };
        for (j, b) in part.split("**").enumerate() {
            if j % 2 == 1 && j < part.split("**").count() - 1 {
                let _ = write!(out, "<strong>{}</strong>", esc(b));
            } else if j % 2 == 1 {
                let _ = write!(out, "**{}", esc(b));
            } else {
                out.push_str(&esc(b));
            }
        }
    }
    out
}

/// A `<pre>` block; with `diff`, added, removed and `@@` lines are colored.
fn code_block(lines: &[&str], diff: bool) -> String {
    let mut code = String::new();
    for l in lines {
        let class = if !diff {
            ""
        } else if l.starts_with("@@") {
            " class=\"h\""
        } else if l.starts_with('+') {
            " class=\"a\""
        } else if l.starts_with('-') {
            " class=\"d\""
        } else {
            ""
        };
        let _ = write!(code, "<span{class}>{}</span>", esc(l));
    }
    format!("<pre class=\"code\">{code}</pre>\n")
}

/// The number of a numbered item heading: `## 3. ...` or `### 3. ...`.
fn item_number(heading: &str) -> Option<usize> {
    let (n, _) = heading.split_once(". ")?;
    n.parse().ok()
}

/// HTML of the feedback markdown revu writes (headings, paragraphs, lists,
/// fenced diffs). Each numbered item is followed by the agent's reply, if any.
/// The first heading and the instructions meant for the agent are left out.
fn body(md: &str, replies: &dyn Fn(usize) -> Option<String>) -> String {
    let mut out = String::new();
    let mut para: Vec<&str> = Vec::new();
    let mut list = false;
    let mut item: Option<usize> = None;
    let flush = |out: &mut String, para: &mut Vec<&str>, list: &mut bool| {
        if !para.is_empty() {
            let text: Vec<String> = para.iter().map(|l| inline(l)).collect();
            let _ = writeln!(out, "<p>{}</p>", text.join("<br>\n"));
            para.clear();
        }
        if *list {
            out.push_str("</ul>\n");
            *list = false;
        }
    };
    let reply = |out: &mut String, item: &mut Option<usize>| {
        if let Some(n) = item.take() {
            match replies(n) {
                Some(r) => {
                    let _ = writeln!(
                        out,
                        "<div class=\"reply\"><span class=\"who\">Agent reply</span><p>{}</p></div>",
                        esc(&r)
                    );
                }
                None => out.push_str("<div class=\"reply none\">No reply from the agent yet.</div>\n"),
            }
        }
    };
    let mut lines = md.lines();
    let mut first_heading = true;
    while let Some(line) = lines.next() {
        let trimmed = line.trim_end();
        let ticks = trimmed.chars().take_while(|&c| c == '`').count();
        if ticks >= 3 {
            flush(&mut out, &mut para, &mut list);
            let fence = &trimmed[..ticks];
            let lang = trimmed[ticks..].trim();
            let mut code = Vec::new();
            for l in lines.by_ref() {
                if l.trim_end() == fence {
                    break;
                }
                code.push(l);
            }
            out.push_str(&code_block(&code, lang == "diff"));
            continue;
        }
        if let Some(h) = trimmed.strip_prefix('#') {
            flush(&mut out, &mut para, &mut list);
            let level = 1 + h.chars().take_while(|&c| c == '#').count();
            let text = h.trim_start_matches('#').trim();
            if first_heading && level == 1 {
                first_heading = false;
                continue;
            }
            reply(&mut out, &mut item);
            item = item_number(text);
            let _ = writeln!(out, "<h{level}>{}</h{level}>", inline(text));
            continue;
        }
        if trimmed.is_empty() {
            flush(&mut out, &mut para, &mut list);
            continue;
        }
        if trimmed == "---" {
            flush(&mut out, &mut para, &mut list);
            continue;
        }
        if let Some(li) = trimmed.strip_prefix("- ") {
            if !para.is_empty() {
                flush(&mut out, &mut para, &mut list);
            }
            if !list {
                out.push_str("<ul>\n");
                list = true;
            }
            let _ = writeln!(out, "<li>{}</li>", inline(li));
            continue;
        }
        if list {
            flush(&mut out, &mut para, &mut list);
        }
        para.push(trimmed);
    }
    flush(&mut out, &mut para, &mut list);
    reply(&mut out, &mut item);
    out
}

/// The parts of the markdown that only tell the agent what to do.
fn for_humans(md: &str) -> String {
    let md = match md.rfind("\n---\n") {
        Some(i) if md[i..].contains("revu feedback --done") => &md[..i],
        _ => md,
    };
    md.lines()
        .filter(|l| {
            !l.starts_with("Please address every item below.")
                && !l.starts_with("instead of reapplying the same change.")
                && !l.starts_with("After addressing an item, answer it")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

const STYLE: &str = "
:root{color-scheme:light dark;--bg:#fff;--fg:#1f2328;--mute:#59636e;--line:#d1d9e0;--card:#f6f8fa;
--add:#dafbe1;--addfg:#116329;--del:#ffebe9;--delfg:#a40e26;--hunk:#ddf4ff;--hunkfg:#0550ae;--accent:#0969da}
@media (prefers-color-scheme:dark){:root{--bg:#0d1117;--fg:#e6edf3;--mute:#9198a1;--line:#3d444d;--card:#151b23;
--add:#12261e;--addfg:#7ee787;--del:#25171c;--delfg:#ff7b72;--hunk:#121d2f;--hunkfg:#79c0ff;--accent:#4493f8}}
*{box-sizing:border-box}
body{margin:0;background:var(--bg);color:var(--fg);font:15px/1.55 -apple-system,BlinkMacSystemFont,\"Segoe UI\",
Helvetica,Arial,sans-serif}
main{max-width:980px;margin:0 auto;padding:32px 24px 64px}
header{border-bottom:1px solid var(--line);padding-bottom:16px;margin-bottom:24px}
header h1{font-size:26px;margin:0 0 6px}
.meta{color:var(--mute);font-size:14px}
.meta span+span::before{content:\" · \"}
.badges{margin-top:12px;display:flex;gap:8px;flex-wrap:wrap}
.badge{border:1px solid var(--line);border-radius:999px;padding:2px 10px;font-size:13px;background:var(--card)}
.badge.ok{color:var(--addfg)}.badge.no{color:var(--delfg)}.badge.st{color:var(--accent)}
h2{font-size:20px;border-bottom:1px solid var(--line);padding-bottom:4px;margin-top:32px}
h3{font-size:16px;margin-top:24px}
code{font:13px/1.45 ui-monospace,SFMono-Regular,\"SF Mono\",Menlo,Consolas,monospace;background:var(--card);
border-radius:4px;padding:1px 5px}
pre.code{font:13px/1.45 ui-monospace,SFMono-Regular,\"SF Mono\",Menlo,Consolas,monospace;background:var(--card);
border:1px solid var(--line);border-radius:6px;padding:8px 0;overflow-x:auto}
pre.code span{display:block;min-height:1.45em;padding:0 12px;white-space:pre}
a{color:var(--accent)}
pre.code .a{background:var(--add);color:var(--addfg)}pre.code .d{background:var(--del);color:var(--delfg)}
pre.code .h{background:var(--hunk);color:var(--hunkfg)}
.reply{border-left:3px solid var(--accent);background:var(--card);padding:8px 12px;margin:12px 0;border-radius:0 6px 6px 0}
.reply .who{font-size:12px;font-weight:600;color:var(--accent);text-transform:uppercase;letter-spacing:.04em}
.reply p{margin:4px 0 0;white-space:pre-wrap}
.reply.none{color:var(--mute);font-size:14px;border-left-color:var(--line)}
table{border-collapse:collapse;width:100%;font-size:14px}
td{border-top:1px solid var(--line);padding:6px 8px}
tr:first-child td{border-top:0}
td.c{color:var(--delfg);white-space:nowrap;text-align:right}
td.n{white-space:nowrap;text-align:right;color:var(--mute)}
.mute{color:var(--mute);font-size:13px}
p.note{white-space:pre-wrap}
h3 .badge{font-weight:normal;margin-left:6px}
footer{margin-top:48px;color:var(--mute);font-size:13px}
@media print{.badge,pre.code{border-color:#ccc}}
";

/// One HTML page, with no outside resources: it opens offline and can be attached anywhere.
pub fn html(doc: &Document) -> String {
    let mut s = String::new();
    let title = format!("Code review {}", doc.id);
    head(&mut s, &title);
    let _ = writeln!(s, "<header>\n<h1>{}</h1>\n<div class=\"meta\">", esc(&title));
    let _ = write!(s, "<span>written {}</span>", esc(&doc.created_at.replace('T', " ").replace('Z', " UTC")));
    if let Some(b) = &doc.base {
        let _ = write!(s, "<span>branch review against <code>{}</code></span>", esc(b));
    }
    if let Some(d) = doc.done_at {
        let _ = write!(s, "<span>done {}</span>", esc(&rfc3339(d).replace('T', " ").replace('Z', " UTC")));
    }
    if !doc.applied {
        s.push_str("<span>review only</span>");
    }
    let _ = writeln!(s, "</div>\n<div class=\"badges\">");
    let _ = writeln!(s, "<span class=\"badge st\">{}</span>", esc(&doc.status));
    let c = &doc.counts;
    let _ = writeln!(s, "<span class=\"badge ok\">✓ {} accepted</span>", c.accepted);
    let _ = writeln!(s, "<span class=\"badge no\">✗ {} rejected</span>", c.rejected);
    if c.improve > 0 {
        let _ = writeln!(s, "<span class=\"badge\">↻ {} to improve</span>", c.improve);
    }
    let _ = writeln!(s, "<span class=\"badge\">○ {} pending</span>", c.pending);
    if !doc.items.is_empty() {
        let answered = doc.items.iter().filter(|i| i.reply.is_some()).count();
        let _ = writeln!(s, "<span class=\"badge\">{answered}/{} answered</span>", doc.items.len());
    }
    s.push_str("</div>\n</header>\n");
    let replies = |n: usize| doc.items.get(n.wrapping_sub(1)).and_then(|i| i.reply.clone());
    s.push_str(&body(&for_humans(&doc.markdown), &replies));
    if !doc.files.is_empty() {
        s.push_str("<h2>Files</h2>\n<table>\n");
        for f in &doc.files {
            let since = if f.changed_since { "changed since" } else { "" };
            let _ = writeln!(s, "<tr><td><code>{}</code></td><td class=\"c\">{since}</td></tr>", esc(&f.path));
        }
        s.push_str("</table>\n");
    }
    let _ = writeln!(
        s,
        "<footer>Exported by <a href=\"https://github.com/Zzareb/revu\">revu</a> {}.</footer>\n</main>\n</body>\n</html>",
        doc.generator.version
    );
    s
}

fn head(s: &mut String, title: &str) {
    let _ = write!(
        s,
        "<!DOCTYPE html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n\
         <meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\n\
         <meta name=\"generator\" content=\"revu {}\">\n<title>{}</title>\n<style>{STYLE}</style>\n</head>\n<body>\n<main>\n",
        env!("CARGO_PKG_VERSION"),
        esc(title)
    );
}

/// Where a hunk is, for people: `` `src/a.rs` — lines 3–9 ``.
fn hunk_title(r: &Review, f: usize, h: usize, rejected: bool) -> String {
    format!("<code>{}</code> — {}", esc(&r.files[f].path), esc(&crate::feedback::location(&r.files[f], h, rejected)))
}

/// The reviewer's comments on hunk (f, h), as a list.
fn hunk_comments(r: &Review, f: usize, h: usize) -> String {
    let lines = &r.files[f].hunks[h].lines;
    let items: Vec<String> = r
        .comments
        .range((f, h, None)..=(f, h, Some(usize::MAX)))
        .map(|(k, c)| match k.2.filter(|&l| l < lines.len()) {
            None => format!("<li>{}</li>", esc(c)),
            Some(l) => {
                let at = match r.ranges.get(k).filter(|&&s| s < l) {
                    Some(&s) => format!("{} to {}", line_label(&lines[s]), line_label(&lines[l])),
                    None => line_label(&lines[l]),
                };
                format!("<li><strong>{}</strong>: {}</li>", esc(&at), esc(c))
            }
        })
        .collect();
    if items.is_empty() {
        String::new()
    } else {
        format!("<ul>\n{}\n</ul>\n", items.join("\n"))
    }
}

/// The review in progress as one page for people: what is accepted, what
/// needs changes and what is still undecided, with the comments and the
/// diffs. Nothing is written and nothing is meant for the agent.
pub fn preview_html(r: &Review, repo: &str, now: u64) -> String {
    let mut s = String::new();
    let title = if repo.is_empty() { "Review preview".to_string() } else { format!("Review preview: {repo}") };
    head(&mut s, &title);
    let _ = writeln!(s, "<header>\n<h1>{}</h1>\n<div class=\"meta\">", esc(&title));
    let _ = write!(s, "<span>{}</span>", esc(&rfc3339(now).replace('T', " ").replace('Z', " UTC")));
    if let Some(b) = &r.base {
        let _ = write!(s, "<span>branch review against <code>{}</code></span>", esc(&b.name));
    }
    s.push_str("<span>not written yet</span>");
    let (a, rej, p) = r.counts();
    let imp = r.improve_count();
    let _ = writeln!(s, "</div>\n<div class=\"badges\">");
    let _ = writeln!(s, "<span class=\"badge ok\">✓ {a} accepted</span>");
    let _ = writeln!(s, "<span class=\"badge no\">✗ {rej} changes requested</span>");
    if imp > 0 {
        let _ = writeln!(s, "<span class=\"badge\">↻ {imp} to improve, {} to discard</span>", rej - imp);
    }
    let _ = writeln!(s, "<span class=\"badge\">○ {p} undecided</span>");
    s.push_str("</div>\n</header>\n");
    if !r.note.trim().is_empty() {
        let _ = writeln!(s, "<h2>Overall note</h2>\n<p class=\"note\">{}</p>", esc(r.note.trim()));
    }
    s.push_str("<h2>Files</h2>\n<table>\n");
    for (f, file) in r.files.iter().enumerate() {
        let (fa, fr, fp) = r.counts_for(f);
        let status = match r.file_status(f) {
            FileStatus::Accepted => "accepted",
            FileStatus::Rejected => "changes requested",
            FileStatus::Improve => "to improve",
            FileStatus::Pending => "undecided",
            FileStatus::Mixed => "mixed",
        };
        let _ = writeln!(
            s,
            "<tr><td><code>{}</code> <span class=\"mute\">{}</span></td><td>{status}</td>\
             <td class=\"n\">✓ {fa}</td><td class=\"n\">✗ {fr}</td><td class=\"n\">○ {fp}</td></tr>",
            esc(&file.path),
            esc(&file.label())
        );
    }
    s.push_str("</table>\n");
    let hunks: Vec<(usize, usize)> =
        (0..r.files.len()).flat_map(|f| (0..r.files[f].hunks.len()).map(move |h| (f, h))).collect();
    let section = |s: &mut String, heading: &str, pick: &dyn Fn(Decision) -> bool, diffs: bool| {
        let list: Vec<&(usize, usize)> = hunks.iter().filter(|&&(f, h)| pick(r.hunk_status(f, h))).collect();
        if list.is_empty() {
            return;
        }
        let _ = writeln!(s, "<h2>{heading} ({})</h2>", list.len());
        for &(f, h) in list {
            let d = r.hunk_status(f, h);
            let tag = match d {
                Decision::Improve => " <span class=\"badge\">to improve</span>",
                Decision::Reject if r.decisions[f][h] == Decision::Mixed => {
                    " <span class=\"badge no\">some lines</span>"
                }
                Decision::Reject => " <span class=\"badge no\">discard</span>",
                _ => "",
            };
            let _ = writeln!(s, "<h3>{}{tag}</h3>", hunk_title(r, f, h, d == Decision::Reject));
            s.push_str(&hunk_comments(r, f, h));
            let hunk = &r.files[f].hunks[h];
            if diffs && !hunk.synthetic {
                s.push_str(&code_block(&hunk.raw.lines().collect::<Vec<_>>(), true));
            }
        }
    };
    section(&mut s, "Changes requested", &|d| matches!(d, Decision::Reject | Decision::Improve), true);
    section(&mut s, "Undecided", &|d| d == Decision::Pending, true);
    section(&mut s, "Accepted", &|d| d == Decision::Accept, false);
    let _ = writeln!(
        s,
        "<footer>Preview from <a href=\"https://github.com/Zzareb/revu\">revu</a> {}. \
         The review is not written: nothing was applied.</footer>\n</main>\n</body>\n</html>",
        env!("CARGO_PKG_VERSION")
    );
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_utc_dates() {
        assert_eq!(rfc3339(0), "1970-01-01T00:00:00Z");
        assert_eq!(rfc3339(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(rfc3339(1_797_002_733), "2026-12-11T15:25:33Z");
    }

    #[test]
    fn escapes_text_and_renders_inline_marks() {
        assert_eq!(
            inline("a <b> & `x<y>` **bold**"),
            "a &lt;b&gt; &amp; <code>x&lt;y&gt;</code> <strong>bold</strong>"
        );
        assert_eq!(inline("_No reason given._"), "<em>No reason given.</em>");
        assert_eq!(inline("snake_case_name"), "snake_case_name");
        assert_eq!(inline("odd ` tick"), "odd ` tick");
    }

    #[test]
    fn renders_diffs_and_attaches_replies_to_their_items() {
        let md = "# Code review feedback\n\nIntro.\n\n## 1. Overall note\n\nHi\n\n### 2. `a.rs` — line 3\n\n\
                  - L3 `x` — no\n\n````diff\n@@ -3 +3 @@\n-old\n+<new>\n````\n";
        let h = body(md, &|n| (n == 2).then(|| "fixed".to_string()));
        assert!(!h.contains("Code review feedback"), "{h}");
        assert!(h.contains("<span class=\"d\">-old</span>") && h.contains("<span class=\"a\">+&lt;new&gt;</span>"));
        let first = h.find("No reply from the agent yet").unwrap();
        assert!(first < h.find("<h3>").unwrap(), "{h}");
        assert!(h.find("fixed").unwrap() > h.find("</pre>").unwrap(), "{h}");
    }
}
