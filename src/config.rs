//! Settings from `.revu.toml` at the repository root (shared with the team)
//! and `~/.config/revu/config.toml` (personal defaults). The repository file
//! wins for single values; lists from both apply.
//!
//! ```toml
//! theme = "OneHalfDark"          # color theme of the reviewer
//! context = 3                    # lines of context around changes (-U)
//! ignore = ["Cargo.lock", "**/*.snap"]   # never shown, never changed by revu
//! accept = ["package-lock.json"] # accepted in advance in the reviewer
//! ```

use anyhow::{Context, Result};
use globset::{Glob, GlobSet, GlobSetBuilder};
use serde::Deserialize;
use std::path::{Path, PathBuf};

pub const FILE: &str = ".revu.toml";

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    theme: Option<String>,
    context: Option<u32>,
    #[serde(default)]
    ignore: Vec<String>,
    #[serde(default)]
    accept: Vec<String>,
}

#[derive(Debug, Default)]
pub struct Config {
    pub theme: Option<String>,
    pub context: Option<u32>,
    ignore: Option<GlobSet>,
    accept: Option<GlobSet>,
    /// Patterns as written, for messages.
    pub ignore_patterns: Vec<String>,
    pub accept_patterns: Vec<String>,
}

fn user_file() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(base.join("revu").join("config.toml"))
}

fn read(path: &Path) -> Result<Option<Raw>> {
    match std::fs::read_to_string(path) {
        Ok(s) => Ok(Some(toml::from_str(&s).with_context(|| format!("reading {}", path.display()))?)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
    }
}

/// A pattern without `/` matches the file name in any directory, like .gitignore.
fn globs(patterns: &[String]) -> Result<Option<GlobSet>> {
    if patterns.is_empty() {
        return Ok(None);
    }
    let mut b = GlobSetBuilder::new();
    for p in patterns {
        let p = p.trim_start_matches("./");
        let full = if p.contains('/') { p.trim_start_matches('/').to_string() } else { format!("**/{p}") };
        b.add(Glob::new(&full).with_context(|| format!("bad pattern {p:?} in revu config"))?);
    }
    Ok(Some(b.build()?))
}

impl Config {
    pub fn load(root: &Path) -> Result<Config> {
        let user = match user_file() {
            Some(p) => read(&p)?.unwrap_or_default(),
            None => Raw::default(),
        };
        let repo = read(&root.join(FILE))?.unwrap_or_default();
        let ignore: Vec<String> = user.ignore.into_iter().chain(repo.ignore).collect();
        let accept: Vec<String> = user.accept.into_iter().chain(repo.accept).collect();
        Ok(Config {
            theme: repo.theme.or(user.theme),
            context: repo.context.or(user.context),
            ignore: globs(&ignore)?,
            accept: globs(&accept)?,
            ignore_patterns: ignore,
            accept_patterns: accept,
        })
    }

    pub fn ignored(&self, path: &str) -> bool {
        self.ignore.as_ref().is_some_and(|g| g.is_match(path))
    }

    pub fn auto_accepted(&self, path: &str) -> bool {
        self.accept.as_ref().is_some_and(|g| g.is_match(path))
    }
}
