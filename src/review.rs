//! Review state: decisions and comments, independent of the UI.

use crate::diff::{Base, FileDiff, LineKind};
use crate::stamp::{self, Stamp};
use std::collections::BTreeMap;
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    Pending,
    Accept,
    /// Reject and discard: the change is reverted when the review is written.
    Reject,
    /// Reject and improve: the change stays in the working tree, unstaged, and
    /// the review asks the agent to revise it. Always a whole-hunk decision.
    Improve,
    /// Some lines accepted or rejected and others not: see `Review::lines`.
    Mixed,
}

/// (file, hunk, line within hunk); `None` line means a comment on the hunk itself.
pub type CommentKey = (usize, usize, Option<usize>);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileStatus {
    Pending,
    Accepted,
    Rejected,
    Improve,
    Mixed,
}

pub struct Review {
    pub files: Vec<FileDiff>,
    pub decisions: Vec<Vec<Decision>>,
    pub comments: BTreeMap<CommentKey, String>,
    pub note: String,
    /// Set for branch reviews (`--base`): accepting changes nothing, rejecting reverts.
    pub base: Option<Base>,
    /// The files as they were when the review was loaded. When set, decisions
    /// on a file that changed since are not applied.
    pub stamps: Vec<Stamp>,
    /// Per-line decisions of `Mixed` hunks, one per line of the hunk (only
    /// those of added and removed lines matter).
    pub lines: BTreeMap<(usize, usize), Vec<Decision>>,
    /// Comments that cover several lines: the comment is keyed on the last
    /// line, and this maps its key to the first line.
    pub ranges: BTreeMap<CommentKey, usize>,
}

impl Review {
    pub fn new(files: Vec<FileDiff>) -> Self {
        let decisions = files.iter().map(|f| vec![Decision::Pending; f.hunks.len()]).collect();
        Review {
            files,
            decisions,
            comments: BTreeMap::new(),
            note: String::new(),
            base: None,
            stamps: Vec::new(),
            lines: BTreeMap::new(),
            ranges: BTreeMap::new(),
        }
    }

    /// Stamp every file of the review as it is now.
    pub fn stamp(&mut self, root: &Path) {
        self.stamps = stamp::take_all(root, self.files.iter().map(|f| f.path.as_str()));
    }

    /// (accepted, rejected, pending) hunk counts; `rejected` covers both
    /// discarded and to-improve hunks (`improve_count` tells them apart). A hunk
    /// decided line by line counts as pending while any of its changed lines
    /// is, else as rejected when any line is rejected, else as accepted.
    pub fn counts(&self) -> (usize, usize, usize) {
        let mut c = (0, 0, 0);
        for f in 0..self.files.len() {
            let x = self.counts_for(f);
            c = (c.0 + x.0, c.1 + x.1, c.2 + x.2);
        }
        c
    }

    /// (accepted, rejected, pending) hunk counts of one file.
    pub fn counts_for(&self, f: usize) -> (usize, usize, usize) {
        let mut c = (0, 0, 0);
        for (h, d) in self.decisions[f].iter().enumerate() {
            match self.summary(f, h, *d) {
                Decision::Accept => c.0 += 1,
                Decision::Reject | Decision::Improve => c.1 += 1,
                _ => c.2 += 1,
            }
        }
        c
    }

    /// How many hunks are rejected to improve (kept in place for the agent).
    pub fn improve_count(&self) -> usize {
        self.decisions.iter().flatten().filter(|d| **d == Decision::Improve).count()
    }

    /// The decision of hunk (f, h) as a whole: a hunk decided line by line
    /// reads as pending, rejected or accepted, as in `counts`.
    pub fn hunk_status(&self, f: usize, h: usize) -> Decision {
        self.summary(f, h, self.decisions[f][h])
    }

    fn summary(&self, f: usize, h: usize, d: Decision) -> Decision {
        if d != Decision::Mixed {
            return d;
        }
        let ds = self.change_decisions(f, h);
        if ds.contains(&Decision::Pending) {
            Decision::Pending
        } else if ds.contains(&Decision::Reject) {
            Decision::Reject
        } else {
            Decision::Accept
        }
    }

    /// Decisions of the added and removed lines of a hunk.
    fn change_decisions(&self, f: usize, h: usize) -> Vec<Decision> {
        let lines = self.line_decisions(f, h);
        self.files[f].hunks[h]
            .lines
            .iter()
            .zip(lines)
            .filter(|(l, _)| matches!(l.kind, LineKind::Add | LineKind::Del))
            .map(|(_, d)| d)
            .collect()
    }

    /// The decision of every line of a hunk.
    pub fn line_decisions(&self, f: usize, h: usize) -> Vec<Decision> {
        match self.lines.get(&(f, h)) {
            Some(ds) => ds.clone(),
            None => vec![self.decisions[f][h]; self.files[f].hunks[h].lines.len()],
        }
    }

    /// Whether a hunk can be decided line by line (not a whole-file change).
    pub fn splittable(&self, f: usize) -> bool {
        !self.files[f].whole_file()
    }

    /// Decide lines `from..=to` of a hunk. Whole-file changes are decided as a whole.
    /// "Improve" always applies to the whole hunk.
    pub fn decide_lines(&mut self, f: usize, h: usize, from: usize, to: usize, d: Decision) {
        if !self.splittable(f) || d == Decision::Improve {
            return self.decide(f, h, d);
        }
        let mut ds = self.line_decisions(f, h);
        for x in ds.iter_mut().take(to + 1).skip(from) {
            *x = d;
        }
        self.set_lines(f, h, ds);
    }

    /// Set per-line decisions, collapsing to a plain hunk decision when every
    /// changed line agrees.
    pub fn set_lines(&mut self, f: usize, h: usize, ds: Vec<Decision>) {
        let kinds = &self.files[f].hunks[h].lines;
        let changed: Vec<Decision> = kinds
            .iter()
            .zip(&ds)
            .filter(|(l, _)| matches!(l.kind, LineKind::Add | LineKind::Del))
            .map(|(_, d)| *d)
            .collect();
        match changed.first() {
            Some(first) if changed.iter().any(|d| d != first) => {
                self.decisions[f][h] = Decision::Mixed;
                self.lines.insert((f, h), ds);
            }
            first => {
                self.decisions[f][h] = first.copied().unwrap_or(Decision::Pending);
                self.lines.remove(&(f, h));
            }
        }
    }

    pub fn dirty(&self) -> bool {
        self.decisions.iter().flatten().any(|d| *d != Decision::Pending)
            || !self.comments.is_empty()
            || !self.note.trim().is_empty()
    }

    pub fn decide(&mut self, file: usize, hunk: usize, d: Decision) {
        if self.files[file].whole_file() {
            self.decide_file(file, d);
        } else {
            self.decisions[file][hunk] = d;
            self.lines.remove(&(file, hunk));
        }
    }

    pub fn decide_file(&mut self, file: usize, d: Decision) {
        self.decisions[file].iter_mut().for_each(|x| *x = d);
        self.lines.retain(|(f, _), _| *f != file);
    }

    /// Decide every still pending hunk of a file that has no comment, leaving the hunks already decided and the
    /// commented ones as they are. Returns how many hunks were decided.
    pub fn decide_rest(&mut self, file: usize, d: Decision) -> usize {
        self.decide_rest_if(file, d, |_| true)
    }

    /// Like `decide_rest`, for the hunks `keep` returns true for.
    pub fn decide_rest_if(&mut self, file: usize, d: Decision, keep: impl Fn(&crate::diff::Hunk) -> bool) -> usize {
        if self.files[file].whole_file() {
            if self.decisions[file].iter().all(|x| *x == Decision::Pending)
                && !self.has_comment(file, 0)
                && self.files[file].hunks.iter().any(&keep)
            {
                self.decide_file(file, d);
                return 1;
            }
            return 0;
        }
        let rest: Vec<usize> = (0..self.decisions[file].len())
            .filter(|&h| {
                self.decisions[file][h] == Decision::Pending
                    && !self.has_comment(file, h)
                    && keep(&self.files[file].hunks[h])
            })
            .collect();
        rest.iter().for_each(|&h| self.decide(file, h, d));
        rest.len()
    }

    /// Whether a hunk, or any line in it, has a comment.
    pub fn has_comment(&self, file: usize, hunk: usize) -> bool {
        self.comments.range((file, hunk, None)..=(file, hunk, Some(usize::MAX))).next().is_some()
    }

    pub fn file_status(&self, file: usize) -> FileStatus {
        let ds: Vec<Decision> =
            self.decisions[file].iter().enumerate().map(|(h, d)| self.summary(file, h, *d)).collect();
        if self.decisions[file].contains(&Decision::Mixed) {
            return FileStatus::Mixed;
        }
        if ds.iter().all(|d| *d == Decision::Accept) {
            FileStatus::Accepted
        } else if ds.iter().all(|d| *d == Decision::Reject) {
            FileStatus::Rejected
        } else if ds.iter().all(|d| *d == Decision::Improve) {
            FileStatus::Improve
        } else if ds.iter().all(|d| *d == Decision::Pending) {
            FileStatus::Pending
        } else {
            FileStatus::Mixed
        }
    }

    /// The next pending hunk after (file, hunk), wrapping around.
    pub fn next_pending(&self, file: usize, hunk: usize) -> Option<(usize, usize)> {
        let all: Vec<(usize, usize)> =
            self.decisions.iter().enumerate().flat_map(|(f, ds)| (0..ds.len()).map(move |h| (f, h))).collect();
        let start = all.iter().position(|&p| p == (file, hunk)).map_or(0, |i| i + 1);
        (0..all.len()).map(|i| all[(start + i) % all.len()]).find(|&(f, h)| self.decisions[f][h] == Decision::Pending)
    }
}
