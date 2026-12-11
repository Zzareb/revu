//! Syntax highlighting of diff lines (syntect + bat's syntax/theme bundle).

use crate::diff::{FileDiff, LineKind};
use anyhow::{bail, Result};
use ratatui::style::Color;
use std::path::Path;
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
    "Visual Studio Dark+",
    "TwoDark",
    "OneHalfLight",
    "GitHub",
    "gruvbox-light",
    "Solarized (light)",
];

/// Themes that rely on terminal palette tricks and don't render as RGB.
const UNSUPPORTED: &[&str] = &["ansi", "base16", "base16-256"];

pub const MAX_LINE_CHARS: usize = 1000;

pub struct Highlighter {
    ss: SyntaxSet,
    themes: ThemeSet,
    name: String,
}

pub fn rgb(c: syntect::highlighting::Color) -> Color {
    Color::Rgb(c.r, c.g, c.b)
}

/// Text as displayed: tabs expanded, CR dropped, very long lines cut.
pub fn display_text(s: &str) -> String {
    s.trim_end_matches('\r').replace('\t', "    ").chars().take(MAX_LINE_CHARS).collect()
}

impl Highlighter {
    pub fn new(theme: &str) -> Result<Self> {
        let themes: ThemeSet = two_face::theme::extra().into();
        let mut h = Highlighter { ss: two_face::syntax::extra_newlines(), themes, name: String::new() };
        h.set_theme(theme)?;
        Ok(h)
    }

    pub fn theme_names() -> Vec<String> {
        let ts: ThemeSet = two_face::theme::extra().into();
        ts.themes.keys().filter(|k| !UNSUPPORTED.contains(&k.as_str())).cloned().collect()
    }

    pub fn set_theme(&mut self, name: &str) -> Result<()> {
        let found = self
            .themes
            .themes
            .keys()
            .find(|k| k.eq_ignore_ascii_case(name) && !UNSUPPORTED.contains(&k.as_str()));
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
        &self.themes.themes[&self.name]
    }

    pub fn cycle(&mut self) {
        let i = CYCLE.iter().position(|n| *n == self.name).map_or(0, |i| (i + 1) % CYCLE.len());
        self.name = CYCLE[i].to_string();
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
