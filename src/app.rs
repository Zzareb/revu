//! Interactive state and key handling.

use crate::feedback::line_label;
use crate::highlight::{Highlighter, Spans};
use crate::review::{CommentKey, Decision, Review};
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Row {
    Header(usize),
    Line(usize, usize),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Mode {
    Normal,
    Comment(CommentKey),
    Note,
    Help,
    ConfirmWrite,
    ConfirmQuit,
    /// The agent's answers to the last review.
    Replies,
    /// Typing a search (`/` in the diff).
    Search,
    /// Typing a file filter (`/` in the file list).
    Filter,
}

/// Which pane receives movement keys.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Focus {
    Diff,
    Files,
}

/// Decisions, per-line decisions, comments and comment ranges, as `z` puts them back.
pub type Snapshot = (
    Vec<Vec<Decision>>,
    std::collections::BTreeMap<(usize, usize), Vec<Decision>>,
    std::collections::BTreeMap<CommentKey, String>,
    std::collections::BTreeMap<CommentKey, usize>,
);

/// An item of the last review and the agent's answer to it, if any.
pub type Reply = (String, Option<String>);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Exit {
    Quit,
    Write,
    /// Load the changes again (files changed on disk); the loop goes on.
    Reload,
    /// Open this file at this line in the editor, then reload; the loop goes on.
    Edit(String, u32),
}

/// The reviewer's keys, by section, as the help (F1 / ?) shows them. An empty key continues the line above.
pub const HELP: &[(&str, &[(&str, &str)])] = &[
    (
        "Move",
        &[
            ("j k  ↓ ↑", "line"),
            ("ctrl-d ctrl-u", "half page down / up"),
            ("g G", "top / bottom of the file"),
            ("n N", "next / previous hunk"),
            ("> < } {", "next / prev pending hunk, comment"),
            ("J K  → ←", "next / previous file"),
            ("Tab", "focus the file list (j k pick a file,"),
            ("", "Enter back to the diff)"),
            ("mouse", "click a file or line, wheel scrolls"),
        ],
    ),
    (
        "Decide",
        &[
            ("a r", "accept / reject hunk, go to next pending"),
            ("m", "reject to improve: kept, asks for a note"),
            ("u", "reset hunk to pending"),
            ("A R M", "accept / reject / improve whole file"),
            ("", "(file list: a r m whole file, A R M U its"),
            ("", "whole directory)"),
            ("ctrl-a ctrl-r", "accept / reject the rest: pending hunks"),
            ("", "without a comment (file list: all listed"),
            ("", "files; in a / search: matching hunks)"),
            ("z", "undo the last decision or comment"),
            ("v", "select lines; then a r u decide only"),
            ("", "them and c comments on all of them"),
            ("Esc", "cancel the selection"),
        ],
    ),
    (
        "Comment",
        &[
            ("c", "comment on the line (@@ line: the hunk)"),
            ("x", "delete the comment on the line"),
            ("C", "overall note for the agent"),
            ("Tab", "in an empty comment: next snippet"),
            ("alt-Enter", "save and reject (hunk or selection)"),
            ("typing", "← → Home End, ctrl-w ctrl-u ctrl-k,"),
            ("", "Enter saves, Esc cancels"),
        ],
    ),
    (
        "View",
        &[
            ("+ -", "more / less of the file around the hunk"),
            ("s", "side by side / unified"),
            ("/", "search lines (Enter: next match);"),
            ("", "in the file list: filter files"),
            ("h", "hide / show decided files"),
            ("t", "cycle color theme"),
            ("i", "the agent's replies to the last review"),
        ],
    ),
    (
        "Files",
        &[
            ("e", "open this line in $EDITOR, then reload"),
            ("L", "reload from disk, keeping decisions"),
            ("w", "write: stage accepted, revert rejected,"),
            ("", "save .revu/feedback.md"),
            ("q", "quit (the draft is kept)"),
            ("F1 ?", "this help"),
        ],
    ),
];

/// Rows of the help in one column: a title and a blank line per section, its keys, and the version and copyright.
pub fn help_rows() -> usize {
    HELP.iter().map(|(_, keys)| keys.len() + 2).sum::<usize>() + 2
}

pub struct App {
    pub root: PathBuf,
    pub review: Review,
    /// False when reviewing something other than the working tree (e.g. `revu HEAD~1`).
    pub can_apply: bool,
    pub file: usize,
    pub cursor: usize,
    pub scroll: usize,
    pub view_height: usize,
    pub mode: Mode,
    pub focus: Focus,
    pub input: String,
    /// Caret position in `input`, as a byte index on a char boundary.
    pub caret: usize,
    pub message: Option<String>,
    pub hl: Highlighter,
    /// Interface colors from `[colors]` in the config, over the theme's.
    pub colors: crate::config::Colors,
    /// Extra lines of the file shown around a hunk (`+` / `-`), by (file, hunk).
    pub expand: HashMap<(usize, usize), u32>,
    file_lines: HashMap<usize, Rc<Vec<String>>>,
    /// Where things were drawn, to map mouse clicks back to them.
    pub hits: Hits,
    /// Hunks the cursor has been on, by (file, hunk): "seen", whatever the decision.
    pub seen: std::collections::HashSet<(usize, usize)>,
    /// Comment snippets from the config, inserted with Tab in an empty comment.
    pub snippets: Vec<String>,
    /// The agent's notes on hunks (`revu annotate`), by (file, hunk).
    pub notes: HashMap<(usize, usize), String>,
    pub icons: crate::config::Icons,
    /// Set when files changed on disk since the changes were loaded.
    pub stale: bool,
    /// The last search, for repeating it.
    pub search: String,
    /// Only files whose path contains this (case-insensitive) are listed.
    pub filter: String,
    /// Hide files whose every hunk is decided.
    pub hide_decided: bool,
    /// Old and new side by side.
    pub split: bool,
    /// Set when an earlier review is still open; writing replaces it (it stays in history).
    pub open_review: Option<String>,
    /// Start of a line selection (`v`): file, hunk, line.
    pub anchor: Option<(usize, usize, usize)>,
    /// Decisions and comments before each change, for `z`.
    pub undo: Vec<Snapshot>,
    /// The hunk `m` asked a note for: saving the note goes on to the next pending hunk.
    advance_on_save: Option<usize>,
    /// First line of the comment being typed, when it covers a selection.
    pending_range: Option<usize>,
    /// The agent's answers to the last review: its id, then each item and its answer.
    pub replies: Option<(String, Vec<Reply>)>,
    /// First line shown in the key help (F1 / ?), which scrolls on small terminals.
    pub help_scroll: usize,
    cache: HashMap<usize, Rc<Vec<Vec<Spans>>>>,
}

/// Screen areas of the last frame, for the mouse.
#[derive(Debug, Default, Clone)]
pub struct Hits {
    /// The file list (with its border), the index of its first visible entry, and the files it shows.
    pub list: ratatui::layout::Rect,
    pub list_offset: usize,
    /// Each line of the list: a file, or `None` for a directory heading.
    pub list_files: Vec<Option<usize>>,
    /// The inside of the diff pane, and the row (`rows()` index) drawn on each of its lines.
    pub diff: ratatui::layout::Rect,
    pub diff_rows: Vec<usize>,
}

/// A line of the file shown around a hunk: old number, new number, text.
pub type ExtraLine = (u32, u32, String);

/// The directory part of a path (`""` at the root), with its trailing `/`.
pub fn dir_of(path: &str) -> &str {
    let p = path.trim_end_matches('/');
    p.rfind('/').map_or("", |i| &path[..=i])
}

fn inside(r: ratatui::layout::Rect, x: u16, y: u16) -> bool {
    x >= r.x && x < r.x + r.width && y >= r.y && y < r.y + r.height
}

impl App {
    /// A mouse event: wheel scrolls the pane under it, a click selects a file or a line.
    pub fn mouse(&mut self, ev: ratatui::crossterm::event::MouseEvent) {
        use ratatui::crossterm::event::{MouseButton, MouseEventKind};
        if self.mode != Mode::Normal {
            return;
        }
        let (x, y) = (ev.column, ev.row);
        let in_list = inside(self.hits.list, x, y);
        match ev.kind {
            MouseEventKind::ScrollDown | MouseEventKind::ScrollUp => {
                let down = ev.kind == MouseEventKind::ScrollDown;
                if in_list {
                    self.step_file(down);
                } else {
                    self.set_cursor(self.cursor as isize + if down { 3 } else { -3 });
                }
            }
            MouseEventKind::Down(MouseButton::Left) if in_list => {
                let i = (y - self.hits.list.y) as usize;
                if let Some(&Some(f)) =
                    i.checked_sub(1).and_then(|i| self.hits.list_files.get(self.hits.list_offset + i))
                {
                    self.goto_file(f);
                }
                self.focus = Focus::Diff;
            }
            MouseEventKind::Down(MouseButton::Left) if inside(self.hits.diff, x, y) => {
                if let Some(&r) = self.hits.diff_rows.get((y - self.hits.diff.y) as usize) {
                    self.set_cursor(r as isize);
                }
                self.focus = Focus::Diff;
            }
            _ => {}
        }
    }

    /// The lines of the file around hunk `h` that `+` revealed: (old number, new number, text)
    /// before the hunk and after it, read from the working tree, never overlapping other hunks.
    pub fn extra_context(&mut self, f: usize, h: usize) -> (Vec<ExtraLine>, Vec<ExtraLine>) {
        let k = self.expand.get(&(f, h)).copied().unwrap_or(0);
        let file = &self.review.files[f];
        let hunk = &file.hunks[h];
        if k == 0 || hunk.synthetic {
            return (Vec::new(), Vec::new());
        }
        let lines = self
            .file_lines
            .entry(f)
            .or_insert_with(|| {
                let text = std::fs::read_to_string(self.root.join(&file.path)).unwrap_or_default();
                Rc::new(text.lines().map(crate::highlight::display_text).collect())
            })
            .clone();
        let prev_end = if h > 0 { file.hunks[h - 1].new_start + file.hunks[h - 1].new_len } else { 1 };
        let next_start = file.hunks.get(h + 1).map_or(u32::MAX, |n| n.new_start);
        let start = hunk.new_start.max(1);
        let end = hunk.new_start + hunk.new_len; // first line after the hunk
        let delta = |n: u32, old_anchor: u32, new_anchor: u32| (old_anchor + n).saturating_sub(new_anchor);
        let get = |n: u32| lines.get(n as usize - 1).cloned();
        let before = (start.saturating_sub(k).max(prev_end).max(1)..start)
            .filter_map(|n| get(n).map(|t| (delta(n, hunk.old_start, hunk.new_start), n, t)))
            .collect();
        let after = (end..(end + k).min(next_start))
            .filter_map(|n| get(n).map(|t| (delta(n, hunk.old_start + hunk.old_len, end), n, t)))
            .collect();
        (before, after)
    }

    /// (seen, total) hunks.
    pub fn seen_counts(&self) -> (usize, usize) {
        let total = self.review.files.iter().map(|f| f.hunks.len()).sum();
        (self.seen.len(), total)
    }

    /// Whether every hunk of `file` has been seen.
    pub fn file_seen(&self, file: usize) -> bool {
        (0..self.review.files[file].hunks.len()).all(|h| self.seen.contains(&(file, h)))
    }

    pub fn new(root: PathBuf, review: Review, can_apply: bool, hl: Highlighter) -> Self {
        App {
            root,
            review,
            can_apply,
            file: 0,
            cursor: 0,
            scroll: 0,
            view_height: 20,
            mode: Mode::Normal,
            focus: Focus::Diff,
            input: String::new(),
            caret: 0,
            message: None,
            hl,
            colors: Default::default(),
            notes: HashMap::new(),
            hits: Hits::default(),
            expand: HashMap::new(),
            file_lines: HashMap::new(),
            seen: Default::default(),
            snippets: Vec::new(),
            icons: Default::default(),
            open_review: None,
            stale: false,
            search: String::new(),
            filter: String::new(),
            hide_decided: false,
            split: false,
            anchor: None,
            undo: Vec::new(),
            advance_on_save: None,
            pending_range: None,
            replies: None,
            help_scroll: 0,
            cache: HashMap::new(),
        }
    }

    /// Swap in a freshly loaded review, staying on the same file when it is still there.
    pub fn replace_review(&mut self, review: Review) {
        self.expand.clear();
        self.file_lines.clear();
        self.seen.clear();
        let path = self.review.files.get(self.file).map(|f| f.path.clone());
        self.review = review;
        self.cache.clear();
        self.anchor = None;
        self.stale = false;
        let file = path.and_then(|p| self.review.files.iter().position(|f| f.path == p));
        if file != Some(self.file) {
            self.goto_file(file.unwrap_or(0));
        }
        let n = self.rows(self.file).len();
        self.cursor = self.cursor.min(n.saturating_sub(1));
    }

    /// Files shown in the list and visited by J/K: those matching the filter,
    /// minus decided ones when they are hidden. The current file always shows.
    pub fn visible_files(&self) -> Vec<usize> {
        let needle = self.filter.to_lowercase();
        let mut v: Vec<usize> = (0..self.review.files.len())
            .filter(|&i| {
                i == self.file
                    || ((needle.is_empty() || self.review.files[i].path.to_lowercase().contains(&needle))
                        && (!self.hide_decided || self.review.counts_for(i).2 > 0))
            })
            .collect();
        // By directory, then name: the file list draws them as a tree.
        v.sort_by(|&a, &b| {
            let (pa, pb) = (&self.review.files[a].path, &self.review.files[b].path);
            (dir_of(pa), pa).cmp(&(dir_of(pb), pb))
        });
        v
    }

    /// In the side-by-side view, an added line paired with the removed line
    /// before it is drawn on that line's row, so its own row is skipped.
    pub fn hidden_in_split(&self, file: usize, row: Row) -> bool {
        let Row::Line(h, l) = row else { return false };
        crate::diff::split_partner(&self.review.files[file].hunks[h], l).is_some_and(|p| p < l)
    }

    pub fn rows(&self, file: usize) -> Vec<Row> {
        let mut rows = Vec::new();
        for (h, hunk) in self.review.files[file].hunks.iter().enumerate() {
            rows.push(Row::Header(h));
            rows.extend((0..hunk.lines.len()).map(|l| Row::Line(h, l)));
        }
        rows
    }

    pub fn current_row(&self) -> Row {
        let rows = self.rows(self.file);
        rows[self.cursor.min(rows.len() - 1)]
    }

    /// The file and line under the cursor, to open in the editor.
    fn edit_target(&mut self) -> Option<Exit> {
        let file = &self.review.files[self.file];
        if file.kind == crate::diff::FileKind::Deleted || file.path.ends_with('/') {
            self.message = Some("Nothing to edit: the file is not in the working tree.".into());
            return None;
        }
        let line = match self.current_row() {
            Row::Header(h) => file.hunks[h].new_start,
            // A removed line: the new line just before it.
            Row::Line(h, l) => file.hunks[h].lines[..=l].iter().rev().find_map(|x| x.new_no).unwrap_or(1),
        };
        Some(Exit::Edit(file.path.clone(), line.max(1)))
    }

    pub fn current_hunk(&self) -> usize {
        match self.current_row() {
            Row::Header(h) | Row::Line(h, _) => h,
        }
    }

    pub fn row_key(&self, row: Row) -> CommentKey {
        match row {
            Row::Header(h) => (self.file, h, None),
            Row::Line(h, l) => (self.file, h, Some(l)),
        }
    }

    /// The selected lines (file, hunk, first, last), from the anchor to the
    /// cursor, kept within the anchor's hunk.
    pub fn selection(&self) -> Option<(usize, usize, usize, usize)> {
        let (f, h, a) = self.anchor?;
        if f != self.file {
            return None;
        }
        let last = self.review.files[f].hunks[h].lines.len().saturating_sub(1);
        let c = match self.current_row() {
            Row::Line(ch, l) if ch == h => l,
            Row::Line(ch, _) | Row::Header(ch) if ch > h => last,
            _ => 0,
        };
        Some((f, h, a.min(c), a.max(c)))
    }

    fn header_row(&self, file: usize, hunk: usize) -> usize {
        self.review.files[file].hunks[..hunk].iter().map(|h| h.lines.len() + 1).sum()
    }

    /// Highlighted spans for a file, computed on first use.
    pub fn spans(&mut self, file: usize) -> Rc<Vec<Vec<Spans>>> {
        if !self.cache.contains_key(&file) {
            let s = self.hl.file(&self.review.files[file]);
            self.cache.insert(file, Rc::new(s));
        }
        Rc::clone(&self.cache[&file])
    }

    pub fn comment_target_label(&self, key: CommentKey) -> String {
        let (f, h, l) = key;
        let file = &self.review.files[f];
        match (l, self.pending_range) {
            (Some(l), Some(start)) => format!(
                "{} {} to {}",
                file.path,
                line_label(&file.hunks[h].lines[start]),
                line_label(&file.hunks[h].lines[l])
            ),
            (Some(l), None) => format!("{} {}", file.path, line_label(&file.hunks[h].lines[l])),
            (None, _) => format!("{} hunk {}", file.path, h + 1),
        }
    }

    /// One-line description of what `w` will do.
    pub fn write_summary(&self) -> String {
        let (a, r, _) = self.review.counts();
        let base = if let Some(b) = &self.review.base {
            format!(
                "Write (vs {})? revert {r} hunk(s) as a staged change, {a} approved, feedback → .revu/feedback.md",
                b.name
            )
        } else if self.can_apply {
            format!("Write? stage {a} hunk(s), revert {r}, feedback → .revu/feedback.md")
        } else {
            "Export feedback to .revu/feedback.md? (review-only: the repo is not changed)".to_string()
        };
        match &self.open_review {
            Some(o) => format!("{base}. Replaces the {o} (kept in .revu/history)"),
            None => base,
        }
    }

    fn set_cursor(&mut self, c: isize) {
        let rows = self.rows(self.file);
        let len = rows.len() as isize;
        let mut c = c.clamp(0, len - 1);
        if self.split {
            // Skip rows drawn on another row, in the direction of travel.
            let step = if c >= self.cursor as isize { 1 } else { -1 };
            while self.hidden_in_split(self.file, rows[c as usize]) {
                let next = c + step;
                if !(0..len).contains(&next) {
                    break;
                }
                c = next;
            }
            while self.hidden_in_split(self.file, rows[c as usize]) && c > 0 {
                c -= 1;
            }
        }
        self.cursor = c as usize;
    }

    /// Jump to the next line (after the cursor, across files, wrapping) whose
    /// text contains `needle`, case-insensitive.
    fn find(&mut self, needle: &str) {
        let needle = needle.to_lowercase();
        if needle.is_empty() {
            return;
        }
        let n = self.review.files.len();
        for step in 0..=n {
            let f = (self.file + step) % n;
            let rows = self.rows(f);
            let start = if step == 0 { self.cursor + 1 } else { 0 };
            let hit = rows.iter().enumerate().skip(start).find(|(_, r)| match r {
                Row::Line(h, l) => self.review.files[f].hunks[*h].lines[*l].text.to_lowercase().contains(&needle),
                Row::Header(_) => false,
            });
            if let Some((i, _)) = hit {
                if f != self.file {
                    self.goto_file(f);
                }
                self.set_cursor(i as isize);
                self.message = Some(format!("/{needle}  (/ then Enter for the next one)"));
                return;
            }
            if step == n {
                break;
            }
        }
        self.message = Some(format!("No line contains {needle:?}."));
    }

    fn goto_file(&mut self, file: usize) {
        self.file = file;
        self.cursor = 0;
        self.scroll = 0;
    }

    fn goto_hunk(&mut self, file: usize, hunk: usize) {
        if file != self.file {
            self.goto_file(file);
        }
        self.cursor = self.header_row(file, hunk);
    }

    fn next_hunk(&mut self, forward: bool) {
        let h = self.current_hunk();
        let n = self.review.files[self.file].hunks.len();
        let on_header = matches!(self.current_row(), Row::Header(_));
        if forward {
            if h + 1 < n {
                self.goto_hunk(self.file, h + 1);
            } else if self.file + 1 < self.review.files.len() {
                self.goto_hunk(self.file + 1, 0);
            }
        } else if !on_header {
            self.goto_hunk(self.file, h);
        } else if h > 0 {
            self.goto_hunk(self.file, h - 1);
        } else if self.file > 0 {
            let f = self.file - 1;
            self.goto_hunk(f, self.review.files[f].hunks.len() - 1);
        }
    }

    fn step_file(&mut self, forward: bool) {
        let vis = self.visible_files();
        let pos = vis.iter().position(|&f| f == self.file).unwrap_or(0);
        let n = vis.len();
        let f = if forward { vis[(pos + 1) % n] } else { vis[(pos + n - 1) % n] };
        self.goto_file(f);
    }

    fn decide(&mut self, d: Decision) {
        if let Some((f, h, from, to)) = self.selection() {
            self.anchor = None;
            if !self.review.splittable(f) {
                self.message = Some("This change can only be decided as a whole file.".into());
                return;
            }
            self.review.decide_lines(f, h, from, to, d);
            let what = match d {
                Decision::Accept => "accepted",
                Decision::Reject => "rejected",
                _ => "reset",
            };
            let lines = &self.review.files[f].hunks[h].lines;
            let span = if from == to {
                line_label(&lines[from])
            } else {
                format!("{} to {}", line_label(&lines[from]), line_label(&lines[to]))
            };
            self.message = Some(format!("{span} {what}; the rest of the hunk keeps its decision."));
            return;
        }
        let h = self.current_hunk();
        self.review.decide(self.file, h, d);
        self.advance(h);
    }

    /// `m`: reject the hunk to improve (whole hunk, even with a selection). Without a comment on it, open one
    /// on the hunk: the agent needs to know what to change.
    fn improve(&mut self) {
        self.anchor = None;
        let h = self.current_hunk();
        self.review.decide(self.file, h, Decision::Improve);
        if self.review.has_comment(self.file, h) {
            self.advance(h);
            return;
        }
        let k = (self.file, h, None);
        self.pending_range = None;
        self.advance_on_save = Some(h);
        self.start_input(String::new(), Mode::Comment(k));
    }

    /// Decide the rest of the current file (pending hunks without a comment), then go on to the next pending hunk.
    /// In the file list: the rest of every listed file (all of them, or those the filter keeps).
    fn decide_rest(&mut self, d: Decision) {
        self.anchor = None;
        let files = if self.focus == Focus::Files { self.visible_files() } else { vec![self.file] };
        let n: usize = files.iter().map(|&f| self.review.decide_rest(f, d)).sum();
        let scope = if self.focus == Focus::Files { "in the listed files" } else { "in this file" };
        self.report_bulk(n, d, scope);
    }

    /// Decide every pending, uncommented hunk with an added or removed line containing `needle`.
    fn decide_matches(&mut self, needle: &str, d: Decision) {
        let needle = needle.to_lowercase();
        if needle.is_empty() {
            self.message = Some("Type what to look for, then ctrl-a or ctrl-r.".into());
            return;
        }
        self.search = needle.clone();
        let hit = |h: &crate::diff::Hunk| {
            h.lines.iter().any(|l| {
                matches!(l.kind, crate::diff::LineKind::Add | crate::diff::LineKind::Del)
                    && l.text.to_lowercase().contains(&needle)
            })
        };
        let n: usize = (0..self.review.files.len()).map(|f| self.review.decide_rest_if(f, d, hit)).sum();
        self.report_bulk(n, d, &format!("changing a line with {needle:?}"));
    }

    fn report_bulk(&mut self, n: usize, d: Decision, scope: &str) {
        let what = if d == Decision::Accept { "accepted" } else { "rejected" };
        if n == 0 {
            self.message = Some(format!("No pending hunk without a comment {scope}."));
            return;
        }
        self.message = None;
        let last = self.review.files[self.file].hunks.len() - 1;
        self.advance(last);
        let next = if self.message.is_some() { " All hunks reviewed." } else { "" };
        self.message = Some(format!("{n} hunk(s) {scope} {what}; commented and decided hunks kept (z undoes).{next}"));
    }

    /// alt-Enter in a comment: reject what it is on, the selected lines or else the whole hunk.
    fn reject_commented(&mut self, (f, h, line): CommentKey, range: Option<usize>) {
        match (range, line) {
            (Some(from), Some(to)) if self.review.splittable(f) => {
                self.review.decide_lines(f, h, from, to, Decision::Reject)
            }
            _ => self.review.decide(f, h, Decision::Reject),
        }
        if f == self.file {
            self.advance(h);
        }
        let saved = self.message.take().map_or(String::new(), |m| format!(" {m}"));
        self.message = Some(format!("Comment saved and change rejected.{saved}"));
    }

    /// The next (or previous) hunk, wrapping around, for which `want` holds.
    fn jump_hunk(&mut self, forward: bool, what: &str, want: impl Fn(&Review, usize, usize) -> bool) {
        let all: Vec<(usize, usize)> = (0..self.review.files.len())
            .flat_map(|f| (0..self.review.files[f].hunks.len()).map(move |h| (f, h)))
            .collect();
        let here = all.iter().position(|&p| p == (self.file, self.current_hunk())).unwrap_or(0);
        let n = all.len();
        let found = (1..=n)
            .map(|i| if forward { all[(here + i) % n] } else { all[(here + n * 2 - i) % n] })
            .find(|&(f, h)| want(&self.review, f, h));
        match found {
            Some((f, h)) => self.goto_hunk(f, h),
            None => self.message = Some(format!("No {what} hunk.")),
        }
    }

    /// The next (or previous) comment, wrapping around.
    fn jump_comment(&mut self, forward: bool) {
        let keys: Vec<CommentKey> = self.review.comments.keys().copied().collect();
        if keys.is_empty() {
            self.message = Some("No comment yet.".into());
            return;
        }
        let row = self.current_row();
        let here = match row {
            Row::Header(h) => (self.file, h, None),
            Row::Line(h, l) => (self.file, h, Some(l)),
        };
        let k = if forward {
            keys.iter().find(|&&k| k > here).unwrap_or(&keys[0])
        } else {
            keys.iter().rev().find(|&&k| k < here).unwrap_or(&keys[keys.len() - 1])
        };
        let (f, h, l) = *k;
        if f != self.file {
            self.goto_file(f);
        }
        let target = match l {
            Some(l) => Row::Line(h, l),
            None => Row::Header(h),
        };
        let i = self.rows(f).iter().position(|r| *r == target).unwrap_or(0);
        self.set_cursor(i as isize);
    }

    fn advance(&mut self, from_hunk: usize) {
        match self.review.next_pending(self.file, from_hunk) {
            Some((f, h)) => self.goto_hunk(f, h),
            None => self.message = Some("All hunks reviewed. Press w to write.".into()),
        }
    }

    fn snapshot(&self) -> Snapshot {
        let r = &self.review;
        (r.decisions.clone(), r.lines.clone(), r.comments.clone(), r.ranges.clone())
    }

    /// Handle a key; any change to decisions or comments can be undone with `z`.
    pub fn handle_key(&mut self, key: KeyEvent) -> Option<Exit> {
        if self.mode == Mode::Normal && key.code == KeyCode::Char('z') && key.modifiers.is_empty() {
            self.message = Some(match self.undo.pop() {
                Some((d, l, c, r)) => {
                    (self.review.decisions, self.review.lines, self.review.comments, self.review.ranges) = (d, l, c, r);
                    format!("Undone. {} more step(s) to undo.", self.undo.len())
                }
                None => "Nothing to undo.".into(),
            });
            return None;
        }
        let before = self.snapshot();
        let exit = self.handle_key_inner(key);
        if self.snapshot() != before {
            self.undo.push(before);
            if self.undo.len() > 200 {
                self.undo.remove(0);
            }
        }
        exit
    }

    fn handle_key_inner(&mut self, key: KeyEvent) -> Option<Exit> {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        if ctrl && key.code == KeyCode::Char('c') {
            return Some(Exit::Quit);
        }
        match self.mode.clone() {
            Mode::Normal => return self.normal_key(key, ctrl),
            Mode::Comment(k) => {
                let range = self.pending_range;
                if let Some(text) = self.edit_input(key, ctrl) {
                    if alt && key.code == KeyCode::Enter {
                        self.reject_commented(k, range);
                    }
                    self.review.ranges.remove(&k);
                    if text.trim().is_empty() {
                        self.review.comments.remove(&k);
                    } else {
                        self.review.comments.insert(k, text.trim().to_string());
                        if let Some(start) = self.pending_range {
                            self.review.ranges.insert(k, start);
                        }
                    }
                    self.pending_range = None;
                    if let Some(h) = self.advance_on_save.take().filter(|_| k.0 == self.file && !alt) {
                        self.advance(h);
                    }
                } else if self.mode == Mode::Normal {
                    self.pending_range = None;
                    self.advance_on_save = None;
                }
            }
            Mode::Note => {
                if let Some(text) = self.edit_input(key, ctrl) {
                    self.review.note = text.trim().to_string();
                }
            }
            Mode::Help => self.help_key(key, ctrl),
            Mode::Replies => self.mode = Mode::Normal,
            Mode::Search if ctrl && matches!(key.code, KeyCode::Char('a') | KeyCode::Char('r')) => {
                let d = if key.code == KeyCode::Char('a') { Decision::Accept } else { Decision::Reject };
                let t = if self.input.trim().is_empty() { self.search.clone() } else { self.input.trim().to_string() };
                self.mode = Mode::Normal;
                self.input.clear();
                self.caret = 0;
                self.decide_matches(&t, d);
            }
            Mode::Search => {
                if let Some(text) = self.edit_input(key, ctrl) {
                    let t = if text.trim().is_empty() { self.search.clone() } else { text.trim().to_string() };
                    self.search = t.clone();
                    self.find(&t);
                }
            }
            Mode::Filter => {
                if let Some(text) = self.edit_input(key, ctrl) {
                    self.filter = text.trim().to_string();
                    let here = self.review.files[self.file].path.to_lowercase().contains(&self.filter.to_lowercase());
                    if !here {
                        match self.visible_files().into_iter().find(|&f| f != self.file) {
                            Some(f) => self.goto_file(f),
                            None => self.message = Some(format!("No file matches {:?}.", self.filter)),
                        }
                    }
                } else if self.mode == Mode::Normal {
                    self.filter.clear();
                }
            }
            Mode::ConfirmWrite => {
                self.mode = Mode::Normal;
                if matches!(key.code, KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter) {
                    return Some(Exit::Write);
                }
            }
            Mode::ConfirmQuit => {
                self.mode = Mode::Normal;
                if matches!(key.code, KeyCode::Char('y') | KeyCode::Char('Y')) {
                    return Some(Exit::Quit);
                }
            }
        }
        None
    }

    /// Start editing `text` in `mode`, with the caret at the end.
    fn start_input(&mut self, text: String, mode: Mode) {
        self.caret = text.len();
        self.input = text;
        self.mode = mode;
    }

    fn prev_boundary(&self, i: usize) -> usize {
        self.input[..i].char_indices().next_back().map_or(0, |(j, _)| j)
    }

    fn next_boundary(&self, i: usize) -> usize {
        self.input[i..].chars().next().map_or(i, |c| i + c.len_utf8())
    }

    /// Insert pasted text at the caret. Comments are one line, so line breaks become spaces.
    pub fn paste(&mut self, text: &str) {
        if !matches!(self.mode, Mode::Comment(_) | Mode::Note | Mode::Search | Mode::Filter) {
            return;
        }
        let clean: String = text.replace("\r\n", " ").replace(['\n', '\r', '\t'], " ");
        self.input.insert_str(self.caret, &clean);
        self.caret += clean.len();
    }

    /// Line editing for comment input. Returns the text when submitted.
    fn edit_input(&mut self, key: KeyEvent, ctrl: bool) -> Option<String> {
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        match key.code {
            // Tab: the next comment snippet, while the text is empty or still a snippet.
            KeyCode::Tab if matches!(self.mode, Mode::Comment(_) | Mode::Note) && !self.snippets.is_empty() => {
                let at = self.snippets.iter().position(|s| *s == self.input);
                if self.input.is_empty() || at.is_some() {
                    let next = at.map_or(0, |i| (i + 1) % self.snippets.len());
                    self.input = self.snippets[next].clone();
                    self.caret = self.input.len();
                }
            }
            KeyCode::Enter => {
                self.mode = Mode::Normal;
                self.caret = 0;
                return Some(std::mem::take(&mut self.input));
            }
            KeyCode::Esc => {
                self.mode = Mode::Normal;
                self.input.clear();
                self.caret = 0;
            }
            KeyCode::Backspace if self.caret > 0 => {
                let p = self.prev_boundary(self.caret);
                self.input.replace_range(p..self.caret, "");
                self.caret = p;
            }
            KeyCode::Delete if self.caret < self.input.len() => {
                let n = self.next_boundary(self.caret);
                self.input.replace_range(self.caret..n, "");
            }
            KeyCode::Left if ctrl || alt => self.caret = self.word_left(),
            KeyCode::Right if ctrl || alt => self.caret = self.word_right(),
            KeyCode::Left => self.caret = self.prev_boundary(self.caret),
            KeyCode::Right => self.caret = self.next_boundary(self.caret),
            KeyCode::Home => self.caret = 0,
            KeyCode::End => self.caret = self.input.len(),
            KeyCode::Char('a') if ctrl => self.caret = 0,
            KeyCode::Char('e') if ctrl => self.caret = self.input.len(),
            KeyCode::Char('b') if alt => self.caret = self.word_left(),
            KeyCode::Char('f') if alt => self.caret = self.word_right(),
            KeyCode::Char('u') if ctrl => {
                self.input.replace_range(..self.caret, "");
                self.caret = 0;
            }
            KeyCode::Char('k') if ctrl => self.input.truncate(self.caret),
            KeyCode::Char('w') if ctrl => {
                let p = self.word_left();
                self.input.replace_range(p..self.caret, "");
                self.caret = p;
            }
            KeyCode::Char(c) if !ctrl && !alt => {
                self.input.insert(self.caret, c);
                self.caret += c.len_utf8();
            }
            _ => {}
        }
        None
    }

    /// Start of the word before the caret (skipping spaces first).
    fn word_left(&self) -> usize {
        let before = &self.input[..self.caret];
        let t = before.trim_end_matches(' ').len();
        before[..t].rfind(' ').map_or(0, |i| i + 1)
    }

    /// End of the word after the caret (skipping spaces first).
    fn word_right(&self) -> usize {
        let after = &self.input[self.caret..];
        let skip = after.len() - after.trim_start_matches(' ').len();
        let rest = &after[skip..];
        self.caret + skip + rest.find(' ').unwrap_or(rest.len())
    }

    /// Keys while the file list has focus: browse files, decide whole files.
    fn files_key(&mut self, key: KeyEvent) -> Option<Exit> {
        let vis = self.visible_files();
        let pos = vis.iter().position(|&f| f == self.file).unwrap_or(0);
        let next = vis[(pos + 1).min(vis.len() - 1)];
        match key.code {
            KeyCode::Char('j') | KeyCode::Down | KeyCode::Char('J') => self.goto_file(next),
            KeyCode::Char('k') | KeyCode::Up | KeyCode::Char('K') => self.goto_file(vis[pos.saturating_sub(1)]),
            KeyCode::Char('g') | KeyCode::Home => self.goto_file(vis[0]),
            KeyCode::Char('G') | KeyCode::End => self.goto_file(vis[vis.len() - 1]),
            KeyCode::Char('/') => self.start_input(self.filter.clone(), Mode::Filter),
            KeyCode::Char('h') => {
                self.hide_decided = !self.hide_decided;
                self.message = Some(
                    if self.hide_decided { "Decided files hidden (h shows them)." } else { "All files shown." }.into(),
                );
            }
            KeyCode::Enter | KeyCode::Tab | KeyCode::BackTab | KeyCode::Esc | KeyCode::Char('l') | KeyCode::Right => {
                self.focus = Focus::Diff
            }
            KeyCode::Char('a') => {
                self.review.decide_file(self.file, Decision::Accept);
                self.goto_file(next);
            }
            KeyCode::Char('r') => {
                self.review.decide_file(self.file, Decision::Reject);
                self.goto_file(next);
            }
            KeyCode::Char('m') => {
                self.review.decide_file(self.file, Decision::Improve);
                self.goto_file(next);
            }
            KeyCode::Char('u') => self.review.decide_file(self.file, Decision::Pending),
            // Upper case: every listed file in the current file's directory (and below).
            KeyCode::Char(c @ ('A' | 'R' | 'M' | 'U')) => {
                let d = match c {
                    'A' => Decision::Accept,
                    'R' => Decision::Reject,
                    'M' => Decision::Improve,
                    _ => Decision::Pending,
                };
                let dir = dir_of(&self.review.files[self.file].path).to_string();
                let files: Vec<usize> =
                    vis.iter().copied().filter(|&f| self.review.files[f].path.starts_with(&dir)).collect();
                files.iter().for_each(|&f| self.review.decide_file(f, d));
                let shown = if dir.is_empty() { "the repository root".to_string() } else { dir };
                let what = match d {
                    Decision::Accept => "accepted",
                    Decision::Reject => "rejected",
                    Decision::Improve => "to improve",
                    _ => "back to pending",
                };
                self.message = Some(format!("{} file(s) in {shown} {what}.", files.len()));
            }
            KeyCode::Char('q') => return self.quit_or_confirm(),
            KeyCode::Char('w') => self.mode = Mode::ConfirmWrite,
            KeyCode::Char('t') => self.cycle_theme(),
            KeyCode::Char('C') => {
                self.start_input(self.review.note.clone(), Mode::Note);
            }
            KeyCode::Char('?') | KeyCode::F(1) => self.open_help(),
            _ => {}
        }
        None
    }

    fn open_help(&mut self) {
        self.help_scroll = 0;
        self.mode = Mode::Help;
    }

    /// In the key help: j k / arrows, ctrl-d ctrl-u / PgDn PgUp, g G scroll; any other key closes it.
    fn help_key(&mut self, key: KeyEvent, ctrl: bool) {
        let max = help_rows();
        let s = self.help_scroll;
        self.help_scroll = match key.code {
            KeyCode::Char('j') | KeyCode::Down => s + 1,
            KeyCode::Char('k') | KeyCode::Up => s.saturating_sub(1),
            KeyCode::Char('d') if ctrl => s + 10,
            KeyCode::Char('u') if ctrl => s.saturating_sub(10),
            KeyCode::PageDown | KeyCode::Char(' ') => s + 10,
            KeyCode::PageUp => s.saturating_sub(10),
            KeyCode::Char('g') | KeyCode::Home => 0,
            KeyCode::Char('G') | KeyCode::End => max,
            _ => {
                self.mode = Mode::Normal;
                0
            }
        }
        .min(max);
    }

    fn quit_or_confirm(&mut self) -> Option<Exit> {
        if self.review.dirty() {
            self.mode = Mode::ConfirmQuit;
            None
        } else {
            Some(Exit::Quit)
        }
    }

    fn cycle_theme(&mut self) {
        self.hl.cycle();
        self.cache.clear();
        self.message = Some(format!("Theme: {}", self.hl.name()));
    }

    fn normal_key(&mut self, key: KeyEvent, ctrl: bool) -> Option<Exit> {
        self.message = None;
        if ctrl && matches!(key.code, KeyCode::Char('a') | KeyCode::Char('r')) {
            self.decide_rest(if key.code == KeyCode::Char('a') { Decision::Accept } else { Decision::Reject });
            return None;
        }
        if self.focus == Focus::Files {
            return self.files_key(key);
        }
        let half = (self.view_height / 2).max(1) as isize;
        let c = self.cursor as isize;
        match key.code {
            KeyCode::Char('d') if ctrl => self.set_cursor(c + half),
            KeyCode::Char('u') if ctrl => self.set_cursor(c - half),
            KeyCode::PageDown => self.set_cursor(c + half * 2),
            KeyCode::PageUp => self.set_cursor(c - half * 2),
            KeyCode::Esc if self.anchor.is_some() => self.anchor = None,
            KeyCode::Char('q') | KeyCode::Esc => return self.quit_or_confirm(),
            KeyCode::Char('v') => {
                self.anchor = match (self.anchor, self.current_row()) {
                    (None, Row::Line(h, l)) => {
                        self.message = Some(
                            "Selecting lines: move, then a/r/u to decide them or c to comment. Esc cancels.".into(),
                        );
                        Some((self.file, h, l))
                    }
                    (None, Row::Header(_)) => {
                        self.message = Some("Move to a line to start a selection.".into());
                        None
                    }
                    (Some(_), _) => None,
                };
            }
            KeyCode::Char('i') => match &self.replies {
                Some(_) => self.mode = Mode::Replies,
                None => self.message = Some("The agent has not replied to the last review.".into()),
            },
            KeyCode::Char('j') | KeyCode::Down => self.set_cursor(c + 1),
            KeyCode::Char('k') | KeyCode::Up => self.set_cursor(c - 1),
            KeyCode::Char('g') | KeyCode::Home => self.set_cursor(0),
            KeyCode::Char('G') | KeyCode::End => self.set_cursor(isize::MAX / 2),
            KeyCode::Char(c @ ('>' | '<')) => {
                self.jump_hunk(c == '>', "pending", |r, f, h| r.decisions[f][h] == Decision::Pending)
            }
            KeyCode::Char(c @ ('}' | '{')) => self.jump_comment(c == '}'),
            KeyCode::Char('n') => self.next_hunk(true),
            KeyCode::Char('N') | KeyCode::Char('p') => self.next_hunk(false),
            KeyCode::Char('J') | KeyCode::Right | KeyCode::Char(']') => self.step_file(true),
            KeyCode::Char('K') | KeyCode::Left | KeyCode::Char('[') => self.step_file(false),
            KeyCode::Tab | KeyCode::BackTab => self.focus = Focus::Files,
            KeyCode::Char('a') => self.decide(Decision::Accept),
            KeyCode::Char('r') => self.decide(Decision::Reject),
            KeyCode::Char('m') => self.improve(),
            KeyCode::Char('u') if self.anchor.is_some() => self.decide(Decision::Pending),
            KeyCode::Char('u') => {
                let h = self.current_hunk();
                self.review.decide(self.file, h, Decision::Pending);
            }
            KeyCode::Char('A') | KeyCode::Char('R') | KeyCode::Char('M') => {
                let d = match key.code {
                    KeyCode::Char('A') => Decision::Accept,
                    KeyCode::Char('R') => Decision::Reject,
                    _ => Decision::Improve,
                };
                self.review.decide_file(self.file, d);
                let last = self.review.files[self.file].hunks.len() - 1;
                self.advance(last);
            }
            KeyCode::Char('c') => {
                let k = match self.selection() {
                    Some((f, h, from, to)) => {
                        self.anchor = None;
                        self.pending_range = (from < to).then_some(from);
                        (f, h, Some(to))
                    }
                    None => {
                        let k = self.row_key(self.current_row());
                        self.pending_range = self.review.ranges.get(&k).copied();
                        k
                    }
                };
                self.start_input(self.review.comments.get(&k).cloned().unwrap_or_default(), Mode::Comment(k));
            }
            KeyCode::Char('x') => {
                let k = self.row_key(self.current_row());
                self.review.ranges.remove(&k);
                if self.review.comments.remove(&k).is_some() {
                    self.message = Some("Comment deleted.".into());
                }
            }
            KeyCode::Char('C') => {
                self.start_input(self.review.note.clone(), Mode::Note);
            }
            KeyCode::Char('t') => self.cycle_theme(),
            KeyCode::Char('w') => self.mode = Mode::ConfirmWrite,
            KeyCode::Char('?') | KeyCode::F(1) => self.open_help(),
            KeyCode::Char('L') => return Some(Exit::Reload),
            KeyCode::Char(c @ ('+' | '=' | '-')) => {
                let key = (self.file, self.current_hunk());
                let n = self.expand.entry(key).or_insert(0);
                *n = if c == '-' { n.saturating_sub(5) } else { (*n + 5).min(500) };
                self.message = Some(format!("{} more line(s) of context around this hunk (+ / -).", *n));
            }
            KeyCode::Char('e') => return self.edit_target(),
            KeyCode::Char('/') => self.start_input(String::new(), Mode::Search),
            KeyCode::Char('s') => {
                self.split = !self.split;
                self.set_cursor(self.cursor as isize);
                self.message = Some(if self.split { "Side by side (s for unified)." } else { "Unified view." }.into());
            }
            KeyCode::Char('h') => {
                self.hide_decided = !self.hide_decided;
                self.message = Some(
                    if self.hide_decided { "Decided files hidden (h shows them)." } else { "All files shown." }.into(),
                );
            }
            _ => {}
        }
        None
    }
}
