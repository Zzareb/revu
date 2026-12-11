//! Review state: decisions and comments, independent of the UI.

use crate::diff::{Base, FileDiff};
use crate::stamp::{self, Stamp};
use std::collections::BTreeMap;
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    Pending,
    Accept,
    Reject,
}

/// (file, hunk, line within hunk); `None` line means a comment on the hunk itself.
pub type CommentKey = (usize, usize, Option<usize>);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileStatus {
    Pending,
    Accepted,
    Rejected,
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
}

impl Review {
    pub fn new(files: Vec<FileDiff>) -> Self {
        let decisions = files.iter().map(|f| vec![Decision::Pending; f.hunks.len()]).collect();
        Review { files, decisions, comments: BTreeMap::new(), note: String::new(), base: None, stamps: Vec::new() }
    }

    /// Stamp every file of the review as it is now.
    pub fn stamp(&mut self, root: &Path) {
        self.stamps = stamp::take_all(root, self.files.iter().map(|f| f.path.as_str()));
    }

    /// (accepted, rejected, pending) hunk counts.
    pub fn counts(&self) -> (usize, usize, usize) {
        let mut c = (0, 0, 0);
        for d in self.decisions.iter().flatten() {
            match d {
                Decision::Accept => c.0 += 1,
                Decision::Reject => c.1 += 1,
                Decision::Pending => c.2 += 1,
            }
        }
        c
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
        }
    }

    pub fn decide_file(&mut self, file: usize, d: Decision) {
        self.decisions[file].iter_mut().for_each(|x| *x = d);
    }

    pub fn file_status(&self, file: usize) -> FileStatus {
        let ds = &self.decisions[file];
        if ds.iter().all(|d| *d == Decision::Accept) {
            FileStatus::Accepted
        } else if ds.iter().all(|d| *d == Decision::Reject) {
            FileStatus::Rejected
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
