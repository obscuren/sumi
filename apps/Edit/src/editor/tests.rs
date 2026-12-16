use super::*;
const A: ViewId = ViewId(1);
const B: ViewId = ViewId(2);

#[test]
fn grapheme_motion_selection_and_mixed_endings() {
    let mut b = Buffer::new("e\u{301}👩‍💻🇯🇵\r\n短\nend".into());
    assert!(!b.select(A, 1, 1));
    assert!(!b.select(A, 2, 2));
    assert!(!b.select(A, 0, usize::MAX));
    b.navigate(A, Motion::Right, false);
    b.navigate(A, Motion::Right, true);
    assert_eq!(b.selected(A), "👩‍💻");
    b.navigate(A, Motion::Right, true);
    assert_eq!(b.position(A), (0, 3));
    b.navigate(A, Motion::Down, false);
    assert_eq!(b.position(A), (1, 1));
    b.navigate(A, Motion::Down, false);
    assert_eq!(b.position(A), (2, 3));
    b.navigate(A, Motion::Up, false);
    b.navigate(A, Motion::Home, false);
    b.navigate(A, Motion::Left, true);
    assert_eq!(b.selected(A), "\r\n");
    b.delete(A, true);
    assert_eq!(b.line_count(), 2);
    b.enter(A);
    assert_eq!(b.text(), "e\u{301}👩‍💻🇯🇵\r\n短\nend");
    b.navigate(A, Motion::Start, false);
    b.navigate(A, Motion::End, false);
    b.delete(A, true);
    assert_eq!(b.line(0), Some("e\u{301}👩‍💻"));
}

#[test]
fn joining_graphemes_keeps_carets_valid_and_undo_exact() {
    let mut b = Buffer::new("\u{301}x".into());
    b.scroll(B, 0, 4);
    b.insert(A, "a");
    assert_eq!(b.view(B).caret, 3);
    b.delete(B, true);
    assert_eq!(b.text(), "x");
    assert!(b.undo(A));
    assert!(b.undo(A));
    assert_eq!(b.text(), "\u{301}x");
    assert!(!b.dirty());
}

#[test]
fn find_wrap_replace_multiline_and_undo_branch() {
    let mut b = Buffer::new("犬\nx犬\nx".into());
    b.navigate(A, Motion::Finish, false);
    assert!(b.find(A, "犬\nx"));
    assert_eq!(b.selected(A), "犬\nx");
    assert_eq!(b.replace_all(A, "犬\nx", "猫"), Some(2));
    assert_eq!(b.text(), "猫猫");
    let save = b.revision();
    b.enter(A);
    b.mark_saved(save);
    assert!(b.dirty());
    b.undo(A);
    assert!(!b.dirty());
    b.undo(A);
    assert_eq!(b.selected(A), "犬\nx");
    assert_eq!(b.line(1), Some("x犬"));
    b.redo(A);
    assert!(!b.dirty());
    b.undo(A);
    b.insert(A, "新");
    assert!(b.dirty());
    assert!(!b.redo(A));
    b.select_all(A);
    b.delete(A, false);
    assert_eq!(b.line(0), Some(""));
    assert_eq!(b.line_count(), 1);
}

#[test]
fn reorder_switch_and_detach_leave_shared_dirty_state() {
    let mut tabs = Tabs::default();
    let mut b = Buffer::new("alpha\nbeta".into());
    tabs.open(4);
    tabs.open(8);
    tabs.open(4);
    b.scroll(A, 1, 3);
    b.select(A, 0, 5);
    b.select(B, 6, 10);
    b.insert(B, "二");
    assert!(tabs.reorder(&4, 1));
    assert_eq!(tabs.keys(), &[8, 4]);
    assert_eq!(tabs.active(), Some(&4));
    assert_eq!(b.view(A).first_line, 1);
    assert_eq!(b.selected(A), "alpha");
    assert!(tabs.detach(&4));
    assert_eq!(tabs.active(), Some(&8));
    b.detach(A);
    assert!(b.dirty());
    b.undo(B);
    assert_eq!(b.selected(B), "beta");
}

#[test]
fn visible_ranges_on_large_file_and_small_undo() {
    let mut b = Buffer::new("一二三\n".repeat(300_000));
    let offset = b.offset(200_000, 1).unwrap();
    b.select(A, offset, offset);
    b.insert(A, "!\n");
    assert_eq!(b.line_count(), 300_002);
    assert_eq!(b.line(200_001), Some("二三"));
    assert_eq!(b.line(300_001), Some(""));
    assert_eq!(b.undo_bytes, 2);
    b.undo(A);
    assert_eq!(b.position(A), (200_000, 1));
    assert_eq!(b.line(299_999), Some("一二三"));
}

#[test]
fn highlights_code_without_lexing_comment_or_string_contents() {
    use syntax::{Kind::*, Language::*, State, spans};
    let mut s = State::default();
    let line = "let 犬 = \"//\"; /* /* hi */";
    let parts = spans(line, Rust, &mut s);
    assert_eq!(
        parts
            .into_iter()
            .map(|(r, k)| (&line[r], k))
            .collect::<Vec<_>>(),
        [
            ("let", Keyword),
            ("\"//\"", String),
            ("/* /* hi */", Comment)
        ]
    );
    assert_eq!(
        spans("終 */ 42", Rust, &mut s),
        [(0..6, Comment), (7..9, Number)]
    );
    assert_eq!(spans("#include", C, &mut s), [(0..8, Directive)]);
    assert!(spans("if //", Plain, &mut s).is_empty());
}

#[test]
fn replace_all_exceeding_the_editor_limit_is_atomic() {
    let input = "a".repeat(8193);
    let mut b = Buffer::new(input.clone());
    assert_eq!(b.replace_all(A, "a", &"b".repeat(1024)), None);
    assert_eq!(b.text(), input);
    assert!(!b.dirty());
}
