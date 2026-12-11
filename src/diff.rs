//! Loading and parsing unified diffs from git.

use anyhow::{anyhow, bail, Context, Result};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Untracked files bigger than this are listed but their content is not shown.
const MAX_UNTRACKED_BYTES: u64 = 512 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineKind {
    Context,
    Add,
    Del,
    NoNewline,
}

#[derive(Clone, Debug)]
pub struct DiffLine {
    pub kind: LineKind,
    pub text: String,
    pub old_no: Option<u32>,
    pub new_no: Option<u32>,
}

#[derive(Clone, Debug, Default)]
pub struct Hunk {
    /// The `@@ ... @@` line, or a description for synthetic hunks.
    pub header: String,
    pub old_start: u32,
    pub old_len: u32,
    pub new_start: u32,
    pub new_len: u32,
    pub lines: Vec<DiffLine>,
    /// Patch text of this hunk (header + lines), newline-terminated, for display.
    /// Bytes that are not UTF-8 are replaced; use `bytes` to apply the patch.
    pub raw: String,
    /// Exact patch bytes of this hunk, as git printed them.
    pub bytes: Vec<u8>,
    /// A placeholder hunk for files without textual hunks (binary, mode change, ...).
    pub synthetic: bool,
}

impl Hunk {
    pub fn synthetic(desc: impl Into<String>) -> Self {
        Hunk { header: desc.into(), synthetic: true, ..Default::default() }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileKind {
    Modified,
    Added,
    Deleted,
    Untracked,
    Binary,
    ModeOnly,
    /// A submodule whose checked-out commit changed (`Subproject commit` lines).
    Submodule,
}

impl FileKind {
    pub fn label(self) -> &'static str {
        match self {
            FileKind::Modified => "modified",
            FileKind::Added => "added",
            FileKind::Deleted => "deleted",
            FileKind::Untracked => "new file",
            FileKind::Binary => "binary",
            FileKind::ModeOnly => "mode change",
            FileKind::Submodule => "submodule",
        }
    }
}

#[derive(Clone, Debug)]
pub struct FileDiff {
    pub path: String,
    pub kind: FileKind,
    /// Everything before the first hunk (`diff --git`, `index`, `---`, `+++`, ...).
    pub header: String,
    /// Exact bytes of `header`.
    pub header_bytes: Vec<u8>,
    pub hunks: Vec<Hunk>,
    pub adds: usize,
    pub dels: usize,
    /// A symbolic link: its content is the path it points to.
    pub symlink: bool,
}

impl FileDiff {
    /// What kind of change this is, for people: `modified`, `new file`, `added symlink`...
    pub fn label(&self) -> String {
        if self.symlink {
            format!("{} symlink", self.kind.label())
        } else {
            self.kind.label().to_string()
        }
    }

    /// Files whose hunks can only be accepted or rejected together.
    pub fn whole_file(&self) -> bool {
        self.kind != FileKind::Modified
    }

    /// Whether any hunk has no context lines (`-U0`, or a file rewritten end to
    /// end): `git apply` then needs `--unidiff-zero`.
    pub fn zero_context(&self) -> bool {
        self.hunks.iter().any(|h| !h.synthetic && !h.lines.iter().any(|l| l.kind == LineKind::Context))
    }

    /// A patch containing only the given hunks of this file, byte for byte as
    /// git printed it (so files that are not UTF-8 still apply).
    pub fn patch(&self, hunks: &[usize]) -> Vec<u8> {
        let mut s = self.header_bytes.clone();
        for &i in hunks {
            s.extend_from_slice(&self.hunks[i].bytes);
        }
        s
    }
}

impl FileDiff {
    /// A patch of some lines of some hunks. `picks` holds, per hunk, which of
    /// its lines are selected (one flag per line). Unselected changes are left
    /// out so that the patch applies to the right side:
    /// - to stage (`revert == false`, applied to the index, the old side):
    ///   unselected additions are dropped and unselected removals become context;
    /// - to revert (`revert == true`, applied with `-R` to the working tree, the
    ///   new side): unselected additions become context and unselected removals
    ///   are dropped.
    ///
    /// Hunks with every change selected are copied byte for byte; hunks with
    /// none are left out.
    pub fn partial_patch(&self, picks: &[(usize, Vec<bool>)], revert: bool) -> Vec<u8> {
        let mut out = self.header_bytes.clone();
        for (hi, sel) in picks {
            let h = &self.hunks[*hi];
            let changes = |want: bool| {
                h.lines.iter().zip(sel).any(|(l, s)| matches!(l.kind, LineKind::Add | LineKind::Del) && *s == want)
            };
            if h.synthetic || !changes(true) {
                continue;
            }
            if !changes(false) {
                out.extend_from_slice(&h.bytes);
                continue;
            }
            let body: Vec<&[u8]> = h.bytes.split_inclusive(|b| *b == b'\n').skip(1).collect();
            let mut lines: Vec<Vec<u8>> = Vec::new();
            let (mut old_len, mut new_len) = (0u32, 0u32);
            let mut kept_prev = true;
            for (i, l) in h.lines.iter().enumerate() {
                let raw = body.get(i).copied().unwrap_or(b"\n");
                let picked = sel.get(i).copied().unwrap_or(false);
                let as_context = || {
                    let mut v = raw.to_vec();
                    v[0] = b' ';
                    v
                };
                let emitted = match (l.kind, picked, revert) {
                    (LineKind::Context, _, _) => Some((raw.to_vec(), 1, 1)),
                    (LineKind::Add, true, _) => Some((raw.to_vec(), 0, 1)),
                    (LineKind::Del, true, _) => Some((raw.to_vec(), 1, 0)),
                    (LineKind::Add, false, true) | (LineKind::Del, false, false) => Some((as_context(), 1, 1)),
                    (LineKind::Add, false, false) | (LineKind::Del, false, true) => None,
                    (LineKind::NoNewline, _, _) => {
                        if kept_prev {
                            lines.push(raw.to_vec());
                        }
                        continue;
                    }
                };
                kept_prev = emitted.is_some();
                if let Some((bytes, o, n)) = emitted {
                    lines.push(bytes);
                    old_len += o;
                    new_len += n;
                }
            }
            // Only the side git applies to matters: the old one to stage, the
            // new one (with -R) to revert. Both keep their original start.
            out.extend_from_slice(format!("@@ -{},{old_len} +{},{new_len} @@\n", h.old_start, h.new_start).as_bytes());
            lines.iter().for_each(|l| out.extend_from_slice(l));
        }
        out
    }
}

/// For the side-by-side view: the line drawn next to line `l` of the hunk.
/// In a run of removed lines followed by added ones, the i-th removed line
/// pairs with the i-th added line.
pub fn split_partner(h: &Hunk, l: usize) -> Option<usize> {
    let kind = |i: usize| h.lines.get(i).map(|x| x.kind);
    match kind(l)? {
        LineKind::Del => {
            let start = (0..=l).rev().take_while(|&i| kind(i) == Some(LineKind::Del)).last()?;
            let end = (l..h.lines.len()).take_while(|&i| kind(i) == Some(LineKind::Del)).last()? + 1;
            let p = end + (l - start);
            let adds = (end..h.lines.len()).take_while(|&i| kind(i) == Some(LineKind::Add)).count();
            (l - start < adds).then_some(p)
        }
        LineKind::Add => {
            let start = (0..=l).rev().take_while(|&i| kind(i) == Some(LineKind::Add)).last()?;
            let dels = (0..start).rev().take_while(|&i| kind(i) == Some(LineKind::Del)).count();
            (l - start < dels).then(|| start - dels + (l - start))
        }
        _ => None,
    }
}

fn parse_range(s: &str) -> (u32, u32) {
    let mut it = s.splitn(2, ',');
    let start = it.next().and_then(|x| x.parse().ok()).unwrap_or(0);
    let len = it.next().map(|x| x.parse().unwrap_or(0)).unwrap_or(1);
    (start, len)
}

fn parse_hunk_header(l: &str) -> (u32, u32, u32, u32) {
    let mut parts = l.split_whitespace().skip(1);
    let old = parts.next().unwrap_or("-0").trim_start_matches('-');
    let new = parts.next().unwrap_or("+0").trim_start_matches('+');
    let (a, b) = parse_range(old);
    let (c, d) = parse_range(new);
    (a, b, c, d)
}

/// Decode a C-style quoted path as git prints it (`"a/qu\\"ote"`), starting at
/// the opening quote. Returns the path and the rest of the string.
fn unquote(s: &str) -> Option<(String, &str)> {
    let b = s.as_bytes();
    if b.first() != Some(&b'"') {
        return None;
    }
    let mut out = Vec::new();
    let mut i = 1;
    while i < b.len() {
        match b[i] {
            b'"' => return Some((String::from_utf8_lossy(&out).into_owned(), &s[i + 1..])),
            b'\\' if i + 1 < b.len() => {
                i += 1;
                match b[i] {
                    b'0'..=b'7' => {
                        let mut v: u32 = 0;
                        let mut n = 0;
                        while n < 3 && i < b.len() && (b'0'..=b'7').contains(&b[i]) {
                            v = v * 8 + (b[i] - b'0') as u32;
                            i += 1;
                            n += 1;
                        }
                        out.push(v as u8);
                        continue;
                    }
                    b'a' => out.push(7),
                    b'b' => out.push(8),
                    b't' => out.push(b'\t'),
                    b'n' => out.push(b'\n'),
                    b'v' => out.push(11),
                    b'f' => out.push(12),
                    b'r' => out.push(b'\r'),
                    c => out.push(c),
                }
            }
            c => out.push(c),
        }
        i += 1;
    }
    None
}

/// Extract the path from `diff --git a/P b/P` (renames are disabled, so both sides match).
fn path_from_git_header(l: &str) -> String {
    let s = l["diff --git ".len()..].trim_end_matches('\r');
    if let Some((a, _)) = unquote(s) {
        return a.strip_prefix("a/").unwrap_or(&a).to_string();
    }
    if s.len() >= 5 && (s.len() - 1).is_multiple_of(2) {
        let half = (s.len() - 1) / 2;
        if s.is_char_boundary(half) && s.is_char_boundary(half + 1) {
            let (a, b) = (&s[..half], &s[half + 1..]);
            if a.starts_with("a/") && b.starts_with("b/") && a[2..] == b[2..] {
                return a[2..].to_string();
            }
        }
    }
    s.rsplit_once(" b/").map(|(_, p)| p.to_string()).unwrap_or_else(|| s.to_string())
}

/// Parse `git diff` output into files and hunks.
pub fn parse(text: &[u8]) -> Vec<FileDiff> {
    let mut files: Vec<FileDiff> = Vec::new();
    let mut in_hunk = false;
    let (mut o, mut n) = (0u32, 0u32);

    for rb in text.split_inclusive(|b| *b == b'\n') {
        let mut bytes = rb.to_vec();
        if !bytes.ends_with(b"\n") {
            bytes.push(b'\n');
        }
        let decoded = String::from_utf8_lossy(&bytes).into_owned();
        let l = decoded.strip_suffix('\n').unwrap_or(&decoded);
        let with_nl = decoded.clone();

        if l.starts_with("diff --git ") {
            files.push(FileDiff {
                path: path_from_git_header(l),
                kind: FileKind::Modified,
                header: with_nl,
                header_bytes: bytes,
                hunks: Vec::new(),
                adds: 0,
                dels: 0,
                symlink: false,
            });
            in_hunk = false;
            continue;
        }
        let Some(f) = files.last_mut() else { continue };

        if l.starts_with("@@ ") {
            let (a, b, c, d) = parse_hunk_header(l);
            f.hunks.push(Hunk {
                header: l.to_string(),
                old_start: a,
                old_len: b,
                new_start: c,
                new_len: d,
                lines: Vec::new(),
                raw: with_nl,
                bytes,
                synthetic: false,
            });
            (o, n) = (a, c);
            in_hunk = true;
            continue;
        }

        if in_hunk {
            let (kind, text) = match l.as_bytes().first() {
                Some(b'+') => (LineKind::Add, &l[1..]),
                Some(b'-') => (LineKind::Del, &l[1..]),
                Some(b' ') => (LineKind::Context, &l[1..]),
                Some(b'\\') => (LineKind::NoNewline, l),
                None => (LineKind::Context, ""),
                _ => continue,
            };
            let (old_no, new_no) = match kind {
                LineKind::Context => {
                    o += 1;
                    n += 1;
                    (Some(o - 1), Some(n - 1))
                }
                LineKind::Add => {
                    n += 1;
                    f.adds += 1;
                    (None, Some(n - 1))
                }
                LineKind::Del => {
                    o += 1;
                    f.dels += 1;
                    (Some(o - 1), None)
                }
                LineKind::NoNewline => (None, None),
            };
            let h = f.hunks.last_mut().expect("in_hunk implies a hunk");
            h.lines.push(DiffLine { kind, text: text.to_string(), old_no, new_no });
            h.raw.push_str(&with_nl);
            h.bytes.extend_from_slice(&bytes);
        } else {
            if l.ends_with(" 120000") && (l.starts_with("new ") || l.starts_with("deleted ") || l.starts_with("index "))
            {
                f.symlink = true;
            }
            if l.starts_with("new file mode") {
                f.kind = FileKind::Added;
            } else if l.starts_with("deleted file mode") {
                f.kind = FileKind::Deleted;
            } else if l.starts_with("Binary files ") || l == "GIT binary patch" {
                f.kind = FileKind::Binary;
            }
            f.header.push_str(&with_nl);
            f.header_bytes.extend_from_slice(&bytes);
        }
    }

    for f in &mut files {
        let submodule = |l: &DiffLine| l.text.starts_with("Subproject commit ");
        if f.hunks
            .iter()
            .any(|h| !h.lines.is_empty() && h.lines.iter().filter(|l| l.kind != LineKind::NoNewline).all(submodule))
        {
            f.kind = FileKind::Submodule;
        }
        if f.hunks.is_empty() {
            let desc = match f.kind {
                FileKind::Binary => "binary file changed (content not shown)".to_string(),
                FileKind::Added => "new empty file".to_string(),
                FileKind::Deleted => "empty file deleted".to_string(),
                _ => {
                    f.kind = FileKind::ModeOnly;
                    let modes: Vec<&str> =
                        f.header.lines().filter(|l| l.starts_with("old mode") || l.starts_with("new mode")).collect();
                    format!("file mode changed ({})", modes.join(" → "))
                }
            };
            f.hunks.push(Hunk::synthetic(desc));
        }
    }
    files
}

/// A branch review: everything since the current branch split from `name`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Base {
    /// What the user passed, e.g. `main` or `origin/main`.
    pub name: String,
    /// The commit both histories share; the diff starts here.
    pub merge_base: String,
    /// The current branch name (`HEAD` when detached).
    pub branch: String,
    /// Set for `--since-review`: the snapshot of the working tree now, compared
    /// with `merge_base`, the snapshot taken when the last review was written.
    pub since_review: Option<String>,
}

impl Base {
    pub fn resolve(root: &Path, name: &str) -> Result<Base> {
        let commit = git_out(root, &["rev-parse", "--verify", "--quiet", &format!("{name}^{{commit}}")])
            .map_err(|_| anyhow!("unknown base {name:?}: not a branch, tag or commit"))?;
        let mb = git_out(root, &["merge-base", commit.trim(), "HEAD"])
            .with_context(|| format!("{name} and HEAD have no common history"))?;
        let branch = git_out(root, &["rev-parse", "--abbrev-ref", "HEAD"])
            .map(|s| s.trim().to_string())
            .unwrap_or_else(|_| "HEAD".into());
        Ok(Base { name: name.to_string(), merge_base: mb.trim().to_string(), branch, since_review: None })
    }

    pub fn short(&self) -> &str {
        &self.merge_base[..self.merge_base.len().min(7)]
    }

    /// Compare the working tree with the snapshot of the last review (`review_tree`,
    /// recorded when it was written). `now_tree` is a snapshot of the working tree
    /// now, untracked files included, so files created since show up as added.
    pub fn since_review(root: &Path, review_id: &str, review_tree: &str, now_tree: String) -> Result<Base> {
        if git(root).args(["cat-file", "-e", &format!("{review_tree}^{{tree}}")]).output()?.status.success() {
            Ok(Base {
                name: format!("the last review ({review_id})"),
                merge_base: review_tree.to_string(),
                branch: "the working tree".into(),
                since_review: Some(now_tree),
            })
        } else {
            bail!("the snapshot of review {review_id} is no longer in the repository (git gc removed it)")
        }
    }

    /// Arguments for `git diff`: the working tree against the merge-base, or
    /// the two snapshots for `--since-review`.
    pub fn diff_args(&self) -> Vec<String> {
        match &self.since_review {
            Some(now) => vec![self.merge_base.clone(), now.clone()],
            None => vec![self.merge_base.clone()],
        }
    }
}

pub fn git(root: &Path) -> Command {
    let mut c = Command::new("git");
    c.current_dir(root);
    c
}

/// Run git and return stdout; fails on a non-zero exit.
pub fn git_out(root: &Path, args: &[&str]) -> Result<String> {
    let out = git(root).args(args).output().context("failed to run git")?;
    if !out.status.success() {
        bail!("git {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Run git and return raw stdout bytes; fails on a non-zero exit.
pub fn git_bytes(root: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let out = git(root).args(args).output().context("failed to run git")?;
    if !out.status.success() {
        bail!("git {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(out.stdout)
}

/// Run git with `input` on stdin.
pub fn git_stdin(root: &Path, args: &[&str], input: &[u8]) -> Result<()> {
    let mut child = git(root)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .context("failed to run git")?;
    child.stdin.take().expect("piped stdin").write_all(input)?;
    let out = child.wait_with_output()?;
    if !out.status.success() {
        bail!("git {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(())
}

/// Files with unresolved merge conflicts. `git diff` shows them in a combined
/// format revu cannot accept or reject hunk by hunk.
pub fn unmerged(root: &Path) -> Result<Vec<String>> {
    let out = git_bytes(root, &["-c", "core.quotepath=false", "diff", "--name-only", "--diff-filter=U", "-z"])?;
    Ok(out.split(|b| *b == 0).filter(|p| !p.is_empty()).map(|p| String::from_utf8_lossy(p).into_owned()).collect())
}

pub fn repo_root() -> Result<PathBuf> {
    let s = git_out(Path::new("."), &["rev-parse", "--show-toplevel"])
        .context("revu must be run inside a git repository")?;
    Ok(PathBuf::from(s.trim()))
}

const DIFF_ARGS: &[&str] = &[
    "-c",
    "core.quotepath=false",
    "diff",
    "--no-color",
    "--no-ext-diff",
    "--no-textconv",
    "--no-renames",
    "--src-prefix=a/",
    "--dst-prefix=b/",
];

/// Load the changes to review. `git_args` are passed to `git diff`;
/// `context` is the number of unchanged lines around each hunk.
pub fn load(root: &Path, git_args: &[String], untracked: bool, context: u32) -> Result<Vec<FileDiff>> {
    let unified = format!("-U{context}");
    let mut args: Vec<&str> = DIFF_ARGS.to_vec();
    args.push(&unified);
    args.extend(git_args.iter().map(String::as_str));
    let mut files = parse(&git_bytes(root, &args)?);
    // `.gitattributes` can mark any file binary (`-diff`), which would hide its content:
    // show text files as text whatever the attributes say.
    for f in files.iter_mut().filter(|f| f.kind == FileKind::Binary && looks_text(&root.join(&f.path))) {
        let mut args: Vec<&str> = DIFF_ARGS.to_vec();
        args.extend([unified.as_str(), "--text"]);
        args.extend(git_args.iter().map(String::as_str));
        if !git_args.iter().any(|a| a == "--") {
            args.push("--");
        }
        args.push(&f.path);
        if let Some(text) = parse(&git_bytes(root, &args)?).into_iter().find(|t| t.path == f.path) {
            *f = text;
        }
    }

    if untracked {
        let list = git_out(root, &["ls-files", "--others", "--exclude-standard", "-z"])?;
        for p in list.split('\0').filter(|p| !p.is_empty() && !p.starts_with(".revu/")) {
            files.push(untracked_file(root, p)?);
        }
    }
    Ok(files)
}

/// A file whose first 8 KB hold no NUL byte, the test git itself uses for binary content.
fn looks_text(path: &Path) -> bool {
    use std::io::Read;
    let Ok(file) = std::fs::File::open(path) else { return false };
    let mut head = Vec::new();
    file.take(8000).read_to_end(&mut head).is_ok() && !head.contains(&0)
}

/// How many lines of a large new file are shown.
const PREVIEW_LINES: usize = 2000;

fn synthetic_file(path: &str, hunk: Hunk) -> FileDiff {
    FileDiff {
        path: path.to_string(),
        kind: FileKind::Untracked,
        header: String::new(),
        header_bytes: Vec::new(),
        hunks: vec![hunk],
        adds: 0,
        dels: 0,
        symlink: false,
    }
}

fn untracked_file(root: &Path, path: &str) -> Result<FileDiff> {
    let full = root.join(path);
    // A directory listed by git is a repository of its own nested in this one.
    if path.ends_with('/') {
        return Ok(synthetic_file(
            path,
            Hunk::synthetic("nested git repository (not reviewed: add it as a submodule or to .gitignore)"),
        ));
    }
    let size = std::fs::metadata(&full).map(|m| m.len()).unwrap_or(0);
    let mut f = if size > MAX_UNTRACKED_BYTES && !looks_text(&full) {
        synthetic_file(path, Hunk::synthetic(format!("large binary file ({} KB, content not shown)", size / 1024)))
    } else if size > MAX_UNTRACKED_BYTES {
        // Too big to diff in full, but never accepted unseen: show its start.
        use std::io::{BufRead, BufReader};
        let reader = BufReader::new(std::fs::File::open(&full).with_context(|| format!("reading {path}"))?);
        let mut hunk = Hunk::synthetic(format!(
            "large new file ({} KB): first {PREVIEW_LINES} lines shown, accepting stages all of it",
            size / 1024
        ));
        for (i, line) in reader.split(b'\n').take(PREVIEW_LINES).enumerate() {
            let text = String::from_utf8_lossy(&line?).into_owned();
            hunk.lines.push(DiffLine { kind: LineKind::Add, text, old_no: None, new_no: Some(i as u32 + 1) });
        }
        let mut f = synthetic_file(path, hunk);
        f.adds = f.hunks[0].lines.len();
        f
    } else {
        let mut args: Vec<&str> = DIFF_ARGS.to_vec();
        if looks_text(&full) {
            args.push("--text");
        }
        args.extend(["--no-index", "--", "/dev/null", path]);
        let out = git(root).args(&args).output().context("failed to run git")?;
        // `git diff --no-index` exits with 1 when the files differ.
        if !matches!(out.status.code(), Some(0) | Some(1)) {
            bail!("git diff {path}: {}", String::from_utf8_lossy(&out.stderr).trim());
        }
        let mut parsed = parse(&out.stdout);
        if parsed.is_empty() {
            synthetic_file(path, Hunk::synthetic("new empty file"))
        } else {
            parsed.remove(0)
        }
    };
    f.symlink = std::fs::symlink_metadata(&full).is_ok_and(|m| m.file_type().is_symlink());
    f.path = path.to_string();
    f.kind = FileKind::Untracked;
    Ok(f)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "diff --git a/src/my file.rs b/src/my file.rs
index 1111111..2222222 100644
--- a/src/my file.rs
+++ b/src/my file.rs
@@ -1,3 +1,4 @@ fn main() {
 a
-b
+B
+c
 d
@@ -10 +11,0 @@
-gone
\\ No newline at end of file
diff --git a/img.png b/img.png
index 1..2 100644
Binary files a/img.png and b/img.png differ
diff --git a/run.sh b/run.sh
old mode 100644
new mode 100755
";

    #[test]
    fn parses_files_hunks_and_line_numbers() {
        let files = parse(SAMPLE.as_bytes());
        assert_eq!(files.len(), 3);
        let f = &files[0];
        assert_eq!(f.path, "src/my file.rs");
        assert_eq!(f.kind, FileKind::Modified);
        assert_eq!((f.adds, f.dels), (2, 2));
        assert_eq!(f.hunks.len(), 2);
        let h = &f.hunks[0];
        assert_eq!((h.old_start, h.old_len, h.new_start, h.new_len), (1, 3, 1, 4));
        assert_eq!(h.lines[1].kind, LineKind::Del);
        assert_eq!(h.lines[1].old_no, Some(2));
        assert_eq!(h.lines[3].new_no, Some(3));
        assert_eq!(h.lines[4].old_no, Some(3));
        assert_eq!(h.lines[4].new_no, Some(4));
        assert_eq!(f.hunks[1].lines[1].kind, LineKind::NoNewline);
        assert!(f.patch(&[1]).ends_with(b"-gone\n\\ No newline at end of file\n"));
        assert_eq!(files[1].kind, FileKind::Binary);
        assert!(files[1].hunks[0].synthetic);
        assert_eq!(files[2].kind, FileKind::ModeOnly);
    }
}
