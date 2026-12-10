//! When a thread hands its stack back (phase 7.5b Task 9): the threshold logic of
//! `fude::stack` and its rule for tasks that share a thread, on the host. Whether the pages
//! really go back is the Sumi boot's (`fude-start`).

mod common;

use std::cell::Cell;
use std::io;
use std::sync::Mutex;
use std::time::Duration;

use brush_core::extensions::TaskSpawner as _;
use fude::stack::{
    DEEP_BYTES, KEEP_BYTES, LowWater, counted, counted_beside, handed_back, live_tasks, settle,
    settle_with,
};
use fude::tasks::{ThreadSpawner, Threads};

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
    assert!(!settle_with(&mark, 0, REST, give));
    assert_eq!(given.get(), 0, "nothing was called");
    mark.note(REST - 4096);
    assert!(!settle_with(&mark, 0, REST, give));
    assert_eq!(given.get(), 0, "a shallow call");
    mark.note(REST - 4 * DEEP_BYTES);
    assert!(settle_with(&mark, 0, REST, give));
    assert_eq!(given.get(), 1, "a deep call");
    assert!(!settle_with(&mark, 0, REST, give));
    assert_eq!(given.get(), 1, "once for one command");
}

#[test]
fn nothing_is_handed_back_while_another_task_is_live() {
    // Two tasks share a thread. One went deep and waits (a future that waits holds no
    // stack; polled again it goes as deep as before, entering no function, so no room check
    // sees it). The other ends meanwhile: nothing is handed back, or the waiting task's
    // next turn would touch its whole depth afresh, with no check of the session's room
    // (review I-1 of Task 9).
    let mark = LowWater::new();
    let given = Cell::new(0);
    let give = || given.set(given.get() + 1);
    mark.note(REST - 4 * DEEP_BYTES);
    assert!(!settle_with(&mark, 1, REST, give));
    assert_eq!(given.get(), 0, "a deep task is still live: its stack stays");
    assert!(!settle_with(&mark, 2, REST, give));
    assert_eq!(given.get(), 0, "two are");
    // The last one has ended: the thread is idle, and the mark was kept for this.
    assert!(settle_with(&mark, 0, REST, give));
    assert_eq!(given.get(), 1, "the last task's end hands the stack back");
    assert!(!settle_with(&mark, 0, REST, give));
    assert_eq!(given.get(), 1, "once");
}

/// A call entered deep below the caller, as a shell function nested many levels is: noted
/// on the calling thread's mark ([`fude::stack::note_call`]).
#[inline(never)]
fn call_deep() {
    #[inline(never)]
    fn down(levels: usize) {
        let frame = std::hint::black_box([0u8; 4096]);
        if levels == 0 {
            fude::stack::note_call();
        } else {
            down(levels - 1);
        }
        std::hint::black_box(&frame);
    }
    down(2 * DEEP_BYTES / 4096);
}

/// Runs `test` on a thread of its own, on a runtime of one thread, as both of Fude's are on
/// Sumi: the thread's count of tasks and of hand-backs starts at nothing.
fn on_one_thread<F: Future<Output = ()>>(test: impl FnOnce() -> F + Send + 'static) {
    std::thread::Builder::new()
        .stack_size(8 << 20)
        .spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(test());
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn a_task_that_ends_alone_hands_back_once() {
    on_one_thread(|| async {
        tokio::spawn(counted(async {})).await.unwrap();
        assert_eq!(handed_back(), 0, "nothing was called");
        tokio::spawn(counted(async { call_deep() })).await.unwrap();
        assert_eq!(handed_back(), 1, "a deep task ended");
        tokio::spawn(counted(async {})).await.unwrap();
        assert_eq!(handed_back(), 1, "the mark started again");
        assert_eq!(live_tasks(), 0);
    });
}

#[test]
fn a_task_that_waits_deep_keeps_the_stack_until_it_ends() {
    // The review's case: `f() { ((++n < 350)) && f || sleep 3; }; f &`, then `true &`.
    on_one_thread(|| async {
        let (go, gone) = tokio::sync::oneshot::channel::<()>();
        let deep = tokio::spawn(counted(async move {
            call_deep();
            let _ = gone.await;
        }));
        tokio::task::yield_now().await;
        assert_eq!(live_tasks(), 1, "the deep task waits");
        // Other tasks begin and end beside it, shallow and deep: the thread keeps its stack.
        tokio::spawn(counted(async {})).await.unwrap();
        assert_eq!(handed_back(), 0, "a task ended under a deep one that waits");
        tokio::spawn(counted(async { call_deep() })).await.unwrap();
        assert_eq!(handed_back(), 0, "a deep one did");
        assert_eq!(live_tasks(), 1);
        // The deep task ends, the last one live: now the stack goes back, once.
        go.send(()).unwrap();
        deep.await.unwrap();
        assert_eq!(live_tasks(), 0);
        assert_eq!(handed_back(), 1, "the last task's end hands the stack back");
    });
}

#[test]
fn a_task_dropped_half_way_is_over() {
    on_one_thread(|| async {
        let deep = tokio::spawn(counted(async {
            call_deep();
            std::future::pending::<()>().await;
        }));
        tokio::task::yield_now().await;
        assert_eq!((live_tasks(), handed_back()), (1, 0));
        deep.abort();
        assert!(deep.await.unwrap_err().is_cancelled());
        assert_eq!((live_tasks(), handed_back()), (0, 1));
    });
}

#[test]
fn a_task_is_counted_from_its_first_turn() {
    on_one_thread(|| async {
        // Not yet run, it has touched nothing: it holds no hand-back up.
        let waiting = tokio::spawn(counted(async {}));
        assert_eq!(live_tasks(), 0);
        waiting.await.unwrap();
        let unpolled = counted(std::future::pending::<()>());
        drop(unpolled);
        assert_eq!(live_tasks(), 0, "one that never ran ends uncounted");
    });
}

#[test]
fn the_prompt_hands_nothing_back_under_a_task_beside_it() {
    // The interpreter's thread: its own work, which settles at each prompt, and beside it
    // a run of the `prompt` function that is still live (cut short, or its output closed).
    on_one_thread(|| async {
        let (go, gone) = tokio::sync::oneshot::channel::<()>();
        let beside = tokio::spawn(counted_beside(async move {
            call_deep();
            let _ = gone.await;
        }));
        tokio::task::yield_now().await;
        assert_eq!(live_tasks(), 1);
        assert!(!settle(), "a prompt while the run waits deep");
        assert_eq!(handed_back(), 0);
        // Its end hands nothing back: the thread's own work may be deep just then.
        go.send(()).unwrap();
        beside.await.unwrap();
        assert_eq!((live_tasks(), handed_back()), (0, 0));
        // The next prompt does; the mark was kept for it.
        assert!(settle(), "the next prompt");
        assert_eq!(handed_back(), 1);
        assert!(!settle(), "once");
    });
}

#[test]
fn the_prompt_hands_back_with_nothing_beside_it() {
    on_one_thread(|| async {
        assert!(!settle(), "nothing was called");
        call_deep();
        assert!(settle(), "a deep command is over");
        assert!(!settle());
        assert_eq!(handed_back(), 1);
    });
}

/// Threads with a background runtime of their own, so that no other test's tasks run on it.
#[derive(Clone, Copy, Default)]
struct Own;

impl Threads for Own {
    fn start(name: &str, stack: usize, body: Box<dyn FnOnce() + Send>) -> io::Result<()> {
        std::thread::Builder::new()
            .name(name.to_owned())
            .stack_size(stack)
            .spawn(body)
            .map(drop)
    }

    fn background() -> &'static Mutex<Option<tokio::runtime::Handle>> {
        static BACKGROUND: Mutex<Option<tokio::runtime::Handle>> = Mutex::new(None);
        &BACKGROUND
    }
}

#[test]
fn the_background_runtime_keeps_its_stack_under_a_task_that_waits_deep() {
    // The same through Fude's spawner, on its background runtime's thread (`fude-jobs`):
    // what `&` runs on. Each probe is a task there itself, and says what its thread counts.
    on_one_thread(|| async {
        let spawner = ThreadSpawner::<Own>::default();
        let probe = || async { (live_tasks(), handed_back()) };
        let (go, gone) = tokio::sync::oneshot::channel::<()>();
        let deep = spawner.spawn(async move {
            call_deep();
            let _ = gone.await;
        });
        assert_eq!(
            spawner.spawn(probe()).await.unwrap(),
            (2, 0),
            "the deep task waits; the probe runs beside it"
        );
        assert_eq!(
            spawner.spawn(probe()).await.unwrap(),
            (2, 0),
            "the first probe ended under the deep task: nothing went back"
        );
        go.send(()).unwrap();
        deep.await.unwrap();
        assert_eq!(
            spawner.spawn(probe()).await.unwrap(),
            (1, 1),
            "the deep task ended last: the stack went back, once"
        );
    });
}

#[test]
fn a_cut_short_capture_is_gone_when_it_returns() {
    // A run of the `prompt` function (or a peek) that is cut short is dropped only at the
    // runtime's next turn. The capture waits for that turn before it returns (review of
    // Task 9, N-1): the prompt that follows at once finds no task counted, and hands back
    // the stack a deep command before it left. (Before, the run was still counted there, so
    // a `prompt` function cut short on every line kept the thread from ever handing back.)
    on_one_thread(|| async {
        let shell = common::shell().await;
        let shell = shell.lock().await;
        call_deep();
        // While it runs, the run is counted on this thread (a look from beside it): the
        // thread hands nothing back under it (review I-1 of Task 9).
        let (c, counted_meanwhile) = tokio::join!(
            fude::capture::capture(
                &shell,
                "sleep 20",
                20,
                Duration::from_millis(200),
                false,
                None,
            ),
            async {
                tokio::time::sleep(Duration::from_millis(50)).await;
                (live_tasks(), settle())
            }
        );
        assert!(c.timed_out);
        assert_eq!(
            counted_meanwhile,
            (1, false),
            "the run is counted while it runs"
        );
        assert_eq!(live_tasks(), 0, "the run is gone");
        assert!(
            settle(),
            "the deep command's stack goes back at this prompt"
        );
        assert_eq!(handed_back(), 1);
    });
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
    let _ = settle();
}
