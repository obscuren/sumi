//! Races on a fill-on-touch memory object between the threads of one process, for the kernel
//! tests. Its bootstrap passes `job` (its own job, with `MANAGE`) and one of these names (any
//! object will do):
//! - `touch`: four threads touch the same 64 untouched pages at once, each writing its mark
//!   at its own offset ([`touch`]): every page is charged once and holds all four marks;
//! - `write`: one thread touches 64 untouched pages while another `vmo_write`s the same pages
//!   ([`write`]): every page is charged once and holds both marks;
//! - `unmap`: one thread has `vmo_read` fill pages of the object's mapping while another
//!   unmaps the object and maps it again, over and over ([`unmap`]): every read is whole or
//!   `Fault`.
//!
//! Exits with 0 if every check held, otherwise with the number of the first that failed.
#![no_std]
#![no_main]

use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use sumi_rt::{
    Error, Handle, MAP_WRITE, bootstrap, clock_get, handle_close, job_usage, spawn_thread,
    thread_exit, touch_stack, vmo_create, vmo_create_on_touch, vmo_map, vmo_read_raw, vmo_unmap,
    vmo_write,
};

macro_rules! check {
    ($n:expr, $cond:expr) => {
        if !$cond {
            return $n;
        }
    };
}

const PAGE: u64 = 4096;
/// Every spawned thread's stack.
const STACK: u64 = 16 << 10;
/// Where the object is mapped (below the program's image, which is at 1 TiB or above): the
/// start of a 2 MiB range of its own, so its pages share one page table.
const A: u64 = 0x1000_0000;
/// The pages raced for in each round of [`touch`] and [`write`].
const PAGES: u64 = 64;
/// The rounds of [`touch`] and [`write`], each with an object of its own.
const ROUNDS: u64 = 8;
/// The value of [`ROUND`] that ends the helper threads.
const STOP: u64 = u64::MAX;
/// How long a wait for the other threads may take.
const PATIENCE_NS: u64 = 60_000_000_000;

/// The round the helper threads may run: they wait (spinning, so that each is on a core when
/// it comes) for it to change.
static ROUND: AtomicU64 = AtomicU64::new(0);
/// How many helper threads have finished the current round.
static DONE: AtomicU64 = AtomicU64::new(0);
/// How many helper threads are settled. A thread's stack is charged a page at a time as it
/// is touched (invariant M10). Rule E1: each thread touches [`REACH`] of its stack first, and
/// the rounds, which count the job's frames, begin once every helper has.
static READY: AtomicU64 = AtomicU64::new(0);
/// What each thread touches of its stack before the rounds: more than a round reaches.
const REACH: usize = 8 << 10;
/// The handle of the object of the current round.
static VMO: AtomicU64 = AtomicU64::new(0);
/// Set by a helper thread whose system call failed.
static FAILED: AtomicBool = AtomicBool::new(false);

fn peek(addr: u64) -> u8 {
    // SAFETY: callers pass an address inside a live readable mapping.
    unsafe { core::ptr::read_volatile(addr as *const u8) }
}

fn poke(addr: u64, value: u8) {
    // SAFETY: callers pass an address inside a live writable mapping.
    unsafe { core::ptr::write_volatile(addr as *mut u8, value) }
}

/// The frames the job `job` is charged, or `u64::MAX` if it cannot be asked.
fn frames(job: Handle) -> u64 {
    job_usage(job).map_or(u64::MAX, |u| u.frames)
}

#[unsafe(no_mangle)]
fn main() -> i64 {
    let mut boot = bootstrap();
    let Some(job) = boot.take("job") else {
        return 100;
    };
    if boot.take("touch").is_some() {
        touch(job)
    } else if boot.take("write").is_some() {
        write(job)
    } else if boot.take("unmap").is_some() {
        unmap()
    } else {
        100
    }
}

/// Waits (spinning) for a round after `seen`; ends the thread at [`STOP`].
fn next_round(seen: u64) -> u64 {
    loop {
        let round = ROUND.load(Ordering::SeqCst);
        if round == STOP {
            thread_exit(0);
        }
        if round != seen {
            return round;
        }
        core::hint::spin_loop();
    }
}

/// Waits (spinning) until `helpers` helper threads have finished the round; whether they did
/// in time.
fn round_done(helpers: u64) -> bool {
    let deadline = clock_get() + PATIENCE_NS;
    while DONE.load(Ordering::SeqCst) < helpers {
        if clock_get() > deadline {
            return false;
        }
        core::hint::spin_loop();
    }
    true
}

/// Writes thread `index`'s mark at its own offset of each of the raced pages, from the first
/// page up in even rounds and from the last down in odd ones.
fn touch_all(index: u64, round: u64) {
    for i in 0..PAGES {
        let page = if round.is_multiple_of(2) {
            i
        } else {
            PAGES - 1 - i
        };
        poke(A + page * PAGE + index, index as u8 + 1);
    }
}

/// A helper thread of [`touch`].
extern "C" fn toucher(index: usize) -> ! {
    touch_stack(REACH);
    READY.fetch_add(1, Ordering::SeqCst);
    let mut seen = 0;
    loop {
        seen = next_round(seen);
        // Half of the threads walk the pages the other way.
        touch_all(index as u64, seen + index as u64);
        DONE.fetch_add(1, Ordering::SeqCst);
    }
}

/// Maps a fresh object of [`PAGES`] + 1 pages at [`A`] and touches its last page, so that the
/// page tables of the range exist. Returns its handle.
fn fresh_object() -> Option<Handle> {
    let h = vmo_create_on_touch((PAGES + 1) * PAGE).ok()?;
    if vmo_map(h, A, MAP_WRITE) != Ok(A) {
        return None;
    }
    poke(A + PAGES * PAGE, 1);
    Some(h)
}

/// Four threads (this one and three helpers) touch the same [`PAGES`] untouched pages at
/// once, [`ROUNDS`] times over: each round charges exactly [`PAGES`] frames, and every page
/// holds all four marks (so all four saw the same frame).
fn touch(job: Handle) -> i64 {
    let mut helpers = [None, None, None];
    for (i, slot) in helpers.iter_mut().enumerate() {
        let Ok(t) = spawn_thread(STACK, toucher, i + 1) else {
            return 1;
        };
        *slot = Some(t);
    }
    touch_stack(REACH);
    check!(9, wait_for(&READY, 3));
    for round in 1..=ROUNDS {
        let Some(h) = fresh_object() else {
            return 2;
        };
        let before = frames(job);
        DONE.store(0, Ordering::SeqCst);
        ROUND.store(round, Ordering::SeqCst);
        touch_all(0, round);
        check!(3, round_done(3));
        check!(4, frames(job) == before + PAGES);
        for page in 0..PAGES {
            for index in 0..4 {
                check!(5, peek(A + page * PAGE + index) == index as u8 + 1);
            }
        }
        check!(6, vmo_unmap(A) == Ok(()) && handle_close(h).is_ok());
        // All of it is back: the raced pages and the one touched first.
        check!(7, frames(job) + 1 == before);
    }
    ROUND.store(STOP, Ordering::SeqCst);
    for t in helpers.into_iter().flatten() {
        check!(8, t.join().is_ok_and(|s| s.code == 0));
    }
    0
}

/// The page [`write`]'s two threads fill next, plus one, within the round: the toucher sets
/// it and touches the page; the writer waits (spinning) for it and writes the page, so the
/// two fills of each page start at the same moment.
static TURN: AtomicU64 = AtomicU64::new(0);
/// How many pages of the round the writer has written: the toucher waits for each before it
/// goes on, so the two stay in step.
static WRITTEN: AtomicU64 = AtomicU64::new(0);

/// Waits (spinning) until `counter` holds `value`; whether it did in time.
fn wait_for(counter: &AtomicU64, value: u64) -> bool {
    let deadline = clock_get() + PATIENCE_NS;
    while counter.load(Ordering::SeqCst) != value {
        if clock_get() > deadline {
            return false;
        }
        core::hint::spin_loop();
    }
    true
}

/// The helper thread of [`write`]: each round, writes one byte at offset 8 of each raced
/// page through `vmo_write`, each as the toucher touches it ([`TURN`]).
extern "C" fn writer(_: usize) -> ! {
    touch_stack(REACH);
    READY.fetch_add(1, Ordering::SeqCst);
    let mut seen = 0;
    loop {
        seen = next_round(seen);
        let vmo = Handle(VMO.load(Ordering::SeqCst));
        for page in 0..PAGES {
            if !wait_for(&TURN, page + 1) || vmo_write(vmo, page * PAGE + 8, &[0xee]).is_err() {
                FAILED.store(true, Ordering::SeqCst);
            }
            WRITTEN.store(page + 1, Ordering::SeqCst);
        }
        DONE.fetch_add(1, Ordering::SeqCst);
    }
}

/// This thread touches [`PAGES`] untouched pages while the helper `vmo_write`s the same
/// pages, [`ROUNDS`] times over: each round charges exactly [`PAGES`] frames (a page both
/// filled at once is charged once), and every page holds both marks.
fn write(job: Handle) -> i64 {
    let Ok(helper) = spawn_thread(STACK, writer, 0) else {
        return 1;
    };
    touch_stack(REACH);
    check!(11, wait_for(&READY, 1));
    for round in 1..=ROUNDS {
        let Some(h) = fresh_object() else {
            return 2;
        };
        VMO.store(h.0, Ordering::SeqCst);
        let before = frames(job);
        DONE.store(0, Ordering::SeqCst);
        TURN.store(0, Ordering::SeqCst);
        WRITTEN.store(0, Ordering::SeqCst);
        ROUND.store(round, Ordering::SeqCst);
        // Page by page with the writer, so that the two fills of each page meet.
        for page in 0..PAGES {
            check!(10, wait_for(&WRITTEN, page));
            TURN.store(page + 1, Ordering::SeqCst);
            poke(A + page * PAGE, 1);
        }
        check!(3, round_done(1));
        check!(4, frames(job) == before + PAGES);
        for page in 0..PAGES {
            check!(
                5,
                peek(A + page * PAGE) == 1 && peek(A + page * PAGE + 8) == 0xee
            );
        }
        check!(6, vmo_unmap(A) == Ok(()) && handle_close(h).is_ok());
        check!(7, frames(job) + 1 == before);
    }
    check!(8, !FAILED.load(Ordering::SeqCst));
    ROUND.store(STOP, Ordering::SeqCst);
    check!(9, helper.join().is_ok_and(|s| s.code == 0));
    0
}

/// The pages of the object [`unmap`] races on.
const UNMAP_PAGES: u64 = 512;
/// Unmap/map rounds of [`unmap`]'s helper.
const UNMAP_ROUNDS: u32 = 200;
/// Set by the helper once its rounds are done (the object is then mapped for good).
static B_DONE: AtomicBool = AtomicBool::new(false);

/// The helper thread of [`unmap`]: unmaps the object and maps it again [`UNMAP_ROUNDS`]
/// times.
extern "C" fn remapper(_: usize) -> ! {
    let vmo = Handle(VMO.load(Ordering::SeqCst));
    for _ in 0..UNMAP_ROUNDS {
        if vmo_unmap(A).is_err() || vmo_map(vmo, A, MAP_WRITE) != Ok(A) {
            FAILED.store(true, Ordering::SeqCst);
        }
    }
    B_DONE.store(true, Ordering::SeqCst);
    thread_exit(0)
}

/// This thread has `vmo_read` write into page after page of the object's mapping (each fill
/// is a system call's) while the helper unmaps the object and maps it again: every read is
/// whole (0) or `Fault` (the mapping was away), never anything else, and afterwards every
/// page holds what a read left there or nothing.
fn unmap() -> i64 {
    let (Ok(h), Ok(source)) = (vmo_create_on_touch(UNMAP_PAGES * PAGE), vmo_create(PAGE)) else {
        return 1;
    };
    check!(2, vmo_write(source, 0, &[0x5a; 64]) == Ok(()));
    check!(3, vmo_map(h, A, MAP_WRITE) == Ok(A));
    VMO.store(h.0, Ordering::SeqCst);
    let Ok(helper) = spawn_thread(STACK, remapper, 0) else {
        return 4;
    };
    let deadline = clock_get() + PATIENCE_NS;
    let (mut whole, mut i) = (0u64, 0u64);
    while !B_DONE.load(Ordering::SeqCst) {
        check!(5, clock_get() < deadline);
        let got = vmo_read_raw(source, 0, A + (i % UNMAP_PAGES) * PAGE, 64);
        if got == 0 {
            whole += 1;
        } else {
            check!(6, got == Error::Fault as i64);
        }
        i += 1;
    }
    check!(7, !FAILED.load(Ordering::SeqCst));
    check!(8, helper.join().is_ok_and(|s| s.code == 0));
    check!(9, whole > 0);
    // Mapped for good now: each page is as a read left it, or untouched (zeros).
    for page in 0..UNMAP_PAGES {
        let (first, last) = (peek(A + page * PAGE), peek(A + page * PAGE + 63));
        check!(10, first == last && (first == 0 || first == 0x5a));
        check!(11, peek(A + page * PAGE + 64) == 0);
    }
    0
}
