//! Your own themes, interface colors and ASCII marks.

use ratatui::backend::TestBackend;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::style::Color;
use ratatui::Terminal;
use revu::app::App;
use revu::config::{parse_color, Config, Icons};
use revu::diff::parse;
use revu::highlight::Highlighter;
use revu::review::Review;
use revu::ui;
use std::fs;
use std::path::PathBuf;

const DIFF: &str =
    "diff --git a/x.rs b/x.rs\n--- a/x.rs\n+++ b/x.rs\n@@ -1,2 +1,2 @@\n fn main() {}\n-let a = 1;\n+let a = 2;\n";

fn tm_theme(bg: &str, fg: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>name</key><string>Mine</string>
<key>settings</key><array>
<dict><key>settings</key><dict>
<key>background</key><string>{bg}</string>
<key>foreground</key><string>{fg}</string>
</dict></dict>
<dict><key>scope</key><string>keyword</string><key>settings</key><dict>
<key>foreground</key><string>#FF00FF</string>
</dict></dict>
</array></dict></plist>
"#
    )
}

fn screen(app: &mut App) -> (String, ratatui::buffer::Buffer) {
    // These tests check exact RGB colours, which a terminal without COLORTERM would get as 256 colours.
    unsafe { std::env::set_var("REVU_COLORS", "truecolor") };
    let mut t = Terminal::new(TestBackend::new(80, 12)).unwrap();
    t.draw(|f| ui::render(f, app)).unwrap();
    let buf = t.backend().buffer().clone();
    let text = (0..12).map(|y| (0..80).map(|x| buf[(x, y)].symbol().to_string()).collect::<String>() + "\n").collect();
    (text, buf)
}

#[test]
fn tmtheme_files_in_the_themes_dir_are_loaded_and_cycled() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("mine.tmTheme"), tm_theme("#102030", "#E0E0E0")).unwrap();
    fs::write(dir.path().join("broken.tmTheme"), "not a plist").unwrap();
    fs::write(dir.path().join("notes.txt"), "ignored").unwrap();

    let mut hl = Highlighter::with_themes_dir("MINE", Some(dir.path())).unwrap();
    assert_eq!(hl.name(), "mine");
    let bg = hl.theme().settings.background.unwrap();
    assert_eq!((bg.r, bg.g, bg.b), (0x10, 0x20, 0x30));
    assert!(hl.set_theme("broken").is_err(), "a broken file is skipped");

    // `t` reaches your own theme after the bundled ones, then wraps around.
    hl.set_theme("Solarized (light)").unwrap();
    hl.cycle();
    assert_eq!(hl.name(), "mine");
    hl.cycle();
    assert_eq!(hl.name(), "OneHalfDark");
}

#[test]
fn a_theme_can_be_given_as_a_file_path() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("Ocean Deep.tmTheme");
    fs::write(&file, tm_theme("#001122", "#AABBCC")).unwrap();
    let hl = Highlighter::with_themes_dir(file.to_str().unwrap(), None).unwrap();
    assert_eq!(hl.name(), "Ocean Deep");

    let err = Highlighter::with_themes_dir("/nowhere/x.tmTheme", None).err().unwrap().to_string();
    assert!(err.contains("/nowhere/x.tmTheme"), "{err}");
    assert!(Highlighter::with_themes_dir("NoSuchTheme", None).is_err());
}

#[test]
fn colors_parse_hex_names_indexes_and_terminal() {
    assert_eq!(parse_color("#61afef").unwrap(), Color::Rgb(0x61, 0xaf, 0xef));
    assert_eq!(parse_color("#fa0").unwrap(), Color::Rgb(0xff, 0xaa, 0x00));
    assert_eq!(parse_color("blue").unwrap(), Color::Blue);
    assert_eq!(parse_color("208").unwrap(), Color::Indexed(208));
    assert_eq!(parse_color("terminal").unwrap(), Color::Reset);
    assert!(parse_color("#12345").is_err());
    assert!(parse_color("blurple").is_err());
}

#[test]
fn colors_and_icons_come_from_revu_toml() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join(".revu.toml"),
        "icons = \"ascii\"\n[colors]\nbackground = \"terminal\"\naccent = \"#ff8800\"\n",
    )
    .unwrap();
    let c = Config::load(dir.path()).unwrap();
    assert_eq!(c.icons, Icons::Ascii);
    assert_eq!(c.colors.background, Some(Color::Reset));
    assert_eq!(c.colors.accent, Some(Color::Rgb(0xff, 0x88, 0)));
    assert_eq!(c.colors.added, None);

    fs::write(dir.path().join(".revu.toml"), "[colors]\nadded = \"greenish\"\n").unwrap();
    let err = format!("{:#}", Config::load(dir.path()).err().unwrap());
    assert!(err.contains("[colors] added") && err.contains("greenish"), "{err}");
    fs::write(dir.path().join(".revu.toml"), "[colors]\naddded = \"#000\"\n").unwrap();
    assert!(Config::load(dir.path()).is_err(), "unknown keys are refused");
}

#[test]
fn ascii_icons_and_overridden_colors_are_drawn() {
    let hl = Highlighter::new("OneHalfDark").unwrap();
    let mut app = App::new(PathBuf::from("."), Review::new(parse(DIFF.as_bytes())), true, hl);
    let (out, _) = screen(&mut app);
    assert!(out.contains('○'), "{out}");

    app.icons = Icons::Ascii;
    app.colors.background = Some(Color::Reset);
    app.colors.accent = Some(Color::Rgb(255, 136, 0));
    app.handle_key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE));
    let (out, buf) = screen(&mut app);
    for g in ['✓', '✗', '○', '◐', '↪', '✎'] {
        assert!(!out.contains(g), "{g} drawn in ascii mode:\n{out}");
    }
    assert!(out.contains("+ ACCEPTED"), "{out}");
    // The title badge uses the accent; empty space keeps the terminal's background.
    let title = (0..80).find(|&x| buf[(x, 0)].symbol() == "r").unwrap();
    assert_eq!(buf[(title, 0)].bg, Color::Rgb(255, 136, 0));
    assert_eq!(buf[(79, 9)].bg, Color::Reset, "{out}");
}

#[test]
fn cycling_through_every_theme_never_crashes() {
    let mut hl = Highlighter::with_themes_dir("OneHalfDark", None).unwrap();
    let mut seen = Vec::new();
    for _ in 0..40 {
        hl.cycle();
        let _ = hl.theme();
        seen.push(hl.name().to_string());
        assert!(Highlighter::theme_names().contains(&hl.name().to_string()), "{} is a real theme", hl.name());
    }
    seen.sort();
    seen.dedup();
    assert!(seen.len() >= 10, "t cycles through the bundled themes: {seen:?}");
}

#[test]
fn rgb_maps_to_the_nearest_256_colour() {
    assert_eq!(ui::indexed(Color::Rgb(0, 0, 0)), Color::Indexed(16));
    assert_eq!(ui::indexed(Color::Rgb(255, 255, 255)), Color::Indexed(231));
    assert_eq!(ui::indexed(Color::Rgb(255, 0, 0)), Color::Indexed(196));
    assert_eq!(ui::indexed(Color::Rgb(40, 42, 44)), Color::Indexed(235), "greys use the grey ramp");
    assert_eq!(ui::indexed(Color::Blue), Color::Blue, "named colours are kept");
    let mut buf = ratatui::buffer::Buffer::empty(ratatui::layout::Rect::new(0, 0, 2, 1));
    buf[(0, 0)].set_fg(Color::Rgb(255, 0, 0)).set_bg(Color::Rgb(0, 0, 0));
    ui::to_256(&mut buf);
    assert_eq!((buf[(0, 0)].fg, buf[(0, 0)].bg), (Color::Indexed(196), Color::Indexed(16)));
}
