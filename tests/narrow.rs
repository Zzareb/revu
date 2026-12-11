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
        for keys in ["", "s", "c", "?", "\t", "\t/x\n"] {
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
