//! The age of a terminal tells of all that may have changed its text, also if nothing of that is
//! to be drawn. Suzuri counts on it before it tells or copies what a person selected.
//!
//! One test, as `consoled`'s counting allocator counts all that this binary allocates.
use consoled::heap::Counting;
use consoled::history::Bounded;
use std::{thread::sleep, time::Duration};
use sumi_term::screen::Terminal;

#[global_allocator]
static ALLOCATOR: Counting = Counting;

#[test]
fn the_age_tells_of_all_that_may_change_the_text() {
    let mut t = Bounded::new(Terminal::new(20, 5, 1000), 8 << 20);
    let mut last = t.age();
    let mut older = |t: &mut Bounded, what: &str, change: &mut dyn FnMut(&mut Bounded), is| {
        change(t);
        assert_eq!(t.age() != last, is, "{what}");
        last = t.age();
    };
    older(
        &mut t,
        "output",
        &mut |t| t.feed(b"one\r\ntwo\r\n\n\n\n\n\n\n"),
        true,
    );
    older(&mut t, "damage", &mut |t| drop(t.damage()), false);
    older(&mut t, "scrolling", &mut |t| t.scroll_display(2), false);
    older(&mut t, "changes", &mut |t| drop(t.changes()), false);
    older(
        &mut t,
        "the bottom",
        &mut |t| t.reset_display_offset(),
        false,
    );
    older(&mut t, "no scrolling", &mut |t| drop(t.changes()), false);
    older(&mut t, "a size", &mut |t| t.resize(20, 4, 1000), true);
    older(&mut t, "history", &mut |t| t.set_history(1), true);
    older(&mut t, "a reset", &mut |t| t.reset(), true);
    // What a program holds back comes by itself after a time.
    older(&mut t, "an update", &mut |t| t.feed(b"\x1b[?2026hx"), true);
    older(
        &mut t,
        "none yet",
        &mut |t| assert!(t.changes().is_empty()),
        false,
    );
    sleep(Duration::from_millis(400));
    older(
        &mut t,
        "its end",
        &mut |t| assert!(!t.changes().is_empty()),
        true,
    );
    assert_eq!(t.cell(3, 0).c, 'x');
    // Too much memory, so history goes.
    t.set_history(1000);
    t.feed(&b"line\r\n".repeat(100));
    older(&mut t, "more output", &mut |_| (), true);
    older(
        &mut t,
        "enough memory",
        &mut |t| t.set_budget(4 << 20),
        false,
    );
    older(&mut t, "too little", &mut |t| t.set_budget(0), true);
    assert!(t.history() < 90);
}
