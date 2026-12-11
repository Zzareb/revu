//! Interactive state and key handling.

use crate::feedback::line_label;
use crate::highlight::{Highlighter, Spans};
use crate::review::{CommentKey, Decision, Review};
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use std::collections::HashMap;
use std::path::PathBuf;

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
}

/// Which pane receives movement keys.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Focus {
    Diff,
    Files,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Exit {
    Quit,
    Write,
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
    pub message: Option<String>,
    pub hl: Highlighter,
    /// Set when an earlier review is still open; writing replaces it (it stays in history).
    pub open_review: Option<String>,
    cache: HashMap<usize, Vec<Vec<Spans>>>,
}

impl App {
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
            message: None,
            hl,
            open_review: None,
            cache: HashMap::new(),
        }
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

    fn header_row(&self, file: usize, hunk: usize) -> usize {
        self.review.files[file].hunks[..hunk].iter().map(|h| h.lines.len() + 1).sum()
    }

    /// Highlighted spans for a file, computed on first use.
    pub fn spans(&mut self, file: usize) -> &Vec<Vec<Spans>> {
        if !self.cache.contains_key(&file) {
            let s = self.hl.file(&self.review.files[file]);
            self.cache.insert(file, s);
        }
        &self.cache[&file]
    }

    pub fn comment_target_label(&self, key: CommentKey) -> String {
        let (f, h, l) = key;
        let file = &self.review.files[f];
        match l {
            Some(l) => format!("{} {}", file.path, line_label(&file.hunks[h].lines[l])),
            None => format!("{} hunk {}", file.path, h + 1),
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
        let len = self.rows(self.file).len() as isize;
        self.cursor = c.clamp(0, len - 1) as usize;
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
        let n = self.review.files.len();
        let f = if forward { (self.file + 1) % n } else { (self.file + n - 1) % n };
        self.goto_file(f);
    }

    fn decide(&mut self, d: Decision) {
        let h = self.current_hunk();
        self.review.decide(self.file, h, d);
        self.advance(h);
    }

    fn advance(&mut self, from_hunk: usize) {
        match self.review.next_pending(self.file, from_hunk) {
            Some((f, h)) => self.goto_hunk(f, h),
            None => self.message = Some("All hunks reviewed. Press w to write.".into()),
        }
    }

    pub fn handle_key(&mut self, key: KeyEvent) -> Option<Exit> {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl && key.code == KeyCode::Char('c') {
            return Some(Exit::Quit);
        }
        match self.mode.clone() {
            Mode::Normal => return self.normal_key(key, ctrl),
            Mode::Comment(k) => {
                if let Some(text) = self.edit_input(key, ctrl) {
                    if text.trim().is_empty() {
                        self.review.comments.remove(&k);
                    } else {
                        self.review.comments.insert(k, text.trim().to_string());
                    }
                }
            }
            Mode::Note => {
                if let Some(text) = self.edit_input(key, ctrl) {
                    self.review.note = text.trim().to_string();
                }
            }
            Mode::Help => self.mode = Mode::Normal,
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

    /// Line editing for comment input. Returns the text when submitted.
    fn edit_input(&mut self, key: KeyEvent, ctrl: bool) -> Option<String> {
        match key.code {
            KeyCode::Enter => {
                self.mode = Mode::Normal;
                return Some(std::mem::take(&mut self.input));
            }
            KeyCode::Esc => {
                self.mode = Mode::Normal;
                self.input.clear();
            }
            KeyCode::Backspace => {
                self.input.pop();
            }
            KeyCode::Char('u') if ctrl => self.input.clear(),
            KeyCode::Char('w') if ctrl => {
                let t = self.input.trim_end().len();
                self.input.truncate(t);
                let cut = self.input.rfind(' ').map_or(0, |i| i + 1);
                self.input.truncate(cut);
            }
            KeyCode::Char(c) if !ctrl => self.input.push(c),
            _ => {}
        }
        None
    }

    /// Keys while the file list has focus: browse files, decide whole files.
    fn files_key(&mut self, key: KeyEvent) -> Option<Exit> {
        let n = self.review.files.len();
        match key.code {
            KeyCode::Char('j') | KeyCode::Down | KeyCode::Char('J') => self.goto_file((self.file + 1).min(n - 1)),
            KeyCode::Char('k') | KeyCode::Up | KeyCode::Char('K') => self.goto_file(self.file.saturating_sub(1)),
            KeyCode::Char('g') | KeyCode::Home => self.goto_file(0),
            KeyCode::Char('G') | KeyCode::End => self.goto_file(n - 1),
            KeyCode::Enter | KeyCode::Tab | KeyCode::BackTab | KeyCode::Esc | KeyCode::Char('l') | KeyCode::Right => {
                self.focus = Focus::Diff
            }
            KeyCode::Char('a') | KeyCode::Char('A') => {
                self.review.decide_file(self.file, Decision::Accept);
                self.goto_file((self.file + 1).min(n - 1));
            }
            KeyCode::Char('r') | KeyCode::Char('R') => {
                self.review.decide_file(self.file, Decision::Reject);
                self.goto_file((self.file + 1).min(n - 1));
            }
            KeyCode::Char('u') => self.review.decide_file(self.file, Decision::Pending),
            KeyCode::Char('q') => return self.quit_or_confirm(),
            KeyCode::Char('w') => self.mode = Mode::ConfirmWrite,
            KeyCode::Char('t') => self.cycle_theme(),
            KeyCode::Char('C') => {
                self.input = self.review.note.clone();
                self.mode = Mode::Note;
            }
            KeyCode::Char('?') => self.mode = Mode::Help,
            _ => {}
        }
        None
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
            KeyCode::Char('q') | KeyCode::Esc => return self.quit_or_confirm(),
            KeyCode::Char('j') | KeyCode::Down => self.set_cursor(c + 1),
            KeyCode::Char('k') | KeyCode::Up => self.set_cursor(c - 1),
            KeyCode::Char('g') | KeyCode::Home => self.set_cursor(0),
            KeyCode::Char('G') | KeyCode::End => self.set_cursor(isize::MAX / 2),
            KeyCode::Char('n') => self.next_hunk(true),
            KeyCode::Char('N') | KeyCode::Char('p') => self.next_hunk(false),
            KeyCode::Char('J') | KeyCode::Right | KeyCode::Char(']') => self.step_file(true),
            KeyCode::Char('K') | KeyCode::Left | KeyCode::Char('[') => self.step_file(false),
            KeyCode::Tab | KeyCode::BackTab => self.focus = Focus::Files,
            KeyCode::Char('a') => self.decide(Decision::Accept),
            KeyCode::Char('r') => self.decide(Decision::Reject),
            KeyCode::Char('u') => {
                let h = self.current_hunk();
                self.review.decide(self.file, h, Decision::Pending);
            }
            KeyCode::Char('A') | KeyCode::Char('R') => {
                let d = if key.code == KeyCode::Char('A') { Decision::Accept } else { Decision::Reject };
                self.review.decide_file(self.file, d);
                let last = self.review.files[self.file].hunks.len() - 1;
                self.advance(last);
            }
            KeyCode::Char('c') => {
                let k = self.row_key(self.current_row());
                self.input = self.review.comments.get(&k).cloned().unwrap_or_default();
                self.mode = Mode::Comment(k);
            }
            KeyCode::Char('x') => {
                let k = self.row_key(self.current_row());
                if self.review.comments.remove(&k).is_some() {
                    self.message = Some("Comment deleted.".into());
                }
            }
            KeyCode::Char('C') => {
                self.input = self.review.note.clone();
                self.mode = Mode::Note;
            }
            KeyCode::Char('t') => self.cycle_theme(),
            KeyCode::Char('w') => self.mode = Mode::ConfirmWrite,
            KeyCode::Char('?') => self.mode = Mode::Help,
            _ => {}
        }
        None
    }
}
