//! Per-file stamps: modification time and MD5 of the content. A review keeps
//! the stamps of the files it covers, so revu can tell exactly which files
//! changed since (while the reviewer was open, or since the review was written).

use md5::{Digest, Md5};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;
use std::time::UNIX_EPOCH;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stamp {
    /// Path relative to the repo root.
    pub path: String,
    /// Modification time in milliseconds since the epoch; `None` when the file is absent.
    pub mtime: Option<u64>,
    /// MD5 of the content (of the target path for a symlink); `None` when the file is absent.
    pub md5: Option<String>,
    /// When the stamp was taken, in milliseconds since the epoch.
    #[serde(default)]
    pub taken: u64,
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

fn mtime_ms(m: &fs::Metadata) -> Option<u64> {
    m.modified().ok()?.duration_since(UNIX_EPOCH).ok().map(|d| d.as_millis() as u64)
}

fn md5_of(root: &Path, path: &str, m: &fs::Metadata) -> Option<String> {
    let full = root.join(path);
    let bytes = if m.file_type().is_symlink() {
        fs::read_link(&full).ok()?.to_string_lossy().into_owned().into_bytes()
    } else if m.is_file() {
        fs::read(&full).ok()?
    } else {
        Vec::new()
    };
    // Lowercase hex, built by hand: digest 0.11 arrays don't implement LowerHex.
    Some(Md5::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect())
}

/// Stamp one file as it is now.
pub fn take(root: &Path, path: &str) -> Stamp {
    match fs::symlink_metadata(root.join(path)) {
        Ok(m) => Stamp { path: path.to_string(), mtime: mtime_ms(&m), md5: md5_of(root, path, &m), taken: now_ms() },
        Err(_) => Stamp { path: path.to_string(), mtime: None, md5: None, taken: now_ms() },
    }
}

/// Stamp every path, once each, in order.
pub fn take_all<'a>(root: &Path, paths: impl IntoIterator<Item = &'a str>) -> Vec<Stamp> {
    let mut seen = std::collections::HashSet::new();
    paths.into_iter().filter(|p| seen.insert(*p)).map(|p| take(root, p)).collect()
}

/// Whether the file's content differs from the stamp. The modification time
/// is the quick check: when it is unchanged the file is not read again; when
/// it changed, the MD5 decides (a touched but identical file is not a change).
/// A file modified within 2 s of its stamp is always re-read, because some
/// file systems keep only coarse modification times ("racy" timestamps).
pub fn changed(root: &Path, s: &Stamp) -> bool {
    match fs::symlink_metadata(root.join(&s.path)) {
        Err(_) => s.md5.is_some(),
        Ok(m) => {
            if s.md5.is_none() {
                return true;
            }
            let settled = s.mtime.is_some_and(|t| t.saturating_add(2000) < s.taken);
            if settled && mtime_ms(&m) == s.mtime {
                return false;
            }
            md5_of(root, &s.path, &m) != s.md5
        }
    }
}

/// Paths whose content changed since they were stamped.
pub fn changed_paths(root: &Path, stamps: &[Stamp]) -> Vec<String> {
    stamps.iter().filter(|s| changed(root, s)).map(|s| s.path.clone()).collect()
}

#[cfg(test)]
mod md5_tests {
    /// Stamps saved by earlier versions must still compare equal: same lowercase hex as before.
    #[test]
    fn md5_is_lowercase_hex() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a"), "abc").unwrap();
        let m = std::fs::symlink_metadata(dir.path().join("a")).unwrap();
        assert_eq!(super::md5_of(dir.path(), "a", &m).unwrap(), "900150983cd24fb0d6963f7d28e17f72");
    }
}
