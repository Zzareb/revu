//! Rendering.

use crate::app::{App, Focus, Mode, Row, HELP};
use crate::diff::{DiffLine, FileKind, Hunk, LineKind};
use crate::highlight::{rgb, Spans};
use crate::review::{Decision, FileStatus};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, List, ListItem, ListState, Paragraph};
use ratatui::Frame;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// Marks drawn in the reviewer; `icons = "ascii"` swaps them for fonts without these glyphs.
struct Icons {
    ok: &'static str,
    no: &'static str,
    todo: &'static str,
    mixed: &'static str,
    /// Rejected to improve: kept in place for the agent to revise.
    fix: &'static str,
    wrap: &'static str,
    note: &'static str,
}

const UNICODE: Icons = Icons { ok: "✓", no: "✗", todo: "○", mixed: "◐", fix: "↻", wrap: "↪", note: "✎" };
const ASCII: Icons = Icons { ok: "+", no: "x", todo: "-", mixed: "~", fix: "!", wrap: ">", note: "*" };

#[derive(Clone, Copy)]
struct Palette {
    /// Background painted behind everything (`Color::Reset` keeps the terminal's).
    bg: Color,
    /// Solid background color, for text drawn on colored badges.
    ink: Color,
    fg: Color,
    dim: Color,
    accent: Color,
    add_bg: Color,
    del_bg: Color,
    add_fg: Color,
    del_fg: Color,
    cursor_bg: Color,
    warn: Color,
    icons: &'static Icons,
}

impl Palette {
    /// `c` when it is an RGB color, else the solid background, so it can be blended.
    fn solid(&self, c: Color) -> Color {
        if matches!(c, Color::Rgb(..)) {
            c
        } else {
            self.ink
        }
    }
}

fn channels(c: Color) -> (f32, f32, f32) {
    match c {
        Color::Rgb(r, g, b) => (r as f32, g as f32, b as f32),
        _ => (30.0, 30.0, 30.0),
    }
}

/// Blend `a` towards `b` by `t` (0..1).
fn mix(a: Color, b: Color, t: f32) -> Color {
    let (ar, ag, ab) = channels(a);
    let (br, bg, bb) = channels(b);
    let m = |x: f32, y: f32| (x + (y - x) * t).round() as u8;
    Color::Rgb(m(ar, br), m(ag, bg), m(ab, bb))
}

fn palette(app: &App) -> Palette {
    let s = &app.hl.theme().settings;
    let c = &app.colors;
    let solid = |o: Option<Color>| o.filter(|c| matches!(c, Color::Rgb(..)));
    let theme_bg = s.background.map(rgb).unwrap_or(Color::Rgb(30, 32, 38));
    // Blends need RGB: with a non-RGB background ("terminal", a palette color) keep the theme's for them.
    let base = solid(c.background).unwrap_or(theme_bg);
    let fg = c.foreground.unwrap_or_else(|| s.foreground.map(rgb).unwrap_or(Color::Rgb(220, 220, 220)));
    let (r, g, b) = channels(base);
    let light = (0.299 * r + 0.587 * g + 0.114 * b) / 255.0 > 0.5;
    let (add, del, accent, warn) = if light {
        (Color::Rgb(26, 127, 55), Color::Rgb(207, 34, 46), Color::Rgb(9, 105, 218), Color::Rgb(154, 103, 0))
    } else {
        (Color::Rgb(87, 200, 120), Color::Rgb(240, 98, 98), Color::Rgb(97, 175, 239), Color::Rgb(229, 192, 123))
    };
    let add = c.added.unwrap_or(add);
    let del = c.removed.unwrap_or(del);
    let accent = c.accent.unwrap_or(accent);
    let blend = |a: Color, t: f32| if matches!(a, Color::Rgb(..)) { mix(base, a, t) } else { base };
    Palette {
        bg: c.background.unwrap_or(base),
        ink: base,
        fg,
        dim: c.dim.unwrap_or_else(|| if matches!(fg, Color::Rgb(..)) { mix(fg, base, 0.5) } else { Color::DarkGray }),
        accent,
        add_bg: c.added_bg.unwrap_or_else(|| blend(add, 0.16)),
        del_bg: c.removed_bg.unwrap_or_else(|| blend(del, 0.16)),
        add_fg: add,
        del_fg: del,
        cursor_bg: c.cursor.unwrap_or_else(|| blend(accent, 0.28)),
        warn: c.warning.unwrap_or(warn),
        icons: if app.icons == crate::config::Icons::Ascii { &ASCII } else { &UNICODE },
    }
}

/// Cut `s` to at most `max` display columns.
fn fit(s: &str, max: usize) -> (String, usize) {
    let mut out = String::new();
    let mut w = 0;
    for c in s.chars() {
        let cw = c.width().unwrap_or(0);
        if w + cw > max {
            break;
        }
        out.push(c);
        w += cw;
    }
    (out, w)
}

/// Keep the end of a path, which is the informative part.
fn fit_left(s: &str, max: usize) -> String {
    if s.width() <= max {
        return s.to_string();
    }
    let rev: String = s.chars().rev().collect();
    let (tail, _) = fit(&rev, max.saturating_sub(1));
    format!("…{}", tail.chars().rev().collect::<String>())
}

fn pad(spans: &mut Vec<Span<'static>>, used: usize, width: usize, bg: Color) {
    if used < width {
        spans.push(Span::styled(" ".repeat(width - used), Style::new().bg(bg)));
    }
}

pub fn render(f: &mut Frame, app: &mut App) {
    render_app(f, app);
    if !truecolor() {
        to_256(f.buffer_mut());
    }
}

/// Whether the terminal shows 24-bit colour. `REVU_COLORS=256|truecolor` overrides the guess,
/// which trusts `COLORTERM` (Terminal.app on macOS doesn't set it and garbles RGB colours).
pub fn truecolor() -> bool {
    static TC: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *TC.get_or_init(|| {
        let var = |k| std::env::var(k).unwrap_or_default().to_ascii_lowercase();
        match var("REVU_COLORS").as_str() {
            "256" => false,
            "truecolor" | "24bit" => true,
            _ => matches!(var("COLORTERM").as_str(), "truecolor" | "24bit"),
        }
    })
}

/// Swaps every RGB colour in the frame for its nearest xterm-256 colour.
pub fn to_256(buf: &mut ratatui::buffer::Buffer) {
    for cell in buf.content.iter_mut() {
        cell.fg = indexed(cell.fg);
        cell.bg = indexed(cell.bg);
    }
}

/// Nearest xterm-256 colour (6x6x6 cube or grey ramp) to an RGB colour; other colours unchanged.
pub fn indexed(c: Color) -> Color {
    let Color::Rgb(r, g, b) = c else { return c };
    const LEVELS: [i32; 6] = [0, 95, 135, 175, 215, 255];
    let near = |v: u8| (0..6).min_by_key(|&i| (LEVELS[i] - v as i32).abs()).unwrap_or(0);
    let (ri, gi, bi) = (near(r), near(g), near(b));
    let dist = |(x, y, z): (i32, i32, i32)| (x - r as i32).pow(2) + (y - g as i32).pow(2) + (z - b as i32).pow(2);
    let cube = dist((LEVELS[ri], LEVELS[gi], LEVELS[bi]));
    let avg = (r as i32 + g as i32 + b as i32) / 3;
    let gi_ = ((avg - 8 + 5) / 10).clamp(0, 23);
    let grey = 8 + 10 * gi_;
    if dist((grey, grey, grey)) < cube {
        Color::Indexed(232 + gi_ as u8)
    } else {
        Color::Indexed(16 + 36 * ri as u8 + 6 * gi as u8 + bi as u8)
    }
}

fn render_app(f: &mut Frame, app: &mut App) {
    let pal = palette(app);
    let area = f.area();
    app.hits = Default::default();
    // The hunk under the cursor counts as seen.
    let here = (app.file, app.current_hunk());
    app.seen.insert(here);
    f.render_widget(Block::new().style(Style::new().bg(pal.bg).fg(pal.fg)), area);
    let [top, main, bottom] =
        Layout::vertical([Constraint::Length(1), Constraint::Min(3), Constraint::Length(1)]).areas(area);
    // Narrow terminals show the file list or the diff, whichever has the focus.
    let list_w = match (area.width < 60, app.focus == Focus::Files) {
        (false, _) => (area.width / 4).clamp(22, 42),
        (true, true) => area.width,
        (true, false) => 0,
    };
    let [left, right] = Layout::horizontal([Constraint::Length(list_w), Constraint::Min(0)]).areas(main);

    top_bar(f, app, pal, top);
    if left.width > 0 {
        file_list(f, app, pal, left);
    }
    if right.width > 0 {
        diff_view(f, app, pal, right);
    }
    bottom_bar(f, app, pal, bottom);
    if app.mode == Mode::Help {
        help(f, app, pal, area);
    }
    if app.mode == Mode::Replies {
        replies(f, app, pal, area);
    }
}

fn top_bar(f: &mut Frame, app: &App, pal: Palette, area: Rect) {
    let (a, r, p) = app.review.counts();
    let total = a + r + p;
    let repo = app.root.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let mut spans = vec![
        Span::styled(" revu ", Style::new().fg(pal.ink).bg(pal.accent).add_modifier(Modifier::BOLD)),
        Span::styled(format!(" {repo} "), Style::new().fg(pal.fg).add_modifier(Modifier::BOLD)),
    ];
    if let Some(b) = &app.review.base {
        spans.push(Span::styled(
            format!(" {} vs {} ", b.branch, b.name),
            Style::new().fg(pal.ink).bg(pal.warn).add_modifier(Modifier::BOLD),
        ));
        spans.push(Span::raw(" "));
    }
    if !app.can_apply {
        spans.push(Span::styled(" review-only ", Style::new().fg(pal.ink).bg(pal.warn)));
        spans.push(Span::raw(" "));
    }
    if app.stale {
        spans.push(Span::styled(" changed on disk · L reload ", Style::new().fg(pal.ink).bg(pal.del_fg)));
        spans.push(Span::raw(" "));
    }
    spans.extend([
        Span::styled(format!(" {} {a} ", pal.icons.ok), Style::new().fg(pal.add_fg)),
        Span::styled(format!(" {} {r} ", pal.icons.no), Style::new().fg(pal.del_fg)),
        Span::styled(format!(" {} {p} ", pal.icons.todo), Style::new().fg(pal.dim)),
        Span::styled(format!("  {}/{} reviewed", a + r, total), Style::new().fg(pal.dim)),
        Span::styled(format!(" · {}/{} seen", app.seen_counts().0, app.seen_counts().1), Style::new().fg(pal.dim)),
    ]);
    f.render_widget(Paragraph::new(Line::from(spans)), area);
    let theme = Span::styled(format!("{}  F1 help ", app.hl.name()), Style::new().fg(pal.dim));
    f.render_widget(Paragraph::new(Line::from(theme)).right_aligned(), area);
}

/// One file of the file list; in a tree, only its name, indented under its directory.
fn file_entry(app: &App, pal: Palette, i: usize, inner_w: usize, tree: bool) -> ListItem<'static> {
    let file = &app.review.files[i];
    let (icon, color) = match app.review.file_status(i) {
        FileStatus::Accepted => (pal.icons.ok, pal.add_fg),
        FileStatus::Rejected => (pal.icons.no, pal.del_fg),
        FileStatus::Improve => (pal.icons.fix, pal.warn),
        FileStatus::Mixed => (pal.icons.mixed, pal.warn),
        FileStatus::Pending => (pal.icons.todo, pal.dim),
    };
    let counts = if file.kind == FileKind::Binary || file.hunks[0].synthetic {
        format!(" {}", file.label())
    } else {
        format!(" +{} -{}", file.adds, file.dels)
    };
    let avail = inner_w.saturating_sub(2 + counts.width());
    let shown = if tree && !crate::app::dir_of(&file.path).is_empty() {
        format!("  {}", &file.path[crate::app::dir_of(&file.path).len()..])
    } else {
        file.path.clone()
    };
    let name = fit_left(&shown, avail);
    let gap = " ".repeat(avail.saturating_sub(name.width()));
    let new_marker = if file.kind == FileKind::Untracked { pal.add_fg } else { pal.fg };
    ListItem::new(Line::from(vec![
        Span::styled(format!("{icon} "), Style::new().fg(color)),
        // Files not looked at in full yet stand out, like unread mail.
        Span::styled(
            name,
            if app.file_seen(i) {
                Style::new().fg(new_marker)
            } else {
                Style::new().fg(new_marker).add_modifier(Modifier::BOLD)
            },
        ),
        Span::raw(gap),
        Span::styled(counts, Style::new().fg(pal.dim)),
    ]))
}

fn file_list(f: &mut Frame, app: &mut App, pal: Palette, area: Rect) {
    let inner_w = area.width.saturating_sub(2) as usize;
    let visible = app.visible_files();
    // A tree when files are in several directories: a heading per directory, then its files by name.
    let tree = visible
        .iter()
        .map(|&i| crate::app::dir_of(&app.review.files[i].path))
        .collect::<std::collections::BTreeSet<_>>()
        .len()
        > 1;
    let mut entries: Vec<Option<usize>> = Vec::new();
    for &i in &visible {
        let dir = crate::app::dir_of(&app.review.files[i].path);
        let prev = entries.iter().rev().find_map(|e| *e).map(|p| crate::app::dir_of(&app.review.files[p].path));
        if tree && !dir.is_empty() && prev != Some(dir) {
            entries.push(None);
        }
        entries.push(Some(i));
    }
    let dir_names: Vec<String> = entries
        .iter()
        .enumerate()
        .filter(|(_, e)| e.is_none())
        .map(|(k, _)| crate::app::dir_of(&app.review.files[entries[k + 1].unwrap()].path).to_string())
        .collect();
    let mut headings = dir_names.into_iter();
    let items: Vec<ListItem> = entries
        .iter()
        .map(|e| match e {
            None => {
                let d = headings.next().unwrap_or_default();
                ListItem::new(Line::from(Span::styled(
                    fit_left(&d, inner_w),
                    Style::new().fg(pal.dim).add_modifier(Modifier::BOLD),
                )))
            }
            Some(i) => file_entry(app, pal, *i, inner_w, tree),
        })
        .collect();
    let focused = app.focus == Focus::Files;
    let total = app.review.files.len();
    let mut title = if visible.len() < total {
        format!(" Files ({} of {total}) ", visible.len())
    } else {
        format!(" Files ({total}) ")
    };
    if !app.filter.is_empty() {
        title.push_str(&format!("/{} ", app.filter));
    }
    let block =
        Block::bordered().title(title).border_style(Style::new().fg(if focused { pal.accent } else { pal.dim }));
    let list =
        List::new(items).block(block).highlight_style(Style::new().bg(pal.cursor_bg).add_modifier(Modifier::BOLD));
    let mut state = ListState::default().with_selected(entries.iter().position(|&f| f == Some(app.file)));
    f.render_stateful_widget(list, area, &mut state);
    app.hits.list = area;
    app.hits.list_offset = state.offset();
    app.hits.list_files = entries;
}

fn badge(pal: Palette, d: Decision) -> Span<'static> {
    match d {
        Decision::Pending => {
            Span::styled(format!(" {} PENDING ", pal.icons.todo), Style::new().fg(pal.ink).bg(pal.dim))
        }
        Decision::Accept => Span::styled(
            format!(" {} ACCEPTED ", pal.icons.ok),
            Style::new().fg(pal.ink).bg(pal.add_fg).add_modifier(Modifier::BOLD),
        ),
        Decision::Reject => Span::styled(
            format!(" {} REJECTED ", pal.icons.no),
            Style::new().fg(pal.ink).bg(pal.del_fg).add_modifier(Modifier::BOLD),
        ),
        Decision::Improve => Span::styled(
            format!(" {} TO IMPROVE ", pal.icons.fix),
            Style::new().fg(pal.ink).bg(pal.warn).add_modifier(Modifier::BOLD),
        ),
        Decision::Mixed => Span::styled(
            format!(" {} BY LINE ", pal.icons.mixed),
            Style::new().fg(pal.ink).bg(pal.warn).add_modifier(Modifier::BOLD),
        ),
    }
}

fn header_line(
    pal: Palette,
    h: &Hunk,
    idx: usize,
    total: usize,
    d: Decision,
    cursor: bool,
    width: usize,
) -> Line<'static> {
    let bg = if cursor { pal.cursor_bg } else { mix(pal.ink, pal.accent, 0.08) };
    let b = badge(pal, d);
    let mut used = b.content.width();
    let mut spans = vec![b];
    let count = format!(" {}/{} ", idx + 1, total);
    used += count.width();
    spans.push(Span::styled(count, Style::new().fg(pal.dim).bg(bg)));
    let color = if h.synthetic { pal.warn } else { pal.accent };
    let (text, w) = fit(&h.header, width.saturating_sub(used));
    used += w;
    spans.push(Span::styled(text, Style::new().fg(color).bg(bg)));
    pad(&mut spans, used, width, bg);
    Line::from(spans)
}

/// One diff line, wrapped to `width`: long lines continue on extra rows under
/// an empty gutter instead of being cut off.
#[allow(clippy::too_many_arguments)]
fn code_line(
    pal: Palette,
    dl: &DiffLine,
    spans: &Spans,
    part: Option<(usize, usize)>,
    d: Decision,
    by_line: bool,
    cursor: bool,
    selected: bool,
    width: usize,
) -> Vec<Line<'static>> {
    let (marker, base_bg, mfg) = match dl.kind {
        LineKind::Add => ("+", pal.add_bg, pal.add_fg),
        LineKind::Del => ("-", pal.del_bg, pal.del_fg),
        LineKind::Context => (" ", pal.bg, pal.dim),
        LineKind::NoNewline => ("\\", pal.bg, pal.dim),
    };
    let bg = if cursor {
        mix(pal.solid(base_bg), pal.cursor_bg, 0.7)
    } else if selected {
        mix(pal.solid(base_bg), pal.cursor_bg, 0.45)
    } else {
        base_bg
    };
    let num = |n: Option<u32>| n.map(|n| n.to_string()).unwrap_or_default();
    // In a hunk decided line by line, each changed line shows its own decision.
    let mark = match (by_line, dl.kind, d) {
        (true, LineKind::Add | LineKind::Del, Decision::Accept) => pal.icons.ok,
        (true, LineKind::Add | LineKind::Del, Decision::Reject) => pal.icons.no,
        (true, LineKind::Add | LineKind::Del, _) => pal.icons.todo,
        _ => " ",
    };
    let gutter = format!("{:>5} {:>5}{mark}", num(dl.old_no), num(dl.new_no));
    let gstyle = if cursor {
        Style::new().fg(pal.ink).bg(pal.accent).add_modifier(Modifier::BOLD)
    } else {
        Style::new().fg(pal.dim).bg(pal.bg)
    };
    let lead = gutter.width() + 2;
    // Leave room for text after the gutter, or wrapping never makes progress (the overflow is clipped).
    let width = width.max(lead + 8);
    let mut lines = Vec::new();
    let mut out = vec![
        Span::styled(gutter.clone(), gstyle),
        Span::styled(format!("{marker} "), Style::new().fg(mfg).bg(bg).add_modifier(Modifier::BOLD)),
    ];
    let mut used = lead;
    let room = width.saturating_sub(lead).max(1);
    // The changed part of an edited line gets a stronger background.
    let strong = mix(pal.solid(bg), mfg, 0.22);
    for (color, text, changed) in crate::highlight::split_spans(spans, part) {
        let text = &text;
        // Rejected changes fade out so the remaining diff stands out.
        let fg = if d == Decision::Reject { mix(color, pal.solid(bg), 0.55) } else { color };
        let mut st = Style::new().fg(fg).bg(if changed && d != Decision::Reject { strong } else { bg });
        if dl.kind == LineKind::NoNewline {
            st = st.fg(pal.dim).add_modifier(Modifier::ITALIC);
        }
        let mut rest: &str = text;
        while !rest.is_empty() {
            if used >= width {
                pad(&mut out, used, width, bg);
                lines.push(Line::from(std::mem::take(&mut out)));
                out.push(Span::styled(" ".repeat(gutter.width()), Style::new().bg(pal.bg)));
                out.push(Span::styled(format!("{} ", pal.icons.wrap), Style::new().fg(pal.dim).bg(bg)));
                used = lead;
            }
            let (t, w) = fit(rest, width.saturating_sub(used).min(room));
            if t.is_empty() {
                // A character wider than the room left: move it to the next row.
                used = width;
                continue;
            }
            rest = &rest[t.len()..];
            used += w;
            out.push(Span::styled(t, st));
        }
    }
    pad(&mut out, used, width, bg);
    lines.push(Line::from(out));
    lines
}

type Side<'a> = Option<(&'a DiffLine, &'a Spans, Option<(usize, usize)>, Decision)>;

/// One row of the side-by-side view: the old line on the left, the new one on
/// the right. Long lines are cut, not wrapped.
fn split_line(
    pal: Palette,
    left: Side,
    right: Side,
    by_line: bool,
    cursor: bool,
    selected: bool,
    width: usize,
) -> Line<'static> {
    let half = width / 2;
    let mut out = Vec::new();
    for (i, side) in [left, right].into_iter().enumerate() {
        let w = if i == 0 { half } else { width - half };
        let mut used = 0;
        match side {
            None => {
                let bg = mix(pal.ink, pal.solid(pal.fg), 0.03);
                pad(&mut out, 0, w, bg);
                continue;
            }
            Some((dl, spans, part, d)) => {
                let base_bg = match dl.kind {
                    LineKind::Add => pal.add_bg,
                    LineKind::Del => pal.del_bg,
                    _ => pal.bg,
                };
                let bg = if cursor {
                    mix(pal.solid(base_bg), pal.cursor_bg, 0.7)
                } else if selected {
                    mix(pal.solid(base_bg), pal.cursor_bg, 0.45)
                } else {
                    base_bg
                };
                let n = if i == 0 { dl.old_no } else { dl.new_no };
                let mark = match (by_line, dl.kind, d) {
                    (true, LineKind::Add | LineKind::Del, Decision::Accept) => pal.icons.ok,
                    (true, LineKind::Add | LineKind::Del, Decision::Reject) => pal.icons.no,
                    (true, LineKind::Add | LineKind::Del, _) => pal.icons.todo,
                    _ => " ",
                };
                let gutter = format!("{:>5}{mark}", n.map(|n| n.to_string()).unwrap_or_default());
                let gstyle = if cursor {
                    Style::new().fg(pal.ink).bg(pal.accent).add_modifier(Modifier::BOLD)
                } else {
                    Style::new().fg(pal.dim).bg(pal.bg)
                };
                used += gutter.width() + 1;
                out.push(Span::styled(gutter, gstyle));
                out.push(Span::styled(" ", Style::new().bg(bg)));
                let mfg = if dl.kind == LineKind::Add { pal.add_fg } else { pal.del_fg };
                let strong = mix(pal.solid(bg), mfg, 0.22);
                for (color, text, changed) in crate::highlight::split_spans(spans, part) {
                    let fg = if d == Decision::Reject { mix(color, pal.solid(bg), 0.55) } else { color };
                    let (t, tw) = fit(&text, w.saturating_sub(used));
                    if t.is_empty() {
                        break;
                    }
                    used += tw;
                    let pbg = if changed && d != Decision::Reject { strong } else { bg };
                    out.push(Span::styled(t, Style::new().fg(fg).bg(pbg)));
                }
                pad(&mut out, used, w, bg);
            }
        }
    }
    Line::from(out)
}

/// A line of the file around a hunk, shown with `+` (not part of the change).
fn extra_line(pal: Palette, old: u32, new: u32, text: &str, width: usize) -> Line<'static> {
    let gutter = format!("{old:>5} {new:>5}   ");
    let (t, _) = fit(text, width.saturating_sub(gutter.width()));
    Line::from(vec![
        Span::styled(gutter, Style::new().fg(pal.dim).bg(pal.bg)),
        Span::styled(t, Style::new().fg(pal.dim).add_modifier(Modifier::ITALIC)),
    ])
}

fn comment_lines(pal: Palette, text: &str, width: usize) -> Vec<Line<'static>> {
    note_lines(&format!("            {} ", pal.icons.note), pal.warn, text, width)
}

/// The agent's note on a hunk (`revu annotate`), under its header.
fn agent_note_lines(pal: Palette, text: &str, width: usize) -> Vec<Line<'static>> {
    note_lines("      agent: ", pal.accent, text, width)
}

/// `text` wrapped to `width`, after `prefix` on the first line.
fn note_lines(prefix: &str, color: Color, text: &str, width: usize) -> Vec<Line<'static>> {
    let room = width.saturating_sub(prefix.width()).max(1);
    let mut lines = Vec::new();
    let mut rest = text;
    let mut first = true;
    while first || !rest.is_empty() {
        let (t, _) = fit(rest, room);
        let t = if t.is_empty() && !rest.is_empty() { rest.chars().next().unwrap().to_string() } else { t };
        rest = &rest[t.len()..];
        let lead = if first { prefix.to_string() } else { " ".repeat(prefix.width()) };
        lines.push(Line::from(vec![
            Span::styled(lead, Style::new().fg(color)),
            Span::styled(t, Style::new().fg(color).add_modifier(Modifier::ITALIC)),
        ]));
        first = false;
    }
    lines
}

fn diff_view(f: &mut Frame, app: &mut App, pal: Palette, area: Rect) {
    let fi = app.file;
    let rows = app.rows(fi);
    app.cursor = app.cursor.min(rows.len() - 1);

    let file = &app.review.files[fi];
    let title = Line::from(vec![
        Span::raw(" "),
        Span::styled(file.path.clone(), Style::new().fg(pal.fg).add_modifier(Modifier::BOLD)),
        Span::styled(format!("  {} ", file.label()), Style::new().fg(pal.dim)),
    ]);
    let border = if app.focus == Focus::Diff { pal.accent } else { pal.dim };
    let block = Block::bordered().title(title).border_style(Style::new().fg(border));
    let inner = block.inner(area);
    f.render_widget(block, area);
    let width = inner.width as usize;
    let height = (inner.height as usize).max(1);

    let spans = app.spans(fi);
    let selection = app.selection();
    let file = &app.review.files[fi];
    let total = file.hunks.len();
    let parts: Vec<Vec<Option<(usize, usize)>>> = file.hunks.iter().map(crate::highlight::changed_parts).collect();
    let extra: Vec<(Vec<crate::app::ExtraLine>, Vec<crate::app::ExtraLine>)> =
        (0..file.hunks.len()).map(|h| app.extra_context(fi, h)).collect();
    let file = &app.review.files[fi];
    let mut lines: Vec<Line> = Vec::new();
    // The row each drawn line belongs to, for mouse clicks.
    let mut line_rows: Vec<usize> = Vec::new();
    let (mut cur_start, mut cur_end) = (0, 0);
    for (ri, row) in rows.iter().enumerate() {
        let is_cursor = ri == app.cursor;
        let (h, li) = match *row {
            Row::Header(h) => (h, None),
            Row::Line(h, l) => (h, Some(l)),
        };
        let d = app.review.decisions[fi][h];
        let by_line = d == Decision::Mixed;
        if li.is_none() && h > 0 {
            lines.push(Line::default());
        }
        if is_cursor {
            cur_start = lines.len();
        }
        match li {
            None => {
                lines.push(header_line(pal, &file.hunks[h], h, total, d, is_cursor, width));
                if let Some(n) = app.notes.get(&(fi, h)) {
                    lines.extend(agent_note_lines(pal, n, width));
                }
                lines.extend(extra[h].0.iter().map(|(o, n, t)| extra_line(pal, *o, *n, t, width)));
            }
            Some(l) if app.split => {
                let hunk = &file.hunks[h];
                let partner = crate::diff::split_partner(hunk, l);
                if partner.is_some_and(|p| p < l) {
                    // Drawn on its removed line's row.
                } else {
                    let lds = app.review.line_decisions(fi, h);
                    let selected = selection.is_some_and(|(_, sh, from, to)| sh == h && (from..=to).contains(&l));
                    let side = |i: usize| (&hunk.lines[i], &spans[h][i], parts[h][i], if by_line { lds[i] } else { d });
                    let (left, right) = match hunk.lines[l].kind {
                        LineKind::Add => (None, Some(side(l))),
                        LineKind::Del => (Some(side(l)), partner.map(side)),
                        _ => (Some(side(l)), Some(side(l))),
                    };
                    lines.push(split_line(pal, left, right, by_line, is_cursor, selected, width));
                }
            }
            Some(l) => {
                let ld = if by_line { app.review.line_decisions(fi, h)[l] } else { d };
                let selected = selection.is_some_and(|(_, sh, from, to)| sh == h && (from..=to).contains(&l));
                lines.extend(code_line(
                    pal,
                    &file.hunks[h].lines[l],
                    &spans[h][l],
                    parts[h][l],
                    ld,
                    by_line,
                    is_cursor,
                    selected,
                    width,
                ))
            }
        }
        if let Some(c) = app.review.comments.get(&(fi, h, li)) {
            let label = app.review.ranges.get(&(fi, h, li)).map(|start| {
                let first = &file.hunks[h].lines[*start];
                format!("[from {}] ", crate::feedback::line_label(first))
            });
            lines.extend(comment_lines(pal, &format!("{}{c}", label.unwrap_or_default()), width));
        }
        if is_cursor {
            cur_end = lines.len() - 1;
        }
        if let Row::Line(h, l) = *row {
            if l + 1 == file.hunks[h].lines.len() {
                lines.extend(extra[h].1.iter().map(|(o, n, t)| extra_line(pal, *o, *n, t, width)));
            }
        }
        line_rows.resize(lines.len(), ri);
    }

    // Keep the cursor (and its comment) on screen, with a little context.
    let margin = 2.min(height / 4);
    if cur_start < app.scroll + margin {
        app.scroll = cur_start.saturating_sub(margin);
    }
    if cur_end + margin >= app.scroll + height {
        app.scroll = (cur_end + margin + 1).saturating_sub(height);
    }
    app.scroll = app.scroll.min(lines.len().saturating_sub(height.min(lines.len())));
    app.view_height = height;

    let end = (app.scroll + height).min(lines.len());
    let visible = lines[app.scroll..end].to_vec();
    f.render_widget(Paragraph::new(visible), inner);
    app.hits.diff = inner;
    app.hits.diff_rows = line_rows[app.scroll..end].to_vec();
}

fn key_hints(pal: Palette, keys: &[(&str, &str)]) -> Vec<Span<'static>> {
    let mut v = vec![Span::raw(" ")];
    for (k, desc) in keys {
        v.push(Span::styled(k.to_string(), Style::new().fg(pal.accent).add_modifier(Modifier::BOLD)));
        v.push(Span::styled(format!(" {desc}  "), Style::new().fg(pal.dim)));
    }
    v
}

fn bottom_bar(f: &mut Frame, app: &App, pal: Palette, area: Rect) {
    let line = match &app.mode {
        Mode::Normal => match &app.message {
            Some(m) => Line::from(Span::styled(format!(" {m}"), Style::new().fg(pal.warn))),
            None if app.focus == Focus::Files => Line::from(key_hints(
                pal,
                &[
                    ("j/k", "pick file"),
                    ("a", "accept file"),
                    ("r", "reject file"),
                    ("m", "improve file"),
                    ("u", "undo"),
                    ("Enter/Tab", "back to diff"),
                    ("w", "write"),
                    ("q", "quit"),
                ],
            )),
            None => Line::from(key_hints(
                pal,
                &[
                    ("a", "accept"),
                    ("r", "reject"),
                    ("m", "improve"),
                    ("u", "undo"),
                    ("v", "select lines"),
                    ("c", "comment"),
                    ("/", "search"),
                    ("s", "split"),
                    ("n/N", "hunk"),
                    ("J/K", "file"),
                    ("Tab", "file list"),
                    ("t", "theme"),
                    ("w", "write"),
                    ("q", "quit"),
                ],
            )),
        },
        Mode::Comment(_) | Mode::Note | Mode::Search | Mode::Filter => {
            let (icon, target, hint) = match &app.mode {
                Mode::Comment(k) if app.review.decisions[k.0][k.1] == Decision::Improve => (
                    pal.icons.fix,
                    format!("what to improve in {}", app.comment_target_label(*k)),
                    "  Enter save · Esc cancel",
                ),
                Mode::Comment(k) => (pal.icons.note, app.comment_target_label(*k), "  Enter save · Esc cancel"),
                Mode::Search => ("/", "search lines".to_string(), "  Enter find · Esc cancel"),
                Mode::Filter => ("/", "filter files".to_string(), "  Enter apply · Esc clear"),
                _ => (pal.icons.note, "overall note".to_string(), "  Enter save · Esc cancel"),
            };
            let prefix = format!(" {icon} {target} › ");
            let room = (area.width as usize).saturating_sub(prefix.width() + hint.width() + 1);
            // Keep the caret visible: the text before it fills from the right, the rest after.
            let (before, after) = app.input.split_at(app.caret);
            let shown_before = fit_left(before, room.saturating_sub(after.width().min(room / 2) + 1));
            let (shown_after, _) = fit(after, room.saturating_sub(shown_before.width() + 1));
            let caret_style = Style::new().fg(pal.ink).bg(pal.accent);
            let mut after_chars = shown_after.chars();
            let (at, rest) = match after_chars.next() {
                Some(c) => (c.to_string(), after_chars.collect::<String>()),
                None => (" ".to_string(), String::new()),
            };
            Line::from(vec![
                Span::styled(prefix, Style::new().fg(pal.warn).add_modifier(Modifier::BOLD)),
                Span::styled(shown_before, Style::new().fg(pal.fg)),
                Span::styled(at, caret_style),
                Span::styled(rest, Style::new().fg(pal.fg)),
                Span::styled(hint, Style::new().fg(pal.dim)),
            ])
        }
        Mode::ConfirmWrite => Line::from(vec![
            Span::styled(format!(" {} ", app.write_summary()), Style::new().fg(pal.fg).add_modifier(Modifier::BOLD)),
            Span::styled("[y/N]", Style::new().fg(pal.accent)),
        ]),
        Mode::ConfirmQuit => Line::from(vec![
            Span::styled(
                " Quit without writing? Your draft is kept for next time. ",
                Style::new().fg(pal.del_fg).add_modifier(Modifier::BOLD),
            ),
            Span::styled("[y/N]", Style::new().fg(pal.accent)),
        ]),
        Mode::Help => Line::from(Span::styled(" j k scroll · any other key closes", Style::new().fg(pal.dim))),
        Mode::Replies => Line::from(Span::styled(" press any key to close", Style::new().fg(pal.dim))),
    };
    f.render_widget(Paragraph::new(line).style(Style::new().bg(mix(pal.ink, pal.solid(pal.fg), 0.06))), area);
}

fn replies(f: &mut Frame, app: &App, pal: Palette, area: Rect) {
    let Some((id, items)) = &app.replies else { return };
    let w = 90.min(area.width.saturating_sub(4));
    let room = (w as usize).saturating_sub(8);
    let mut lines = vec![Line::default()];
    for (i, (title, reply)) in items.iter().enumerate() {
        let (t, _) = fit(&format!("{}. {title}", i + 1), room + 4);
        lines.push(Line::from(Span::styled(format!("  {t}"), Style::new().fg(pal.fg).add_modifier(Modifier::BOLD))));
        let (text, color) = match reply {
            Some(r) => (r.as_str(), pal.add_fg),
            None => ("no reply", pal.dim),
        };
        let mut rest = text;
        while !rest.is_empty() {
            let (t, _) = fit(rest, room);
            let t = if t.is_empty() { rest.chars().next().unwrap().to_string() } else { t };
            rest = &rest[t.len()..];
            lines.push(Line::from(Span::styled(format!("      {t}"), Style::new().fg(color))));
        }
        lines.push(Line::default());
    }
    let h = (lines.len() as u16 + 2).min(area.height.saturating_sub(2));
    let rect = Rect::new(area.x + (area.width - w) / 2, area.y + (area.height.saturating_sub(h)) / 2, w, h);
    let block = Block::bordered()
        .title(format!(" Agent replies to review {id} "))
        .border_style(Style::new().fg(pal.accent))
        .style(Style::new().bg(mix(pal.ink, pal.solid(pal.fg), 0.05)));
    f.render_widget(Clear, rect);
    f.render_widget(Paragraph::new(lines).block(block), rect);
}

/// Shown at the end of the key help; the same line as in LICENSE (a test keeps them equal).
pub const COPYRIGHT: &str = "Copyright (c) 2026 Zzareb and revu contributors";

/// The key help (F1 / ?): sections in two columns when the terminal is wide enough, else one column that scrolls.
fn help(f: &mut Frame, app: &App, pal: Palette, area: Rect) {
    const KEY_W: usize = 15;
    const COL_W: usize = 58;
    let section = |title: &str, keys: &[(&str, &str)]| -> Vec<Vec<Span<'static>>> {
        let mut rows = vec![vec![Span::styled(
            format!("  {title}"),
            Style::new().fg(pal.fg).add_modifier(Modifier::BOLD | Modifier::UNDERLINED),
        )]];
        for (k, d) in keys {
            rows.push(vec![
                Span::styled(format!("  {k:<KEY_W$}"), Style::new().fg(pal.accent).add_modifier(Modifier::BOLD)),
                Span::styled(d.to_string(), Style::new().fg(pal.fg)),
            ]);
        }
        rows.push(Vec::new());
        rows
    };
    let all: Vec<Vec<Vec<Span>>> = HELP.iter().map(|(t, k)| section(t, k)).collect();
    let one: usize = all.iter().map(Vec::len).sum();
    let two_cols = area.width as usize >= 2 * COL_W + 6 && (area.height as usize) < one + 5;
    let mut rows: Vec<Line> = if two_cols {
        // Fill the left column with whole sections up to about half, the rest goes right.
        let mut split = 0;
        let mut left_n = 0;
        while split < all.len() && left_n + all[split].len() <= one.div_ceil(2) + 2 {
            left_n += all[split].len();
            split += 1;
        }
        let left: Vec<_> = all[..split].concat();
        let right: Vec<_> = all[split..].concat();
        (0..left.len().max(right.len()))
            .map(|i| {
                let mut spans = left.get(i).cloned().unwrap_or_default();
                let used: usize = spans.iter().map(|s| s.content.chars().count()).sum();
                spans.push(Span::raw(" ".repeat(COL_W.saturating_sub(used))));
                spans.extend(right.get(i).cloned().unwrap_or_default());
                Line::from(spans)
            })
            .collect()
    } else {
        all.concat().into_iter().map(Line::from).collect()
    };
    let dim = Style::new().fg(pal.dim);
    rows.push(Line::from(Span::styled(format!("  revu {} · MIT License", env!("CARGO_PKG_VERSION")), dim)));
    rows.push(Line::from(Span::styled(format!("  {COPYRIGHT}"), dim)));
    let w = if two_cols { 2 * COL_W as u16 + 2 } else { COL_W as u16 + 2 }.min(area.width.saturating_sub(2));
    let h = (rows.len() as u16 + 3).min(area.height.saturating_sub(2));
    let visible = h.saturating_sub(3) as usize;
    let scroll = app.help_scroll.min(rows.len().saturating_sub(visible));
    let more = rows.len() > visible;
    let rect = Rect::new(area.x + (area.width - w) / 2, area.y + (area.height.saturating_sub(h)) / 2, w, h);
    let lines: Vec<Line> = std::iter::once(Line::default()).chain(rows.into_iter().skip(scroll)).collect();
    let mut block = Block::bordered()
        .title(" revu keys ")
        .border_style(Style::new().fg(pal.accent))
        .style(Style::new().bg(mix(pal.ink, pal.solid(pal.fg), 0.05)));
    if more {
        block = block.title_bottom(Line::from(" j k scroll ").right_aligned());
    }
    f.render_widget(Clear, rect);
    f.render_widget(Paragraph::new(lines).block(block), rect);
}
