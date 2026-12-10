//! Races between `vm_give_back` and the other users of a fill-on-touch mapping, among the
//! threads of one process, for the kernel tests (invariants M4, M8, J1). Its bootstrap passes
//! `job` (its own job, with `MANAGE`) and one of these names (any object will do):
//! - `race`: two threads touch and write the same 64 pages over and over while two others
//!   give them back over and over ([`race`]): every call succeeds, a byte read back is what
//!   was written or zero, and when all is quiet the job is charged exactly what it was;
//! - `copy`: one thread has system calls copy to and from a range (`vmo_read`, `vmo_write`,
//!   `channel_read`, `futex_wait`) while another gives the range back ([`copy`]): each call
//!   returns its data or an error;
//! - `flush`: a thread on another core that has read a page reads zeros once the page was
//!   given back, never the old bytes ([`flush`]);
//! - `stack`: a thread of `spawn_thread` hands its own stack back
//!   (`sumi_rt::stack::give_back_below`, [`stack`]).
//!
//! Exits with 0 if every check held, otherwise with the number of the first that failed.
#![no_std]
#![no_main]

use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use sumi_rt::{
    Error, Handle, MAP_WRITE, MsgInfo, bootstrap, channel_create, channel_read, channel_read_raw,
    channel_write, clock_get, futex_wait_raw, handle_close, job_usage, spawn_thread, thread_exit,
    touch_stack, vm_give_back, vmo_create, vmo_create_on_touch, vmo_map, vmo_read_raw, vmo_unmap,
    vmo_write, vmo_write_raw,
};

macro_rules! check {
    ($n:expr, $cond:expr) => {
        if !$cond {
            return $n;
        }
    };
}

const PAGE: u64 = 4096;
/// Every spawned thread's stack (but [`stack`]'s).
const STACK: u64 = 64 << 10;
/// Where the object is mapped (below the program's image, which is at 1 TiB or above): the
/// start of a 2 MiB range of its own, so its pages share one page table.
const A: u64 = 0x1000_0000;
/// How long a wait for the other threads may take.
const PATIENCE_NS: u64 = 60_000_000_000;
/// What each thread touches of its stack before anything is counted (rule E1): more than it
/// reaches afterwards.
const REACH: usize = 8 << 10;

/// How many helper threads are settled: each has touched [`REACH`] of its stack.
static READY: AtomicU64 = AtomicU64::new(0);
/// Set when the helpers may begin.
static GO: AtomicBool = AtomicBool::new(false);
/// Set when the helpers that loop are to stop looping.
static STOP: AtomicBool = AtomicBool::new(false);
/// How many helper threads have finished their work (they then wait for [`EXIT`]).
static DONE: AtomicU64 = AtomicU64::new(0);
/// Set when the helpers may end.
static EXIT: AtomicBool = AtomicBool::new(false);
/// The number of the first check a helper thread found failed (0: none).
static FAILED: AtomicU64 = AtomicU64::new(0);
/// How many times the helpers gave pages back.
static GIVEN: AtomicU64 = AtomicU64::new(0);
/// The job's handle, for a helper that counts.
static JOB: AtomicU64 = AtomicU64::new(0);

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

/// Notes that check `n` failed in a helper thread (the first one stays).
fn fail(n: u64) {
    // SeqCst as everything here: a test's flags, where the order must be plain.
    let _ = FAILED.compare_exchange(0, n, Ordering::SeqCst, Ordering::SeqCst);
}

/// Waits (spinning, so that the thread is on a core) until `flag` is set; whether it was in
/// time.
fn wait_set(flag: &AtomicBool) -> bool {
    let deadline = clock_get() + PATIENCE_NS;
    while !flag.load(Ordering::SeqCst) {
        if clock_get() > deadline {
            return false;
        }
        core::hint::spin_loop();
    }
    true
}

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

/// A helper's start: settles its stack, says so and waits for [`GO`].
fn settle() {
    touch_stack(REACH);
    READY.fetch_add(1, Ordering::SeqCst);
    if !wait_set(&GO) {
        fail(90);
    }
}

/// A helper's end: says it is done, waits for [`EXIT`] and ends the thread.
fn finish() -> ! {
    DONE.fetch_add(1, Ordering::SeqCst);
    let _ = wait_set(&EXIT);
    thread_exit(0)
}

#[unsafe(no_mangle)]
fn main() -> i64 {
    let mut boot = bootstrap();
    let Some(job) = boot.take("job") else {
        return 100;
    };
    JOB.store(job.0, Ordering::SeqCst);
    if boot.take("race").is_some() {
        race(job)
    } else if boot.take("copy").is_some() {
        copy()
    } else if boot.take("flush").is_some() {
        flush()
    } else if boot.take("stack").is_some() {
        stack()
    } else {
        100
    }
}

/// The pages [`race`] races for.
const PAGES: u64 = 64;
/// How many times each toucher of [`race`] goes over the pages.
const PASSES: u64 = 200;

/// Goes over the raced pages [`PASSES`] times as toucher `index` (0 or 1): writes its mark at
/// its own offset of each page and reads it back. Another thread may give the page back at
/// any moment, so the byte read is the mark or zero, never anything else; and offset 16 of
/// each page, which nobody writes, is always zero. Returns the number of the first check
/// that failed, or 0.
fn touch_passes(index: u64) -> u64 {
    let mark = 0xc0 + index as u8;
    for pass in 0..PASSES {
        for i in 0..PAGES {
            // The two touchers walk in opposite directions, and turn round each pass.
            let page = if (pass + index).is_multiple_of(2) {
                i
            } else {
                PAGES - 1 - i
            };
            let at = A + page * PAGE;
            poke(at + index, mark);
            let back = peek(at + index);
            if back != mark && back != 0 {
                return 20;
            }
            if peek(at + 16) != 0 {
                return 21;
            }
            let other = peek(at + (1 - index));
            if other != 0 && other != 0xc0 + (1 - index) as u8 {
                return 22;
            }
        }
    }
    0
}

/// The second toucher of [`race`].
extern "C" fn toucher(_: usize) -> ! {
    settle();
    let failed = touch_passes(1);
    if failed != 0 {
        fail(failed);
    }
    finish()
}

/// A giver of [`race`]: gives the raced pages back until [`STOP`], all of them at once
/// (`whole` 1) or one half and then the other (`whole` 0).
extern "C" fn giver(whole: usize) -> ! {
    settle();
    let mut given = 0u64;
    while !STOP.load(Ordering::SeqCst) {
        let (addr, len) = if whole == 1 {
            (A, PAGES * PAGE)
        } else {
            (A + (given % 2) * (PAGES / 2) * PAGE, (PAGES / 2) * PAGE)
        };
        if vm_give_back(addr, len) != Ok(()) {
            fail(23);
        }
        given += 1;
    }
    GIVEN.fetch_add(given, Ordering::SeqCst);
    finish()
}

/// Two threads (this one and a helper) touch and write the same [`PAGES`] pages while two
/// others give them back. No call fails, no byte is anything but a mark or zero; and once
/// the givers are quiet, giving all of it back leaves the job charged exactly what it was
/// before the first touch, every page reads as zeros, and reading them all costs exactly
/// [`PAGES`] frames.
fn race(job: Handle) -> i64 {
    let Ok(h) = vmo_create_on_touch((PAGES + 1) * PAGE) else {
        return 1;
    };
    check!(2, vmo_map(h, A, MAP_WRITE) == Ok(A));
    // The page tables of the range, by a page that is not raced for.
    poke(A + PAGES * PAGE, 1);
    let helpers = [
        spawn_thread(STACK, toucher, 0),
        spawn_thread(STACK, giver, 1),
        spawn_thread(STACK, giver, 0),
    ];
    check!(3, helpers.iter().all(Result::is_ok));
    touch_stack(REACH);
    check!(4, wait_for(&READY, 3));
    // Rule E1: every thread has touched its stack and is spinning.
    let before = frames(job);
    GO.store(true, Ordering::SeqCst);
    let failed = touch_passes(0);
    check!(failed as i64, failed == 0);
    check!(5, wait_for(&DONE, 1));
    STOP.store(true, Ordering::SeqCst);
    check!(6, wait_for(&DONE, 3));
    let failed = FAILED.load(Ordering::SeqCst);
    check!(failed as i64, failed == 0);
    check!(7, GIVEN.load(Ordering::SeqCst) > 0);
    // Quiet now. Whatever the race left is given back: the job is charged what it was.
    check!(8, vm_give_back(A, PAGES * PAGE) == Ok(()));
    check!(9, frames(job) == before);
    for page in 0..PAGES {
        for offset in [0, 1, 16, 4095] {
            check!(10, peek(A + page * PAGE + offset) == 0);
        }
    }
    check!(11, frames(job) == before + PAGES);
    check!(12, peek(A + PAGES * PAGE) == 1);
    check!(13, vm_give_back(A, (PAGES + 1) * PAGE) == Ok(()));
    check!(14, frames(job) + 1 == before);
    EXIT.store(true, Ordering::SeqCst);
    for t in helpers.into_iter().flatten() {
        check!(15, t.join().is_ok_and(|s| s.code == 0));
    }
    check!(16, vmo_unmap(A) == Ok(()) && handle_close(h).is_ok());
    0
}

/// The pages of the range [`copy`]'s system calls copy to and from.
const COPY_PAGES: u64 = 8;
/// The rounds of [`copy`]: each makes four system calls into the range and two on the object
/// through its handle.
const COPY_ROUNDS: u64 = 3000;

/// The giver of [`copy`]: gives the whole range back until [`STOP`].
extern "C" fn copy_giver(_: usize) -> ! {
    settle();
    let mut given = 0u64;
    while !STOP.load(Ordering::SeqCst) {
        if vm_give_back(A, COPY_PAGES * PAGE) != Ok(()) {
            fail(40);
        }
        given += 1;
    }
    GIVEN.fetch_add(given, Ordering::SeqCst);
    finish()
}

/// This thread has system calls copy to and from the range while the helper gives it back,
/// over and over. A call that had its pages filled may find them gone again when it copies:
/// it then returns `Fault` (a copy under a lock) or fills them once more. Each call returns
/// its data or `Fault`, never anything else, and nothing is lost: a message whose read
/// failed is still there.
fn copy() -> i64 {
    let (Ok(h), Ok(source), Ok(sink)) = (
        vmo_create_on_touch((COPY_PAGES + 1) * PAGE),
        vmo_create(PAGE),
        vmo_create(PAGE),
    ) else {
        return 30;
    };
    check!(31, vmo_write(source, 0, &[0x5a; 64]) == Ok(()));
    check!(32, vmo_map(h, A, MAP_WRITE) == Ok(A));
    poke(A + COPY_PAGES * PAGE, 1);
    let Ok((a, b)) = channel_create() else {
        return 33;
    };
    let Ok(helper) = spawn_thread(STACK, copy_giver, 0) else {
        return 34;
    };
    touch_stack(REACH);
    check!(35, wait_for(&READY, 1));
    GO.store(true, Ordering::SeqCst);
    let fault = Error::Fault as i64;
    // How often each call returned its data.
    let (mut read, mut wrote, mut received, mut waited) = (0u64, 0u64, 0u64, 0u64);
    let mut queued = false;
    for i in 0..COPY_ROUNDS {
        let page = |n: u64| A + ((i + n) % COPY_PAGES) * PAGE;
        // `vmo_read`: out of an object, into the range (a copy with no lock held).
        let got = vmo_read_raw(source, 0, page(0) + 100, 64);
        check!(41, got == 0 || got == fault);
        read += u64::from(got == 0);
        // `vmo_write`: out of the range, into an object.
        let got = vmo_write_raw(sink, 0, page(1) + 200, 64);
        check!(42, got == 0 || got == fault);
        wrote += u64::from(got == 0);
        // `channel_read`: the bytes with no lock held, the `MsgInfo` under the channel's
        // locks, both into the range. A read that faults leaves the message queued.
        if !queued {
            check!(43, channel_write(a, b"sixteen bytes...", &[]) == Ok(()));
            queued = true;
        }
        let got = channel_read_raw(b, page(2) + 300, 16, 0, 0, page(3) + 400);
        check!(44, got == 0 || got == fault);
        if got == 0 {
            queued = false;
            received += 1;
        }
        // `futex_wait`: the word is read under the futex's lock. It is 0 or gone, never 1.
        let got = futex_wait_raw(page(4) + 512, 1, 0);
        check!(45, got == Error::ValueChanged as i64 || got == fault);
        waited += u64::from(got != fault);
        // `vmo_write` and `vmo_read` of the fill-on-touch object itself, through its handle
        // (review of Task 9, m-1: the one copy site the give-back changed): each fills the
        // object's page and copies under the object's table lock, where a give-back cannot
        // take the page from under the copy, so neither ever fails here. The read gives
        // what was written, or zeros whole if the page went back between the two (as it
        // mostly has: the giver never rests, and each give-back interrupts this core):
        // never a mix, never anything else. (The buffers are this thread's stack: always
        // there.)
        let offset = ((i + 5) % COPY_PAGES) * PAGE + 600;
        let pattern = [0xa5u8; 64];
        check!(
            55,
            vmo_write_raw(h, offset, pattern.as_ptr() as u64, 64) == 0
        );
        let mut back = [0xffu8; 64];
        check!(
            56,
            vmo_read_raw(h, offset, back.as_mut_ptr() as u64, 64) == 0
        );
        check!(57, back == pattern || back == [0u8; 64]);
    }
    STOP.store(true, Ordering::SeqCst);
    check!(46, wait_for(&DONE, 1));
    let failed = FAILED.load(Ordering::SeqCst);
    check!(failed as i64, failed == 0);
    check!(47, GIVEN.load(Ordering::SeqCst) > 0);
    check!(48, read > 0 && wrote > 0 && received > 0 && waited > 0);
    // Nothing was lost: the message whose last read failed, if any, is read now; then the
    // channel is empty.
    let mut buf = [0u8; 16];
    let mut info = MsgInfo::default();
    if queued {
        check!(49, channel_read(b, &mut buf, &mut [], &mut info) == Ok(()));
        check!(50, info.bytes == 16 && &buf == b"sixteen bytes...");
    }
    check!(
        51,
        channel_read(b, &mut buf, &mut [], &mut info) == Err(Error::ShouldWait)
    );
    // Quiet: the calls work on the range as on any other.
    check!(52, vmo_read_raw(source, 0, A + 100, 64) == 0);
    check!(53, peek(A + 100) == 0x5a && peek(A + 163) == 0x5a);
    // And through the handle: what is written is read back, now that nothing gives it back.
    let (pattern, mut back) = ([0xa5u8; 64], [0u8; 64]);
    check!(
        58,
        vmo_write_raw(h, 3 * PAGE + 600, pattern.as_ptr() as u64, 64) == 0
    );
    check!(
        59,
        vmo_read_raw(h, 3 * PAGE + 600, back.as_mut_ptr() as u64, 64) == 0
    );
    check!(69, back == pattern && peek(A + 3 * PAGE + 600) == 0xa5);
    EXIT.store(true, Ordering::SeqCst);
    check!(54, helper.join().is_ok_and(|s| s.code == 0));
    0
}

/// The rounds of [`flush`].
const FLUSH_ROUNDS: u64 = 200;
/// The step [`flush`]'s two threads are at: `2 * round + 1` once this thread has written the
/// round's mark, `2 * round + 2` once it has given the page back.
static STEP: AtomicU64 = AtomicU64::new(0);
/// The rounds whose mark the reader has read (so its core holds the page's translation).
static SEEN: AtomicU64 = AtomicU64::new(0);
/// The rounds the reader has finished.
static ACKED: AtomicU64 = AtomicU64::new(0);

/// The mark of round `round` of [`flush`]: never 0.
fn flush_mark(round: u64) -> u8 {
    (round % 251) as u8 + 1
}

/// The reader of [`flush`]: each round, reads the mark (its core then holds the page's
/// translation), goes on reading while the other thread gives the page back, and reads
/// zero once that call has returned. Between, it sees the mark and then zero, never the
/// mark again after a zero.
extern "C" fn reader(_: usize) -> ! {
    settle();
    for round in 0..FLUSH_ROUNDS {
        if !wait_for(&STEP, 2 * round + 1) {
            fail(60);
        }
        let mark = flush_mark(round);
        if peek(A) != mark {
            fail(61);
        }
        SEEN.store(round + 1, Ordering::SeqCst);
        let mut gone = false;
        while STEP.load(Ordering::SeqCst) != 2 * round + 2 {
            let now = peek(A);
            if now == 0 {
                gone = true;
            } else if now != mark || gone {
                fail(62);
            }
        }
        // The give-back has returned: no core reaches the old page any more.
        if peek(A) != 0 || peek(A + 1) != 0 {
            fail(63);
        }
        ACKED.store(round + 1, Ordering::SeqCst);
    }
    finish()
}

/// This thread writes a mark to a page and gives the page back, [`FLUSH_ROUNDS`] times; a
/// reader on another core, which has just read the mark, must read zeros as soon as the
/// call has returned: its core's translation to the old page is flushed before the call
/// returns (and before the page is freed).
fn flush() -> i64 {
    let Ok(h) = vmo_create_on_touch(2 * PAGE) else {
        return 70;
    };
    check!(71, vmo_map(h, A, MAP_WRITE) == Ok(A));
    let Ok(helper) = spawn_thread(STACK, reader, 0) else {
        return 72;
    };
    touch_stack(REACH);
    check!(73, wait_for(&READY, 1));
    GO.store(true, Ordering::SeqCst);
    for round in 0..FLUSH_ROUNDS {
        poke(A, flush_mark(round));
        poke(A + 1, 0xff);
        STEP.store(2 * round + 1, Ordering::SeqCst);
        check!(74, wait_for(&SEEN, round + 1));
        check!(75, vm_give_back(A, PAGE) == Ok(()));
        STEP.store(2 * round + 2, Ordering::SeqCst);
        check!(76, wait_for(&ACKED, round + 1));
        let failed = FAILED.load(Ordering::SeqCst);
        check!(failed as i64, failed == 0);
    }
    check!(77, wait_for(&DONE, 1));
    EXIT.store(true, Ordering::SeqCst);
    check!(78, helper.join().is_ok_and(|s| s.code == 0));
    0
}

/// The stack of [`stack`]'s thread.
const DEEP_STACK: u64 = 1 << 20;
/// What that thread touches of it.
const DEEP: usize = 512 << 10;

/// The thread of [`stack`]: touches half of its stack, hands it back, and does it again.
/// Rule E1: the main thread spins meanwhile, on a stack it has touched.
extern "C" fn deep(_: usize) -> ! {
    use sumi_rt::stack::give_back_below;
    settle();
    let job = Handle(JOB.load(Ordering::SeqCst));
    let pages = (DEEP as u64) / PAGE;
    let settled = frames(job);
    for _ in 0..2 {
        touch_stack(DEEP);
        let touched = frames(job);
        // All of it but what was there, and at most a page table more.
        if touched + 4 < settled + pages || touched > settled + pages + 1 {
            fail(80);
        }
        if give_back_below(0) != Err(Error::Invalid) || frames(job) != touched {
            fail(81);
        }
        if give_back_below(PAGE as usize) != Ok(()) {
            fail(82);
        }
        let after = frames(job);
        if after > settled + 1 || after + 4 < settled {
            fail(83);
        }
        // Nothing left to give.
        if give_back_below(PAGE as usize) != Ok(()) || frames(job) != after {
            fail(84);
        }
        touch_stack(REACH);
    }
    finish()
}

/// A thread of `spawn_thread` hands its own stack back, twice over: the job is charged for
/// the stack's depth while the thread is deep, and no longer once it has come back up and
/// given the pages back. This thread, whose stack is the main one, does the same.
fn stack() -> i64 {
    use sumi_rt::stack::give_back_below;
    let Ok(helper) = spawn_thread(DEEP_STACK, deep, 0) else {
        return 85;
    };
    touch_stack(REACH);
    check!(86, wait_for(&READY, 1));
    GO.store(true, Ordering::SeqCst);
    check!(87, wait_for(&DONE, 1));
    let failed = FAILED.load(Ordering::SeqCst);
    check!(failed as i64, failed == 0);
    // The helper spins now; the main stack.
    let job = Handle(JOB.load(Ordering::SeqCst));
    let settled = frames(job);
    touch_stack(DEEP);
    check!(88, frames(job) + 4 >= settled + (DEEP as u64) / PAGE);
    check!(89, give_back_below(PAGE as usize) == Ok(()));
    let after = frames(job);
    check!(91, after <= settled + 1 && after + 4 >= settled);
    touch_stack(REACH);
    EXIT.store(true, Ordering::SeqCst);
    check!(92, helper.join().is_ok_and(|s| s.code == 0));
    0
}
