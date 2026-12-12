//! Syntax highlighting of diff lines (syntect + bat's syntax/theme bundle).

use crate::diff::{FileDiff, LineKind};
use anyhow::{bail, Result};
use ratatui::style::Color;
use std::path::{Path, PathBuf};
use syntect::easy::HighlightLines;
use syntect::highlighting::{Theme, ThemeSet};
use syntect::parsing::{SyntaxReference, SyntaxSet};

pub type Spans = Vec<(Color, String)>;

/// Themes offered with `t`, in order. Any other bundled theme works with `--theme`.
const CYCLE: &[&str] = &[
    "OneHalfDark",
    "Dracula",
    "Nord",
    "gruvbox-dark",
    "Monokai Extended",
    "Solarized (dark)",
    "Catppuccin Mocha",
    "TwoDark",
    "OneHalfLight",
    "GitHub",
    "gruvbox-light",
    "Catppuccin Latte",
    "Solarized (light)",
];

/// Themes that rely on terminal palette tricks and don't render as RGB.
const UNSUPPORTED: &[&str] = &["ansi", "base16", "base16-256"];

pub const MAX_LINE_CHARS: usize = 1000;

pub struct Highlighter {
    ss: SyntaxSet,
    themes: ThemeSet,
    name: String,
    /// Themes loaded from `.tmTheme` files, in the order `t` cycles them.
    custom: Vec<String>,
}

/// Where your own `.tmTheme` files go: `~/.config/revu/themes`.
pub fn themes_dir() -> Option<PathBuf> {
    crate::config::user_dir().map(|d| d.join("themes"))
}

fn is_tmtheme(p: &Path) -> bool {
    p.extension().is_some_and(|e| e.eq_ignore_ascii_case("tmTheme"))
}

pub fn rgb(c: syntect::highlighting::Color) -> Color {
    Color::Rgb(c.r, c.g, c.b)
}

/// Text as displayed: tabs expanded, CR dropped, very long lines cut.
pub fn display_text(s: &str) -> String {
    s.trim_end_matches('\r').replace('\t', "    ").chars().take(MAX_LINE_CHARS).collect()
}

impl Highlighter {
    /// Bundled themes plus the `.tmTheme` files in [`themes_dir`]; `theme` is a name or a file path.
    pub fn new(theme: &str) -> Result<Self> {
        Self::with_themes_dir(theme, themes_dir().as_deref())
    }

    pub fn with_themes_dir(theme: &str, dir: Option<&Path>) -> Result<Self> {
        let themes: ThemeSet = two_face::theme::extra().into();
        let mut h =
            Highlighter { ss: two_face::syntax::extra_newlines(), themes, name: String::new(), custom: Vec::new() };
        if let Some(dir) = dir {
            h.load_dir(dir);
        }
        h.set_theme(theme)?;
        Ok(h)
    }

    /// Loads every `.tmTheme` in `dir`, named after the file. Broken files are skipped
    /// (`revu --list-themes` reports them).
    fn load_dir(&mut self, dir: &Path) -> Vec<String> {
        let mut errors = Vec::new();
        let Ok(entries) = std::fs::read_dir(dir) else { return errors };
        let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).filter(|p| is_tmtheme(p)).collect();
        paths.sort();
        for p in paths {
            if let Err(e) = self.load_file(&p) {
                errors.push(format!("{}: {e:#}", p.display()));
            }
        }
        errors
    }

    /// Adds the theme in `path` under its file name, and returns that name.
    fn load_file(&mut self, path: &Path) -> Result<String> {
        let theme = ThemeSet::get_theme(path).map_err(|e| anyhow::anyhow!("not a valid .tmTheme: {e}"))?;
        let name = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        self.themes.themes.insert(name.clone(), theme);
        if !self.custom.contains(&name) {
            self.custom.push(name.clone());
        }
        Ok(name)
    }

    /// Every usable theme, your own (marked) after the bundled ones, then any file that failed to load.
    pub fn theme_names() -> Vec<String> {
        let mut h = Highlighter::with_themes_dir("OneHalfDark", None).expect("bundled theme");
        let errors = themes_dir().map(|d| h.load_dir(&d)).unwrap_or_default();
        let mut out: Vec<String> = h
            .themes
            .themes
            .keys()
            .filter(|k| !UNSUPPORTED.contains(&k.as_str()) && !h.custom.contains(k))
            .cloned()
            .collect();
        out.extend(h.custom.iter().map(|n| format!("{n} (custom)")));
        out.extend(errors.into_iter().map(|e| format!("! skipped {e}")));
        out
    }

    /// Switches to a theme by name (any case), or loads a `.tmTheme` file given by path.
    pub fn set_theme(&mut self, name: &str) -> Result<()> {
        if is_tmtheme(Path::new(name)) || name.contains('/') {
            let path = match (name.strip_prefix("~/"), std::env::var_os("HOME")) {
                (Some(rest), Some(home)) => PathBuf::from(home).join(rest),
                _ => PathBuf::from(name),
            };
            let n = self.load_file(&path).map_err(|e| anyhow::anyhow!("theme file {name}: {e:#}"))?;
            self.name = n;
            return Ok(());
        }
        let found =
            self.themes.themes.keys().find(|k| k.eq_ignore_ascii_case(name) && !UNSUPPORTED.contains(&k.as_str()));
        match found {
            Some(k) => self.name = k.clone(),
            None => bail!("unknown theme {name:?}; run `revu --list-themes`"),
        }
        Ok(())
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn theme(&self) -> &Theme {
        // A missing name (never expected) falls back instead of crashing the TUI.
        self.themes.themes.get(&self.name).or_else(|| self.themes.themes.values().next()).expect("bundled themes")
    }

    /// Next theme for `t`: the usual bundled ones, then your own.
    pub fn cycle(&mut self) {
        let all: Vec<&str> = CYCLE
            .iter()
            .copied()
            .chain(self.custom.iter().map(String::as_str))
            .filter(|n| self.themes.themes.contains_key(*n))
            .collect();
        let i = all.iter().position(|n| *n == self.name).map_or(0, |i| (i + 1) % all.len());
        self.name = all[i].to_string();
    }

    fn syntax_for(&self, path: &str) -> &SyntaxReference {
        let p = Path::new(path);
        p.extension()
            .and_then(|e| self.ss.find_syntax_by_extension(&e.to_string_lossy()))
            .or_else(|| p.file_name().and_then(|n| self.ss.find_syntax_by_extension(&n.to_string_lossy())))
            .unwrap_or_else(|| self.ss.find_syntax_plain_text())
    }

    /// Highlighted spans for every line of every hunk of `f`.
    /// Old and new sides keep separate parser state so multi-line constructs work.
    pub fn file(&self, f: &FileDiff) -> Vec<Vec<Spans>> {
        let syntax = self.syntax_for(&f.path);
        let theme = self.theme();
        let fg = theme.settings.foreground.map(rgb).unwrap_or(Color::Reset);
        f.hunks
            .iter()
            .map(|h| {
                let mut old = HighlightLines::new(syntax, theme);
                let mut new = HighlightLines::new(syntax, theme);
                h.lines
                    .iter()
                    .map(|l| {
                        let text = display_text(&l.text);
                        let line = format!("{text}\n");
                        let res = match l.kind {
                            LineKind::Add => new.highlight_line(&line, &self.ss),
                            LineKind::Del => old.highlight_line(&line, &self.ss),
                            LineKind::Context => {
                                let _ = old.highlight_line(&line, &self.ss);
                                new.highlight_line(&line, &self.ss)
                            }
                            LineKind::NoNewline => return vec![(fg, text)],
                        };
                        match res {
                            Ok(v) => v
                                .into_iter()
                                .map(|(st, t)| (rgb(st.foreground), t.trim_end_matches('\n').to_string()))
                                .filter(|(_, t)| !t.is_empty())
                                .collect(),
                            Err(_) => vec![(fg, text)],
                        }
                    })
                    .collect()
            })
            .collect()
    }
}

/// For each line of `h`, the part (char range of its displayed text) that differs
/// from its counterpart: in a run of removed lines followed by added lines, the
/// n-th removed line pairs with the n-th added one. `None` for unpaired lines and
/// for pairs with nothing in common, where the whole line is the change.
pub fn changed_parts(h: &crate::diff::Hunk) -> Vec<Option<(usize, usize)>> {
    let mut out = vec![None; h.lines.len()];
    let mut i = 0;
    while i < h.lines.len() {
        let dels = h.lines[i..].iter().take_while(|l| l.kind == LineKind::Del).count();
        let adds = h.lines[i + dels..].iter().take_while(|l| l.kind == LineKind::Add).count();
        if dels == 0 || adds == 0 {
            i += dels.max(1);
            continue;
        }
        for k in 0..dels.min(adds) {
            let a: Vec<char> = display_text(&h.lines[i + k].text).chars().collect();
            let b: Vec<char> = display_text(&h.lines[i + dels + k].text).chars().collect();
            let pre = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
            let max_suf = a.len().min(b.len()) - pre;
            let suf = a.iter().rev().zip(b.iter().rev()).take(max_suf).take_while(|(x, y)| x == y).count();
            // Only worth marking when the lines share a real part.
            if pre + suf >= 3 {
                out[i + k] = Some((pre, a.len() - suf));
                out[i + dels + k] = Some((pre, b.len() - suf));
            }
        }
        i += dels + adds;
    }
    out
}

/// `spans` cut where `part` starts and ends, each piece flagged when inside it.
pub fn split_spans(spans: &Spans, part: Option<(usize, usize)>) -> Vec<(Color, String, bool)> {
    let Some((from, to)) = part else {
        return spans.iter().map(|(c, t)| (*c, t.clone(), false)).collect();
    };
    let mut out: Vec<(Color, String, bool)> = Vec::new();
    let mut pos = 0;
    for (c, t) in spans {
        for ch in t.chars() {
            let inside = (from..to).contains(&pos);
            match out.last_mut() {
                Some((lc, lt, li)) if *lc == *c && *li == inside => lt.push(ch),
                _ => out.push((*c, ch.to_string(), inside)),
            }
            pos += 1;
        }
    }
    out
}
