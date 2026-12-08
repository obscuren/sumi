//! Host tests of the drawing rule (plan 7c Review Focus 2).

use super::*;

fn range(row: usize, left: usize, right: usize) -> CellRange {
    CellRange { row, left, right }
}

/// Review Focus 2: a draw waits for `Shown`; what changes meanwhile is only collected, and
/// merged; after `Shown` it is drawn, once.
#[test]
fn damage_waits_for_shown() {
    let mut s = Screen::new(10);
    assert_eq!(s.take(), Some(Draw::Whole), "a new screen is drawn whole");
    assert!(s.is_waiting());
    // Changes before `Shown`: collected, not drawn.
    s.damage(&[range(2, 3, 4)]);
    assert_eq!(s.take(), None);
    s.damage(&[range(2, 6, 9), range(5, 0, 0)]);
    s.damage(&[range(2, 1, 1)]);
    assert_eq!(s.take(), None, "still no `Shown`");
    s.shown();
    assert!(!s.is_waiting());
    // Merged per row: row 2 spans columns 1–9.
    assert_eq!(
        s.take(),
        Some(Draw::Cells(vec![range(2, 1, 9), range(5, 0, 0)]))
    );
    assert!(s.is_waiting());
    s.shown();
    assert_eq!(s.take(), None, "nothing changed");
    assert!(!s.is_waiting());
    // Rows past the screen are dropped; an inverted range is ignored.
    s.damage(&[range(10, 0, 1), range(3, 5, 2)]);
    assert_eq!(s.take(), None);
}

/// `Front` owes a whole draw, sent once the draw in progress is shown (ruling H6).
#[test]
fn front_owes_a_whole_draw() {
    let mut s = Screen::new(4);
    assert_eq!(s.take(), Some(Draw::Whole));
    s.front();
    assert_eq!(s.take(), None, "the first draw is not shown yet");
    s.damage(&[range(0, 0, 3)]);
    s.shown();
    assert_eq!(
        s.take(),
        Some(Draw::Whole),
        "the whole draw covers the cells"
    );
    s.shown();
    assert_eq!(s.take(), None);
    // A new buffer: nothing waits, a whole draw.
    s.damage(&[range(1, 0, 0)]);
    assert_eq!(s.take(), Some(Draw::Cells(vec![range(1, 0, 0)])));
    s.attached(6);
    assert!(!s.is_waiting());
    assert_eq!(s.take(), Some(Draw::Whole));
}

/// The cursor blinks only in front, and is shown when the screen goes behind.
#[test]
fn cursor_blinks_only_in_front() {
    let mut s = Screen::new(4);
    assert!(s.cursor_on());
    assert!(!s.blink(), "behind: no blink");
    assert!(s.cursor_on());
    s.front();
    assert!(s.is_front());
    assert!(s.blink());
    assert!(!s.cursor_on());
    assert!(s.blink());
    assert!(s.cursor_on());
    assert!(s.blink());
    s.back();
    assert!(!s.is_front());
    assert!(s.cursor_on(), "shown, steady, behind");
}

#[test]
fn grid_fits_the_screen_and_is_clamped() {
    // 1920 × 1170 with 9 × 17 cells and 8 pixels of padding all round.
    assert_eq!(grid(1920, 1170, (9, 17)), (211, 67));
    assert_eq!(grid(1280, 770, (9, 17)), (140, 44));
    assert_eq!(grid(0, 0, (9, 17)), (2, 1));
    assert_eq!(grid(10, 10, (0, 0)), (2, 1));
    assert_eq!(grid(u32::MAX, u32::MAX, (1, 1)), (MAX_COLS, MAX_ROWS));
}

#[test]
fn damage_rects_join_rows_and_stay_within_the_cap() {
    let r = |x, y, w, h| sumi_blit::Rect { x, y, w, h };
    let p = |x, y, w, h| Rect { x, y, w, h };
    assert_eq!(
        damage_rects(&[
            r(8, 8, 90, 17),
            r(8, 25, 90, 17),
            r(17, 42, 9, 17),
            r(0, 0, 0, 5)
        ]),
        vec![p(8, 8, 90, 34), p(17, 42, 9, 17)]
    );
    // 100 rows of different widths: their bounding box.
    let many: Vec<sumi_blit::Rect> = (0..100).map(|i| r(8, 8 + 17 * i, 9 + i, 17)).collect();
    assert_eq!(damage_rects(&many), vec![p(8, 8, 108, 1700)]);
    let exactly: Vec<sumi_blit::Rect> = (0..MAX_RECTS as u32)
        .map(|i| r(8, 8 + 17 * i, 9 + i, 17))
        .collect();
    assert_eq!(damage_rects(&exactly).len(), MAX_RECTS);
    assert!(damage_rects(&[]).is_empty());
}

#[test]
fn scroll_keys() {
    assert_eq!(scroll_key(usage::PAGE_UP, Mods::SHIFT), Some(1));
    assert_eq!(scroll_key(usage::PAGE_DOWN, Mods::SHIFT), Some(-1));
    assert_eq!(scroll_key(usage::PAGE_UP, Mods::NONE), None);
    assert_eq!(scroll_key(usage::PAGE_UP, Mods::SHIFT | Mods::CTRL), None);
    assert_eq!(scroll_key(0x04, Mods::SHIFT), None);
}
