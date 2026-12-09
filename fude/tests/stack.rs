//! When a thread hands its stack back (phase 7.5b Task 9): the threshold logic of
//! `fude::stack`, on the host. Whether the pages really go back is the Sumi boot's
//! (`fude-start`).

use std::cell::Cell;

use fude::stack::{DEEP_BYTES, KEEP_BYTES, LowWater, settle_task_with, settle_with};

/// Where a thread rests in these tests: any address with room below it.
const REST: usize = 0x7000_0000;

#[test]
fn a_thread_that_called_nothing_gives_nothing_back() {
    let mark = LowWater::new();
    assert!(!mark.take_deep(REST));
    assert!(!mark.take_deep(REST));
}

#[test]
fn shallow_calls_give_nothing_back() {
    let mark = LowWater::new();
    // A few calls, none more than the threshold below where the thread rests.
    mark.note(REST - 4096);
    mark.note(REST - DEEP_BYTES / 2);
    mark.note(REST - DEEP_BYTES);
    assert!(
        !mark.take_deep(REST),
        "exactly the threshold is not past it"
    );
}

#[test]
fn a_deep_call_gives_back_once() {
    let mark = LowWater::new();
    mark.note(REST - DEEP_BYTES - 1);
    assert!(mark.take_deep(REST));
    // The mark starts again: the same command is not counted twice.
    assert!(!mark.take_deep(REST));
    // And the next deep command is counted again.
    mark.note(REST - 8 * DEEP_BYTES);
    assert!(mark.take_deep(REST));
}

#[test]
fn the_deepest_call_counts() {
    let mark = LowWater::new();
    mark.note(REST - 4096);
    mark.note(REST - 3 * DEEP_BYTES);
    mark.note(REST - 8192);
    assert!(mark.take_deep(REST));
    // A shallow command after a deep one starts from nothing.
    mark.note(REST - 8192);
    assert!(!mark.take_deep(REST));
}

#[test]
fn depth_is_counted_from_where_the_thread_settles() {
    let mark = LowWater::new();
    // Settling from below the mark (the thread is deeper now than the call was): nothing.
    mark.note(REST - DEEP_BYTES);
    assert!(!mark.take_deep(REST - 2 * DEEP_BYTES));
    // The same mark seen from higher up is deep.
    mark.note(REST - DEEP_BYTES);
    assert!(mark.take_deep(REST + 4096));
}

#[test]
fn settling_hands_back_only_after_a_deep_call() {
    let mark = LowWater::new();
    let given = Cell::new(0);
    let give = || given.set(given.get() + 1);
    settle_with(&mark, REST, give);
    assert_eq!(given.get(), 0, "nothing was called");
    mark.note(REST - 4096);
    settle_with(&mark, REST, give);
    assert_eq!(given.get(), 0, "a shallow call");
    mark.note(REST - 4 * DEEP_BYTES);
    settle_with(&mark, REST, give);
    assert_eq!(given.get(), 1, "a deep call");
    settle_with(&mark, REST, give);
    assert_eq!(given.get(), 1, "once for one command");
}

#[test]
fn a_task_that_ends_alone_hands_back_once() {
    let mark = LowWater::new();
    let given = Cell::new(0);
    let give = || given.set(given.get() + 1);
    settle_task_with(&mark, 0, REST, give);
    assert_eq!(given.get(), 0, "nothing was called");
    mark.note(REST - 4 * DEEP_BYTES);
    settle_task_with(&mark, 0, REST, give);
    assert_eq!(given.get(), 1, "a deep task ended");
    settle_task_with(&mark, 0, REST, give);
    assert_eq!(given.get(), 1, "the mark started again");
}

#[test]
fn a_deep_task_that_outlives_another_still_hands_back() {
    // Two tasks share the background runtime's thread. One went deep and waits (a future
    // that waits holds no stack; polled again it goes as deep as before, entering no new
    // function, so noting nothing). The other ends meanwhile: the stack below is dead and
    // goes back, but the mark stays, because a task that may go as deep again is live.
    let mark = LowWater::new();
    let given = Cell::new(0);
    let give = || given.set(given.get() + 1);
    mark.note(REST - 4 * DEEP_BYTES);
    settle_task_with(&mark, 1, REST, give);
    assert_eq!(
        given.get(),
        1,
        "the other task ended: what is below is dead"
    );
    // The deep task ran on, touched its depth again, and ends, the last one live.
    settle_task_with(&mark, 0, REST, give);
    assert_eq!(
        given.get(),
        2,
        "the deep task's own end hands its stack back"
    );
    // Now the thread is idle and the mark starts again.
    settle_task_with(&mark, 0, REST, give);
    assert_eq!(given.get(), 2);
    // Shallow tasks beside a shallow live one hand nothing back.
    mark.note(REST - 4096);
    settle_task_with(&mark, 3, REST, give);
    settle_task_with(&mark, 0, REST, give);
    assert_eq!(given.get(), 2);
}

#[test]
fn live_tasks_are_counted_on_their_thread() {
    // On a thread of its own: the count is the thread's.
    std::thread::spawn(|| {
        assert_eq!(fude::stack::live_tasks(), 0);
        let a = fude::stack::task();
        let b = fude::stack::task();
        assert_eq!(fude::stack::live_tasks(), 2);
        drop(a);
        assert_eq!(fude::stack::live_tasks(), 1);
        drop(b);
        assert_eq!(fude::stack::live_tasks(), 0);
    })
    .join()
    .unwrap();
}

#[test]
fn a_hand_back_always_frees_something() {
    // What a thread keeps below its stack pointer is less than what makes a call deep, and
    // at least the one page `give_back_below` asks for: so a hand-back frees pages, and the
    // next shallow command finds its own still there.
    const { assert!(KEEP_BYTES >= 4096) };
    const { assert!(DEEP_BYTES >= 2 * KEEP_BYTES) };
}

#[test]
fn a_real_stack_is_noted_and_settled() {
    // The thread's own stack pointer: a call far down a recursion is deep seen from here,
    // and `note_call`/`settle` (which hand nothing back on the host) run without harm.
    #[inline(never)]
    fn down(levels: usize, mark: &LowWater) {
        let frame = std::hint::black_box([0u8; 4096]);
        if levels == 0 {
            mark.note(fude::stack::stack_pointer());
        } else {
            down(levels - 1, mark);
        }
        std::hint::black_box(&frame);
    }
    let mark = LowWater::new();
    down(2 * DEEP_BYTES / 4096, &mark);
    assert!(mark.take_deep(fude::stack::stack_pointer()));
    down(2, &mark);
    assert!(!mark.take_deep(fude::stack::stack_pointer()));
    fude::stack::note_call();
    fude::stack::settle();
}
