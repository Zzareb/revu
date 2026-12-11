//! The reviewer draws on any terminal size without hanging.

use ratatui::backend::TestBackend;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Terminal;
use revu::{app::App, diff::parse, highlight::Highlighter, review::Review, ui};
use std::path::PathBuf;

const DIFF: &str = "diff --git a/x.rs b/x.rs\n--- a/x.rs\n+++ b/x.rs\n@@ -1,2 +1,2 @@\n fn main() {}\n-let a = 1;\n+let a = 2; // a line long enough to wrap on a narrow terminal\n";

#[test]
fn tiny_terminals_draw_without_hanging() {
    for (w, h) in [(1u16, 1u16), (5, 2), (12, 4), (20, 10), (30, 6), (59, 10), (60, 3), (200, 2)] {
        for keys in ["", "s", "c", "?", "?jjjjjjjjjjjjjjjjjjjjjjjjjjjjjjjjjjjjjjjjjjjjjjjjj", "\t", "\t/x\n"] {
            let hl = Highlighter::new("OneHalfDark").unwrap();
            let mut a = App::new(PathBuf::from("."), Review::new(parse(DIFF.as_bytes())), true, hl);
            a.handle_key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE));
            for c in keys.chars() {
                let k = match c {
                    '\n' => KeyCode::Enter,
                    '\t' => KeyCode::Tab,
                    c => KeyCode::Char(c),
                };
                a.handle_key(KeyEvent::new(k, KeyModifiers::NONE));
            }
            let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
            t.draw(|f| ui::render(f, &mut a)).unwrap();
        }
    }
}

#[test]
fn a_narrow_terminal_shows_the_focused_pane() {
    let hl = Highlighter::new("OneHalfDark").unwrap();
    let mut a = App::new(PathBuf::from("."), Review::new(parse(DIFF.as_bytes())), true, hl);
    let mut t = Terminal::new(TestBackend::new(40, 8)).unwrap();
    let text = |t: &Terminal<TestBackend>| {
        let b = t.backend().buffer();
        (0..8).map(|y| (0..40).map(|x| b[(x, y)].symbol().to_string()).collect::<String>()).collect::<String>()
    };
    t.draw(|f| ui::render(f, &mut a)).unwrap();
    assert!(text(&t).contains("let a = 2"), "{}", text(&t));
    a.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
    t.draw(|f| ui::render(f, &mut a)).unwrap();
    assert!(!text(&t).contains("let a = 2") && text(&t).contains("x.rs"), "{}", text(&t));
}

#[test]
fn f1_shows_every_key_and_scrolls_on_short_terminals() {
    let screen = |t: &Terminal<TestBackend>| {
        let b = t.backend().buffer();
        let (w, h) = (b.area.width, b.area.height);
        (0..h).map(|y| (0..w).map(|x| b[(x, y)].symbol().to_string()).collect::<String>() + "\n").collect::<String>()
    };
    let key = |a: &mut App, k| {
        a.handle_key(KeyEvent::new(k, KeyModifiers::NONE));
    };
    // Tall enough: one column, every section, no scrolling.
    let hl = Highlighter::new("OneHalfDark").unwrap();
    let mut a = App::new(PathBuf::from("."), Review::new(parse(DIFF.as_bytes())), true, hl);
    key(&mut a, KeyCode::F(1));
    let mut t = Terminal::new(TestBackend::new(80, 60)).unwrap();
    t.draw(|f| ui::render(f, &mut a)).unwrap();
    let s = screen(&t);
    for want in [
        "revu keys",
        "Move",
        "Decide",
        "Comment",
        "View",
        "Files",
        "next snippet",
        "this help",
        "MIT License",
        ui::COPYRIGHT,
    ] {
        assert!(s.contains(want), "{want} missing:\n{s}");
    }
    // Wide but short: two columns, still everything.
    let mut t = Terminal::new(TestBackend::new(140, 34)).unwrap();
    t.draw(|f| ui::render(f, &mut a)).unwrap();
    let s = screen(&t);
    assert!(s.contains("Move") && s.contains("this help") && s.contains(ui::COPYRIGHT), "{s}");
    // Narrow and short: scrolls with j, closes on any other key.
    let mut t = Terminal::new(TestBackend::new(70, 20)).unwrap();
    t.draw(|f| ui::render(f, &mut a)).unwrap();
    assert!(screen(&t).contains("j k scroll") && !screen(&t).contains("this help"));
    for _ in 0..60 {
        key(&mut a, KeyCode::Char('j'));
    }
    t.draw(|f| ui::render(f, &mut a)).unwrap();
    assert!(screen(&t).contains(ui::COPYRIGHT), "{}", screen(&t));
    key(&mut a, KeyCode::Char('q'));
    t.draw(|f| ui::render(f, &mut a)).unwrap();
    assert!(!screen(&t).contains("revu keys"), "{}", screen(&t));
    assert!(screen(&t).contains("F1 help"));
}

#[test]
fn the_help_shows_the_copyright_of_the_license() {
    assert!(include_str!("../LICENSE").lines().any(|l| l == ui::COPYRIGHT));
}
