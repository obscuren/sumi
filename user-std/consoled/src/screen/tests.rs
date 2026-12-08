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

/// The history's lines follow the `scrollback` budget (ruled (b)): at the default (8 MiB), 2024
/// lines at 1280×800 and 1264 at 1920×1200; twice the budget, about twice the lines; and never more
/// than `HISTORY_MAX`, nor less than none.
#[test]
fn history_lines_follow_the_budget() {
    use sumi_config::console::{SCROLLBACK_DEFAULT, SCROLLBACK_MAX, SCROLLBACK_MIN};
    let ((c1, r1), (c2, r2)) = (grid(1280, 770, (8, 19)), grid(1920, 1170, (8, 19)));
    assert_eq!((c1, r1, c2, r2), (158, 39, 238, 60));
    assert_eq!(history_lines(c1, r1, SCROLLBACK_DEFAULT), 2024);
    assert_eq!(history_lines(c2, r2, SCROLLBACK_DEFAULT), 1264);
    let doubled = history_lines(238, 60, 2 * SCROLLBACK_DEFAULT);
    assert_eq!(
        doubled,
        (16 << 20) / (238 * CELL_BYTES + ROW_BYTES) - 2 * 60 - SPARE_ROWS
    );
    assert_eq!(history_lines(160, 40, SCROLLBACK_MAX), HISTORY_MAX);
    assert_eq!(history_lines(238, 60, SCROLLBACK_MIN), 0);
    assert_eq!(
        RowCells::new(238).history(60, 2 * SCROLLBACK_DEFAULT),
        doubled
    );
}

/// The start-time check (ruled (b)): a budget that fits stays, with no warning; one that does
/// not is halved until it fits, with one warning naming both; none fitting stops at the floor.
#[test]
fn fitting_budget_halves_until_it_fits() {
    const M: usize = 1 << 20;
    let mut asked = Vec::new();
    let (b, warning) = fitting_budget(20 * M, 3 * M, |n| {
        asked.push(n);
        true
    });
    assert_eq!((b, warning), (20 * M, None));
    assert_eq!(asked, [23 * M]);
    // Only 20 MiB in all can be had: 64 → 32 → 16.
    let (b, warning) = fitting_budget(64 * M, 3 * M, |n| n <= 20 * M);
    assert_eq!(b, 16 * M);
    assert_eq!(
        warning.as_deref(),
        Some("scrollback 64M does not fit; using 16M")
    );
    let mut tries = 0;
    let (b, warning) = fitting_budget(20 * M, 0, |_| {
        tries += 1;
        false
    });
    assert_eq!(b, BUDGET_FLOOR);
    assert_eq!(
        warning.as_deref(),
        Some("scrollback 20M does not fit; using 256K")
    );
    assert!(tries <= 8, "{tries} tries");
    assert_eq!(size_text(1536 * 1024), "1536K");
    assert_eq!(size_text(1000), "1000");
}
