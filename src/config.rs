//! Settings from `.revu.toml` at the repository root (shared with the team)
//! and `~/.config/revu/config.toml` (personal defaults). The repository file
//! wins for single values; lists from both apply. The reviewer and the agent
//! commands read `.revu.toml` as committed in the base of the review (HEAD, or
//! the merge-base with `--base`), never the working tree: a change under review
//! cannot hide itself. `.revu.toml` and `.gitattributes` are never ignored.
//!
//! ```toml
//! theme = "OneHalfDark"          # color theme of the reviewer
//! context = 3                    # lines of context around changes (-U)
//! ignore = ["Cargo.lock", "**/*.snap"]   # never shown, never changed by revu
//! accept = ["package-lock.json"] # accepted in advance in the reviewer
//! mouse = false                 # no clicks or wheel: keeps the terminal's text selection
//! snippets = ["nit: ", "needs a test"]  # Tab in an empty comment inserts the next one
//! icons = "ascii"                # plain ASCII marks, for fonts without ✓ ✗ ◐
//!
//! [web]                          # `revu web` (personal config only, never .revu.toml)
//! host = "127.0.0.1"             # address to listen on; others need allow_remote
//! port = 7420                    # 0 or unset: a free port
//! allow_remote = false           # true: allow a non-loopback host (unencrypted!)
//!
//! [colors]                       # override the theme's interface colors
//! background = "terminal"        # keep the terminal's own background
//! accent = "#61afef"
//! ```

use anyhow::{Context, Result};
use globset::{Glob, GlobSet, GlobSetBuilder};
use ratatui::style::Color;
use serde::Deserialize;
use std::path::{Path, PathBuf};

pub const FILE: &str = ".revu.toml";

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    theme: Option<String>,
    context: Option<u32>,
    mouse: Option<bool>,
    #[serde(default)]
    snippets: Vec<String>,
    #[serde(default)]
    ignore: Vec<String>,
    #[serde(default)]
    accept: Vec<String>,
    icons: Option<Icons>,
    #[serde(default)]
    colors: RawColors,
    /// Only read from the personal config: a repository file must not open the web server to the network.
    web: Option<RawWeb>,
}

#[derive(Debug, Default, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawWeb {
    host: Option<String>,
    port: Option<u16>,
    allow_remote: Option<bool>,
}

/// `[web]` settings of `revu web`, from `~/.config/revu/config.toml` only.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Web {
    pub host: Option<String>,
    pub port: Option<u16>,
    pub allow_remote: bool,
}

/// Marks used in the reviewer: Unicode (✓ ✗ ○ ◐) or plain ASCII (+ x - ~).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Icons {
    #[default]
    Unicode,
    Ascii,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawColors {
    background: Option<String>,
    foreground: Option<String>,
    dim: Option<String>,
    accent: Option<String>,
    added: Option<String>,
    removed: Option<String>,
    added_bg: Option<String>,
    removed_bg: Option<String>,
    cursor: Option<String>,
    warning: Option<String>,
}

/// Interface colors that replace the ones derived from the theme. Unset ones follow the theme.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct Colors {
    pub background: Option<Color>,
    pub foreground: Option<Color>,
    pub dim: Option<Color>,
    pub accent: Option<Color>,
    pub added: Option<Color>,
    pub removed: Option<Color>,
    pub added_bg: Option<Color>,
    pub removed_bg: Option<Color>,
    pub cursor: Option<Color>,
    pub warning: Option<Color>,
}

/// `"#rrggbb"`, `"#rgb"`, a color name (`red`, `lightblue`…), a 256-palette
/// index (`"208"`), or `"terminal"` for the terminal's own color.
pub fn parse_color(s: &str) -> Result<Color> {
    let t = s.trim();
    if ["terminal", "default", "reset", "none"].iter().any(|k| t.eq_ignore_ascii_case(k)) {
        return Ok(Color::Reset);
    }
    if let Some(h) = t.strip_prefix('#').filter(|h| h.len() == 3 && h.chars().all(|c| c.is_ascii_hexdigit())) {
        let d = |i: usize| u8::from_str_radix(&h[i..=i], 16).map(|v| v * 17).unwrap_or(0);
        return Ok(Color::Rgb(d(0), d(1), d(2)));
    }
    t.parse::<Color>().map_err(|_| {
        anyhow::anyhow!("bad color {s:?}: use \"#rrggbb\", a name like \"blue\", a number 0-255 or \"terminal\"")
    })
}

impl RawColors {
    /// Each field of `self`, else of `fallback`.
    fn merge(self, fallback: RawColors) -> Result<Colors> {
        let pick = |a: Option<String>, b: Option<String>, key: &str| -> Result<Option<Color>> {
            a.or(b).map(|v| parse_color(&v).with_context(|| format!("[colors] {key}"))).transpose()
        };
        Ok(Colors {
            background: pick(self.background, fallback.background, "background")?,
            foreground: pick(self.foreground, fallback.foreground, "foreground")?,
            dim: pick(self.dim, fallback.dim, "dim")?,
            accent: pick(self.accent, fallback.accent, "accent")?,
            added: pick(self.added, fallback.added, "added")?,
            removed: pick(self.removed, fallback.removed, "removed")?,
            added_bg: pick(self.added_bg, fallback.added_bg, "added_bg")?,
            removed_bg: pick(self.removed_bg, fallback.removed_bg, "removed_bg")?,
            cursor: pick(self.cursor, fallback.cursor, "cursor")?,
            warning: pick(self.warning, fallback.warning, "warning")?,
        })
    }
}

#[derive(Debug, Default)]
pub struct Config {
    pub theme: Option<String>,
    pub context: Option<u32>,
    /// Clicks and the wheel in the reviewer (on by default; off keeps the terminal's own selection).
    pub mouse: bool,
    /// Comment snippets, inserted with Tab in an empty comment.
    pub snippets: Vec<String>,
    pub icons: Icons,
    pub colors: Colors,
    /// Something the person should know about the settings in use.
    pub notice: Option<String>,
    pub web: Web,
    ignore: Option<GlobSet>,
    accept: Option<GlobSet>,
    /// Patterns as written, for messages.
    pub ignore_patterns: Vec<String>,
    pub accept_patterns: Vec<String>,
}

/// `~/.config/revu` (or `$XDG_CONFIG_HOME/revu`).
pub fn user_dir() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(base.join("revu"))
}

fn user_file() -> Option<PathBuf> {
    user_dir().map(|d| d.join("config.toml"))
}

fn read(path: &Path) -> Result<Option<Raw>> {
    match std::fs::read_to_string(path) {
        Ok(s) => Ok(Some(toml::from_str(&s).with_context(|| format!("reading {}", path.display()))?)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
    }
}

/// `.revu.toml` as committed in `rev` (a commit or tree), or `None` when it has none.
fn committed(root: &Path, rev: &str) -> Option<String> {
    let out = crate::diff::git(root).args(["show", &format!("{rev}:{FILE}")]).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Files that change what revu shows: never ignored nor accepted in advance, so an
/// edit to them is always in front of the reviewer.
const PROTECTED: &[&str] = &[FILE, ".gitattributes", "**/.gitattributes"];

fn protected(path: &str) -> bool {
    PROTECTED.iter().any(|p| Glob::new(p).is_ok_and(|g| g.compile_matcher().is_match(path)))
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
    /// Settings with the repository file read from the working tree.
    pub fn load(root: &Path) -> Result<Config> {
        Self::load_at(root, None)
    }

    /// Settings with the repository file as committed in `rev` (the base of the
    /// review), so changes under review cannot change what the review shows.
    /// `notice` says when the working tree holds edits to it that are not used yet.
    pub fn load_at(root: &Path, rev: Option<&str>) -> Result<Config> {
        let user = match user_file() {
            Some(p) => read(&p)?.unwrap_or_default(),
            None => Raw::default(),
        };
        let mut notice = None;
        let repo = match rev {
            None => read(&root.join(FILE))?.unwrap_or_default(),
            Some(rev) => {
                let text = committed(root, rev);
                let local = std::fs::read_to_string(root.join(FILE)).ok();
                if local.is_some() && local != text {
                    notice = Some(format!("{FILE} has uncommitted edits; revu uses them once they are committed"));
                }
                match text {
                    Some(t) => toml::from_str(&t).with_context(|| format!("reading {FILE} at {rev}"))?,
                    None => Raw::default(),
                }
            }
        };
        if repo.web.is_some() {
            notice = Some(format!("[web] in {FILE} is ignored: set it in ~/.config/revu/config.toml"));
        }
        let web = user.web.unwrap_or_default();
        let web = Web { host: web.host, port: web.port, allow_remote: web.allow_remote.unwrap_or(false) };
        let ignore: Vec<String> = user.ignore.into_iter().chain(repo.ignore).collect();
        let accept: Vec<String> = user.accept.into_iter().chain(repo.accept).collect();
        Ok(Config {
            theme: repo.theme.or(user.theme),
            context: repo.context.or(user.context),
            mouse: repo.mouse.or(user.mouse).unwrap_or(true),
            snippets: user.snippets.into_iter().chain(repo.snippets).collect(),
            icons: repo.icons.or(user.icons).unwrap_or_default(),
            colors: repo.colors.merge(user.colors)?,
            notice,
            web,
            ignore: globs(&ignore)?,
            accept: globs(&accept)?,
            ignore_patterns: ignore,
            accept_patterns: accept,
        })
    }

    pub fn ignored(&self, path: &str) -> bool {
        !protected(path) && self.ignore.as_ref().is_some_and(|g| g.is_match(path))
    }

    pub fn auto_accepted(&self, path: &str) -> bool {
        !protected(path) && self.accept.as_ref().is_some_and(|g| g.is_match(path))
    }
}
