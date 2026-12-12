//! The interactive reviewer, driven with key events and drawn to an in-memory terminal.

use ratatui::backend::TestBackend;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Terminal;
use revu::app::App;
use revu::diff::parse;
use revu::highlight::Highlighter;
use revu::review::Review;
use revu::ui;
use std::path::PathBuf;

fn app(diff: &str) -> App {
    let hl = Highlighter::new("OneHalfDark").unwrap();
    App::new(PathBuf::from("."), Review::new(parse(diff.as_bytes())), true, hl)
}

fn screen(app: &mut App, w: u16, h: u16) -> String {
    let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
    t.draw(|f| ui::render(f, app)).unwrap();
    let buf = t.backend().buffer().clone();
    (0..h).map(|y| (0..w).map(|x| buf[(x, y)].symbol().to_string()).collect::<String>() + "\n").collect()
}

fn key(app: &mut App, code: KeyCode) {
    app.handle_key(KeyEvent::new(code, KeyModifiers::NONE));
}

fn ctrl(app: &mut App, c: char) {
    app.handle_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL));
}

fn typed(app: &mut App, s: &str) {
    s.chars().for_each(|c| key(app, KeyCode::Char(c)));
}

const LONG: &str = "diff --git a/x.txt b/x.txt\n--- a/x.txt\n+++ b/x.txt\n@@ -1 +1 @@\n-short\n+start of a very long line that goes on and on well past the edge of a narrow terminal TAIL_MARKER\n";

#[test]
fn long_lines_wrap_instead_of_being_cut() {
    let mut a = app(LONG);
    let out = screen(&mut a, 70, 20);
    assert!(out.contains('↪'), "{out}");
    // Join the wrapped rows back together: the whole line is on screen.
    let joined: String = out.lines().filter_map(|l| l.split('│').nth(3)).collect::<String>().replace(['↪', ' '], "");
    assert!(joined.contains("narrowterminalTAIL_MARKER"), "{out}");
}

#[test]
fn comment_input_edits_at_the_caret() {
    let mut a = app(LONG);
    key(&mut a, KeyCode::Char('j'));
    key(&mut a, KeyCode::Char('c'));
    typed(&mut a, "helo world");
    for _ in 0.."lo world".len() {
        key(&mut a, KeyCode::Left);
    }
    typed(&mut a, "l");
    ctrl(&mut a, 'e');
    typed(&mut a, "!");
    key(&mut a, KeyCode::Home);
    key(&mut a, KeyCode::Delete);
    typed(&mut a, "H");
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.review.comments.values().next().unwrap(), "Hello world!");
}

#[test]
fn pasted_line_breaks_do_not_submit_the_comment() {
    let mut a = app(LONG);
    key(&mut a, KeyCode::Char('C'));
    a.paste("first line\nsecond line");
    typed(&mut a, " end");
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.review.note, "first line second line end");
}

#[test]
fn long_comments_wrap_on_screen() {
    let mut a = app(LONG);
    key(&mut a, KeyCode::Char('c'));
    a.paste("a comment long enough to need more than one row on a narrow screen END_OF_COMMENT");
    key(&mut a, KeyCode::Enter);
    let out = screen(&mut a, 60, 20);
    assert!(out.contains("END_OF_COMMENT"), "{out}");
}

const TWO: &str = "diff --git a/x.txt b/x.txt\n--- a/x.txt\n+++ b/x.txt\n@@ -1 +1 @@\n-a\n+A\n@@ -9 +9 @@\n-b\n+B\n";
const SECOND_ONLY: &str = "diff --git a/x.txt b/x.txt\n--- a/x.txt\n+++ b/x.txt\n@@ -9 +9 @@\n-b\n+B\n";

#[test]
fn a_draft_comes_back_on_the_same_hunks() {
    use revu::cli::hunk_ids;
    use revu::draft;
    use revu::review::Decision;

    let mut r = Review::new(parse(TWO.as_bytes()));
    r.decide(0, 0, Decision::Accept);
    r.decide(0, 1, Decision::Reject);
    r.comments.insert((0, 1, Some(1)), "why uppercase?".into());
    r.note = "overall".into();
    let d = draft::capture(&r, &hunk_ids(&r.files), "scope").unwrap();

    // Next time the first hunk is gone (e.g. staged): the second keeps its decision and comment.
    let files = parse(SECOND_ONLY.as_bytes());
    let ids = hunk_ids(&files);
    let mut r2 = Review::new(files);
    let got = draft::restore(&mut r2, &ids, &d);
    assert_eq!((got.decisions, got.comments, got.dropped), (1, 1, 1));
    assert_eq!(r2.decisions[0][0], Decision::Reject);
    assert_eq!(r2.comments[&(0, 0, Some(1))], "why uppercase?");
    assert_eq!(r2.note, "overall");

    assert!(draft::capture(&Review::new(parse(TWO.as_bytes())), &hunk_ids(&r.files), "s").is_none());
}

const TWO_CHANGES: &str =
    "diff --git a/x.txt b/x.txt\n--- a/x.txt\n+++ b/x.txt\n@@ -1,3 +1,3 @@\n-one\n+ONE\n two\n-three\n+THREE\n";

#[test]
fn selected_lines_are_decided_and_commented_on_their_own() {
    use revu::review::Decision;
    let mut a = app(TWO_CHANGES);
    key(&mut a, KeyCode::Char('j')); // -one
    key(&mut a, KeyCode::Char('v'));
    key(&mut a, KeyCode::Char('j')); // +ONE
    key(&mut a, KeyCode::Char('r'));
    assert_eq!(a.review.decisions[0][0], Decision::Mixed);
    assert_eq!(a.review.line_decisions(0, 0)[..2], [Decision::Reject, Decision::Reject]);
    let out = screen(&mut a, 90, 20);
    assert!(out.contains("BY LINE") && out.contains('✗'), "{out}");
    // A comment on lines 4 to 5 (-three, +THREE).
    key(&mut a, KeyCode::Char('j'));
    key(&mut a, KeyCode::Char('j'));
    key(&mut a, KeyCode::Char('v'));
    key(&mut a, KeyCode::Char('j'));
    key(&mut a, KeyCode::Char('c'));
    typed(&mut a, "both");
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.review.comments.get(&(0, 0, Some(4))).map(String::as_str), Some("both"));
    assert_eq!(a.review.ranges.get(&(0, 0, Some(4))), Some(&3));
    // Esc clears a selection instead of quitting.
    key(&mut a, KeyCode::Char('v'));
    assert!(a.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)).is_none());
    assert!(a.anchor.is_none());
}

const THREE_FILES: &str = "diff --git a/src/one.rs b/src/one.rs\n--- a/src/one.rs\n+++ b/src/one.rs\n@@ -1 +1 @@\n-alpha\n+ALPHA\ndiff --git a/src/two.rs b/src/two.rs\n--- a/src/two.rs\n+++ b/src/two.rs\n@@ -1 +1 @@\n-beta\n+needle here\ndiff --git a/docs/three.md b/docs/three.md\n--- a/docs/three.md\n+++ b/docs/three.md\n@@ -1 +1 @@\n-gamma\n+GAMMA\n";

#[test]
fn search_jumps_to_the_next_matching_line_across_files() {
    let mut a = app(THREE_FILES);
    key(&mut a, KeyCode::Char('/'));
    typed(&mut a, "NEEDLE");
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.file, 1);
    assert_eq!(a.current_row(), revu::app::Row::Line(0, 1));
    key(&mut a, KeyCode::Char('/'));
    key(&mut a, KeyCode::Enter); // repeat: wraps back to the same line
    assert_eq!((a.file, a.current_row()), (1, revu::app::Row::Line(0, 1)));
}

#[test]
fn the_file_list_can_be_filtered_and_decided_files_hidden() {
    let mut a = app(THREE_FILES);
    key(&mut a, KeyCode::Tab);
    key(&mut a, KeyCode::Char('/'));
    typed(&mut a, "src/");
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.visible_files(), vec![0, 1]);
    let out = screen(&mut a, 100, 15);
    assert!(out.contains("Files (2 of 3)") && !out.contains("three.md"), "{out}");
    key(&mut a, KeyCode::Char('/'));
    key(&mut a, KeyCode::Esc); // clears the filter
    assert_eq!(a.visible_files().len(), 3);
    key(&mut a, KeyCode::Char('a')); // accept src/one.rs, move on
    key(&mut a, KeyCode::Char('h'));
    // Listed by directory: docs/ before src/.
    assert_eq!(a.visible_files(), vec![2, 1]);
}

#[test]
fn the_file_list_is_a_tree_and_upper_case_decides_a_directory() {
    let mut a = app(THREE_FILES);
    let out = screen(&mut a, 100, 15);
    let list: Vec<&str> = out.lines().map(|l| l.split('│').nth(1).unwrap_or("").trim_end()).collect();
    let at = |s: &str| list.iter().position(|l| l.ends_with(s) || l.contains(&format!("{s} "))).unwrap_or(99);
    assert!(at("docs/") < at("three.md") && at("three.md") < at("src/"), "{out}");
    assert!(at("src/") < at("one.rs") && at("one.rs") < at("two.rs"), "{out}");
    assert!(!list.iter().any(|l| l.contains("src/one.rs")), "names are shown without their directory: {out}");
    // In the file list, A accepts every file of the current file's directory.
    key(&mut a, KeyCode::Tab);
    key(&mut a, KeyCode::Char('A'));
    assert_eq!(a.review.counts_for(0).2, 0);
    assert_eq!(a.review.counts_for(1).2, 0);
    assert_eq!(a.review.counts_for(2).2, 1, "docs/ is untouched");
}

#[test]
fn side_by_side_pairs_removed_and_added_lines() {
    let mut a = app(TWO_CHANGES);
    key(&mut a, KeyCode::Char('s'));
    let out = screen(&mut a, 100, 12);
    let row = out.lines().find(|l| l.contains("one")).unwrap();
    assert!(row.contains("one") && row.contains("ONE"), "{out}");
    // The cursor skips the added line drawn on its removed line's row.
    key(&mut a, KeyCode::Char('j'));
    assert_eq!(a.current_row(), revu::app::Row::Line(0, 0));
    key(&mut a, KeyCode::Char('j'));
    assert_eq!(a.current_row(), revu::app::Row::Line(0, 2));
}

#[test]
fn agent_notes_show_under_their_hunk_header() {
    let mut a = app(LONG);
    a.notes.insert((0, 0), "shortened on purpose: the API caps names".into());
    let out = screen(&mut a, 100, 12);
    assert!(out.contains("agent: shortened on purpose"), "{out}");
}

#[test]
fn the_changed_part_of_an_edited_line_stands_out() {
    use revu::highlight::changed_parts;
    let d = "diff --git a/x.rs b/x.rs\n--- a/x.rs\n+++ b/x.rs\n@@ -1,3 +1,3 @@\n-let timeout = 30;\n-fn a() {}\n+let timeout = 60;\n+struct Totally;\n same\n";
    let files = parse(d.as_bytes());
    let parts = changed_parts(&files[0].hunks[0]);
    assert_eq!(parts[0], Some((14, 15)));
    assert_eq!(parts[2], Some((14, 15)));
    assert_eq!(parts[1], None, "nothing in common: the whole line is the change");
    assert_eq!(parts[4], None);

    let mut a = app(d);
    let mut t = Terminal::new(TestBackend::new(100, 10)).unwrap();
    t.draw(|f| ui::render(f, &mut a)).unwrap();
    let buf = t.backend().buffer().clone();
    let row =
        (0..10).find(|&y| (0..100).map(|x| buf[(x, y)].symbol()).collect::<String>().contains("timeout = 60")).unwrap();
    let line: String = (0..100).map(|x| buf[(x, row)].symbol()).collect();
    let col = |s: &str| line[..line.find(s).unwrap()].chars().count() as u16;
    let six = col("60;");
    assert_ne!(buf[(six, row)].bg, buf[(col("timeout"), row)].bg, "{line}");
    assert_eq!(buf[(six + 1, row)].bg, buf[(col("timeout"), row)].bg);
}

#[test]
fn e_opens_the_line_under_the_cursor_in_the_editor() {
    use revu::app::Exit;
    let d = "diff --git a/x.rs b/x.rs\n--- a/x.rs\n+++ b/x.rs\n@@ -10,3 +10,3 @@\n a\n-b\n+c\n d\n";
    let mut a = app(d);
    let e = KeyEvent::new(KeyCode::Char('e'), KeyModifiers::NONE);
    assert_eq!(a.handle_key(e), Some(Exit::Edit("x.rs".into(), 10)), "on the hunk header");
    key(&mut a, KeyCode::Char('j'));
    key(&mut a, KeyCode::Char('j'));
    assert_eq!(a.handle_key(e), Some(Exit::Edit("x.rs".into(), 10)), "a removed line: the line before it");
    key(&mut a, KeyCode::Char('j'));
    assert_eq!(a.handle_key(e), Some(Exit::Edit("x.rs".into(), 11)));
}

const TWO_FILES: &str = "diff --git a/a.rs b/a.rs\n--- a/a.rs\n+++ b/a.rs\n@@ -1,3 +1,3 @@\n one\n-two\n+TWO\n three\n@@ -20,2 +20,2 @@\n x\n-y\n+Y\ndiff --git a/b.rs b/b.rs\n--- a/b.rs\n+++ b/b.rs\n@@ -1 +1 @@\n-old\n+new\n";

fn click(a: &mut App, kind: ratatui::crossterm::event::MouseEventKind, x: u16, y: u16) {
    a.mouse(ratatui::crossterm::event::MouseEvent { kind, column: x, row: y, modifiers: KeyModifiers::NONE });
}

#[test]
fn the_mouse_selects_files_and_lines_and_scrolls() {
    use ratatui::crossterm::event::{MouseButton, MouseEventKind};
    let mut a = app(TWO_FILES);
    let out = screen(&mut a, 100, 20);
    // Click the line showing "TWO".
    let y = out.lines().position(|l| l.contains("TWO")).unwrap() as u16;
    click(&mut a, MouseEventKind::Down(MouseButton::Left), 60, y);
    let row = a.current_row();
    assert!(matches!(row, revu::app::Row::Line(0, 2)), "{row:?}");
    // Click b.rs in the file list.
    let y = out.lines().position(|l| l.contains("b.rs")).unwrap() as u16;
    click(&mut a, MouseEventKind::Down(MouseButton::Left), 3, y);
    assert_eq!(a.file, 1);
    // The wheel over the list goes to the other file.
    screen(&mut a, 100, 20);
    click(&mut a, MouseEventKind::ScrollUp, 3, 5);
    assert_eq!(a.file, 0);
}

#[test]
fn hunks_count_as_seen_once_the_cursor_was_on_them() {
    let mut a = app(TWO_FILES);
    let out = screen(&mut a, 100, 20);
    assert!(out.contains("1/3 seen"), "{out}");
    key(&mut a, KeyCode::Char('n'));
    let out = screen(&mut a, 100, 20);
    assert!(out.contains("2/3 seen"), "{out}");
    assert!(a.file_seen(0) && !a.file_seen(1));
}

#[test]
fn tab_in_an_empty_comment_cycles_the_snippets() {
    let mut a = app(TWO_FILES);
    a.snippets = vec!["nit: ".into(), "needs a test".into()];
    key(&mut a, KeyCode::Char('j'));
    key(&mut a, KeyCode::Char('c'));
    key(&mut a, KeyCode::Tab);
    assert_eq!(a.input, "nit: ");
    key(&mut a, KeyCode::Tab);
    assert_eq!(a.input, "needs a test");
    key(&mut a, KeyCode::Char('!'));
    key(&mut a, KeyCode::Tab);
    assert_eq!(a.input, "needs a test!", "typed text is never replaced");
}

#[test]
fn plus_shows_more_of_the_file_around_a_hunk() {
    let dir = tempfile::tempdir().unwrap();
    let text: String =
        (1..=30).map(|i| if i == 15 { "CHANGED\n".to_string() } else { format!("line {i}\n") }).collect();
    std::fs::write(dir.path().join("f.txt"), text).unwrap();
    let d = "diff --git a/f.txt b/f.txt\n--- a/f.txt\n+++ b/f.txt\n@@ -14,3 +14,3 @@\n line 14\n-line 15\n+CHANGED\n line 16\n";
    let hl = Highlighter::new("OneHalfDark").unwrap();
    let mut a = App::new(dir.path().to_path_buf(), Review::new(parse(d.as_bytes())), true, hl);
    let out = screen(&mut a, 100, 30);
    assert!(!out.contains("line 12") && !out.contains("line 18"), "{out}");
    key(&mut a, KeyCode::Char('+'));
    let out = screen(&mut a, 100, 30);
    for n in [9, 13, 17, 21] {
        assert!(out.contains(&format!("line {n} ")), "line {n} missing:\n{out}");
    }
    assert!(!out.contains("line 8 ") && !out.contains("line 22"), "{out}");
    key(&mut a, KeyCode::Char('-'));
    let out = screen(&mut a, 100, 30);
    assert!(!out.contains("line 12"), "{out}");
}

#[test]
fn ctrl_a_accepts_the_rest_of_the_file_but_not_the_commented_hunk() {
    use revu::review::Decision;
    let d = "diff --git a/x.txt b/x.txt\n--- a/x.txt\n+++ b/x.txt\n@@ -1 +1 @@\n-a\n+A\n@@ -10 +10 @@\n-b\n+B\n@@ -20 +20 @@\n-c\n+C\n@@ -30 +30 @@\n-d\n+D\n";
    let mut a = app(d);
    // Reject the first hunk, then comment on the second.
    key(&mut a, KeyCode::Char('r'));
    key(&mut a, KeyCode::Char('c'));
    typed(&mut a, "rename this");
    key(&mut a, KeyCode::Enter);
    ctrl(&mut a, 'a');
    assert_eq!(a.review.decisions[0], vec![Decision::Reject, Decision::Pending, Decision::Accept, Decision::Accept]);
    // Nothing left: a second press changes nothing.
    ctrl(&mut a, 'r');
    assert_eq!(a.review.decisions[0], vec![Decision::Reject, Decision::Pending, Decision::Accept, Decision::Accept]);
}

const FOUR: &str = "diff --git a/x.txt b/x.txt\n--- a/x.txt\n+++ b/x.txt\n@@ -1 +1 @@\n-a\n+A\n@@ -10 +10 @@\n-b\n+B lock\n@@ -20 +20 @@\n-c\n+C\n@@ -30 +30 @@\n-d\n+D lock\ndiff --git a/y.txt b/y.txt\n--- a/y.txt\n+++ b/y.txt\n@@ -1 +1 @@\n-e\n+E\n";

fn alt(app: &mut App, code: KeyCode) {
    app.handle_key(KeyEvent::new(code, KeyModifiers::ALT));
}

#[test]
fn z_undoes_decisions_and_comments_one_step_at_a_time() {
    use revu::review::Decision::*;
    let mut a = app(FOUR);
    key(&mut a, KeyCode::Char('a'));
    key(&mut a, KeyCode::Char('c'));
    typed(&mut a, "why");
    key(&mut a, KeyCode::Enter);
    ctrl(&mut a, 'a');
    assert_eq!(a.review.decisions[0], vec![Accept, Pending, Accept, Accept]);
    key(&mut a, KeyCode::Char('z'));
    assert_eq!(a.review.decisions[0], vec![Accept, Pending, Pending, Pending]);
    assert_eq!(a.review.comments.len(), 1);
    key(&mut a, KeyCode::Char('z'));
    assert!(a.review.comments.is_empty());
    key(&mut a, KeyCode::Char('z'));
    assert_eq!(a.review.decisions[0], vec![Pending; 4]);
    key(&mut a, KeyCode::Char('z'));
    assert_eq!(a.message.as_deref(), Some("Nothing to undo."));
}

#[test]
fn alt_enter_saves_the_comment_and_rejects_the_hunk() {
    use revu::review::Decision::*;
    let mut a = app(FOUR);
    key(&mut a, KeyCode::Char('c'));
    typed(&mut a, "no");
    alt(&mut a, KeyCode::Enter);
    assert_eq!(a.review.decisions[0][0], Reject);
    assert_eq!(a.review.comments.values().next().unwrap(), "no");
    assert_eq!(a.current_hunk(), 1, "goes on to the next pending hunk");
}

#[test]
fn angle_brackets_jump_to_pending_hunks_and_braces_to_comments() {
    let mut a = app(FOUR);
    key(&mut a, KeyCode::Char('a'));
    key(&mut a, KeyCode::Char('a'));
    // Back at hunk 2; hunks 0 and 1 are decided.
    a.handle_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::NONE));
    typed(&mut a, "here");
    key(&mut a, KeyCode::Enter);
    key(&mut a, KeyCode::Char('>'));
    assert_eq!((a.file, a.current_hunk()), (0, 3));
    key(&mut a, KeyCode::Char('>'));
    assert_eq!((a.file, a.current_hunk()), (1, 0));
    key(&mut a, KeyCode::Char('>'));
    assert_eq!((a.file, a.current_hunk()), (0, 2), "wraps around, skipping decided hunks");
    key(&mut a, KeyCode::Char('<'));
    assert_eq!((a.file, a.current_hunk()), (1, 0));
    key(&mut a, KeyCode::Char('}'));
    assert_eq!((a.file, a.current_hunk()), (0, 2));
}

#[test]
fn ctrl_a_in_the_file_list_accepts_the_rest_of_every_listed_file() {
    use revu::review::Decision::*;
    let mut a = app(FOUR);
    key(&mut a, KeyCode::Char('c'));
    typed(&mut a, "keep");
    key(&mut a, KeyCode::Enter);
    key(&mut a, KeyCode::Tab);
    ctrl(&mut a, 'a');
    assert_eq!(a.review.decisions[0], vec![Pending, Accept, Accept, Accept]);
    assert_eq!(a.review.decisions[1], vec![Accept]);
}

#[test]
fn ctrl_r_in_a_search_rejects_every_matching_hunk() {
    use revu::review::Decision::*;
    let mut a = app(FOUR);
    key(&mut a, KeyCode::Char('/'));
    typed(&mut a, "LOCK");
    ctrl(&mut a, 'r');
    assert_eq!(a.review.decisions[0], vec![Pending, Reject, Pending, Reject]);
    assert_eq!(a.review.decisions[1], vec![Pending]);
}

#[test]
fn m_rejects_to_improve_asks_for_a_note_then_moves_on() {
    use revu::review::{Decision, FileStatus};
    let mut a = app(THREE_FILES);
    key(&mut a, KeyCode::Char('m'));
    assert_eq!(a.review.decisions[0][0], Decision::Improve);
    assert!(screen(&mut a, 90, 20).contains("what to improve in"));
    typed(&mut a, "tidy this");
    key(&mut a, KeyCode::Enter);
    assert_eq!(a.review.comments.get(&(0, 0, None)).map(String::as_str), Some("tidy this"));
    assert_ne!(a.file, 0, "saving the note goes on to the next pending hunk");
    // With a comment already there, m decides and moves on at once.
    let f = a.file;
    key(&mut a, KeyCode::Char('c'));
    typed(&mut a, "rename");
    key(&mut a, KeyCode::Enter);
    key(&mut a, KeyCode::Char('m'));
    assert_eq!(a.review.decisions[f][0], Decision::Improve);
    assert_eq!(a.review.file_status(f), FileStatus::Improve);
    // A selection is ignored: "improve" is for the whole hunk. Esc keeps it without a note.
    let mut b = app(TWO_CHANGES);
    key(&mut b, KeyCode::Char('j'));
    key(&mut b, KeyCode::Char('v'));
    key(&mut b, KeyCode::Char('m'));
    key(&mut b, KeyCode::Esc);
    assert_eq!(b.review.decisions[0][0], Decision::Improve);
    assert!(b.review.comments.is_empty());
    let out = screen(&mut b, 90, 20);
    assert!(out.contains("TO IMPROVE") && out.contains('↻'), "{out}");
    // z undoes it; M improves the whole file; the draft keeps it.
    key(&mut b, KeyCode::Char('z'));
    assert_eq!(b.review.decisions[0][0], Decision::Pending);
    key(&mut b, KeyCode::Char('M'));
    assert_eq!(b.review.decisions[0][0], Decision::Improve);
    let ids = revu::cli::hunk_ids(&b.review.files);
    let d = revu::draft::capture(&b.review, &ids, "s").unwrap();
    let mut r = Review::new(parse(TWO_CHANGES.as_bytes()));
    revu::draft::restore(&mut r, &ids, &d);
    assert_eq!(r.decisions[0][0], Decision::Improve);
}
