//! Races between the range calls (`vm_unmap`, `vmo_map_range` with `MAP_REPLACE`,
//! `vm_protect`: phase 7.7, invariants M4, M13 and M14) and a thread on another core that
//! uses the page, for the kernel tests. Once a call has returned, no core reaches the page
//! as it was: not the frame an unmap or a replace took away, and not with the write a
//! protect took away. Its bootstrap passes `job` (its own job, with `MANAGE`), optionally
//! `debug_log`, and one of these names (any object will do):
//!
//! - `unmap`: this thread maps a page and writes a mark; the other thread reads the mark
//!   (its core then holds the page's translation), then has the kernel copy from the page
//!   over and over while this thread unmaps it ([`unmap`]). A copy goes through or is
//!   `Fault`, never through again after a `Fault`, and never through once `vm_unmap` has
//!   returned. After the last round the other thread reads the unmapped page itself: the
//!   program logs `range_race: unmap held` and is then killed by the page fault at [`A`].
//! - `replace`: the other thread reads a page over and over while this thread replaces it
//!   with another object's ([`replace`]): it reads the old mark, then the new one, never the
//!   old one again, and never anything else (the page is never missing). Exits with 0.
//! - `protect`: the other thread writes the page (its core then holds a writable
//!   translation), then has the kernel copy to the page over and over while this thread
//!   protects it ([`protect`]). A copy goes through or is `Fault`, never through again
//!   after a `Fault`, and never through once `vm_protect` has returned; the page reads
//!   throughout. After the last round the other thread writes the page itself: the program
//!   logs `range_race: protect held` and is then killed by the page fault at [`A`].
//!
//! The copies are those of system calls that walk no page table first (`port_queue` reads
//! its packet, `job_usage` writes its answer): they go through the translation the thread's
//! core holds, as the thread's own access would, and report a missing page as `Fault`.
//!
//! A round is a race only if the two threads are on different cores, so each mode counts
//! the rounds in which they were, by `cpu_current`: this thread just before its range call
//! and just after it has returned, the other thread once its core holds the translation and
//! once it has seen the call return; the round is *crossed* if each thread read one core
//! both times and the two cores differ. The count is logged with the others (`N through, M
//! early, K crossed`), and a run with no crossed round fails (97): it raced nothing.
//!
//! Exits with the number of the first check that failed; 97 if no round was crossed; 98 if
//! the last access went through.
#![no_std]
#![no_main]

use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use sumi_rt::{
    Error, Handle, MAP_REPLACE, MAP_WRITE, bootstrap, clock_get, cpu_current, debug_write,
    job_usage_raw, port_create, port_queue_raw, port_wait, spawn_thread, thread_exit, touch_stack,
    vm_protect, vm_unmap, vmo_create, vmo_map_range, vmo_write,
};

macro_rules! check {
    ($n:expr, $cond:expr) => {
        if !$cond {
            return $n;
        }
    };
}

const PAGE: u64 = 4096;
/// The other thread's stack.
const STACK: u64 = 64 << 10;
/// Where the page is mapped (below the program's image, which is at 1 TiB or above).
const A: u64 = 0x1000_0000;
/// Where in the page the round's mark is: past what a copy to the page writes.
const MARK_AT: u64 = 2048;
/// How long a wait for the other thread may take.
const PATIENCE_NS: u64 = 60_000_000_000;
/// What each thread touches of its stack before it starts: more than it reaches afterwards.
const REACH: usize = 8 << 10;
/// The rounds of each mode.
const ROUNDS: u64 = 200;

const FAULT: i64 = Error::Fault as i64;

/// Set once the other thread has settled.
static READY: AtomicBool = AtomicBool::new(false);
/// The step the two threads are at: `2 * round + 1` once this thread has made the round's
/// page, `2 * round + 2` once its range call has returned.
static STEP: AtomicU64 = AtomicU64::new(0);
/// The rounds whose page the other thread has used (so its core holds the translation).
static SEEN: AtomicU64 = AtomicU64::new(0);
/// The rounds the other thread has finished.
static ACKED: AtomicU64 = AtomicU64::new(0);
/// Set when the other thread is to make its last access, which must fault.
static LAST: AtomicBool = AtomicBool::new(false);
/// The number of the first check the other thread found failed (0: none).
static FAILED: AtomicU64 = AtomicU64::new(0);
/// How many copies went through while a call was under way, and how many were `Fault`
/// before the call had returned: that the threads do race (reported, not checked).
static THROUGH: AtomicU64 = AtomicU64::new(0);
static EARLY: AtomicU64 = AtomicU64::new(0);
/// The core the other thread was on when it had used the round's page ([`SEEN`]), and when
/// it had seen the round's call return ([`ACKED`]): each stored before its counter.
static USED_ON: AtomicU64 = AtomicU64::new(0);
static ENDED_ON: AtomicU64 = AtomicU64::new(0);
/// The rounds in which the two threads were on different cores from before the range call
/// until after it had returned ([`crossed`]).
static CROSSED: AtomicU64 = AtomicU64::new(0);
/// The job's handle and a port's, for the other thread's copies.
static JOB: AtomicU64 = AtomicU64::new(0);
static PORT: AtomicU64 = AtomicU64::new(0);

fn peek(addr: u64) -> u8 {
    // SAFETY: callers pass an address inside a live readable mapping (or mean to fault).
    unsafe { core::ptr::read_volatile(addr as *const u8) }
}

fn poke(addr: u64, value: u8) {
    // SAFETY: callers pass an address inside a live writable mapping (or mean to fault).
    unsafe { core::ptr::write_volatile(addr as *mut u8, value) }
}

/// Notes that check `n` failed in the other thread (the first one stays).
fn fail(n: u64) {
    // SeqCst as everything here: a test's flags, where the order must be plain.
    let _ = FAILED.compare_exchange(0, n, Ordering::SeqCst, Ordering::SeqCst);
}

/// Waits (spinning, so that the thread stays on its core) until `flag` is set; whether it
/// was in time.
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

/// Waits (spinning) until `counter` is `value`; whether it was in time.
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

/// The mark of round `round`: never 0, and never the mark of the round before.
fn mark(round: u64) -> u8 {
    (round % 251) as u8 + 1
}

/// Has the kernel copy a packet from `addr`, on this thread's core, with no walk of the
/// page tables first: 0 if the copy went through (the packet it queued is taken out
/// again), `Fault` if the page is not there.
fn copy_from(addr: u64) -> i64 {
    let port = Handle(PORT.load(Ordering::SeqCst));
    let result = port_queue_raw(port, addr);
    if result == 0 && port_wait(port, 0).is_err() {
        fail(50);
    }
    result
}

/// Has the kernel copy to `addr`, on this thread's core, with no walk of the page tables
/// first (the job's usage, less than [`MARK_AT`] bytes): 0 if the copy went through,
/// `Fault` if the page is not there or not writable.
fn copy_to(addr: u64) -> i64 {
    job_usage_raw(Handle(JOB.load(Ordering::SeqCst)), addr)
}

/// Has `copy` (one of the two above) run on the page over and over until this round's call
/// has returned: it goes through or is `Fault`, never through again after a `Fault`
/// (`n`), and never through once the call has returned (`n + 1`).
fn copies_until_returned(round: u64, copy: fn(u64) -> i64, n: u64) {
    let mut gone = false;
    while STEP.load(Ordering::SeqCst) != 2 * round + 2 {
        match copy(A) {
            0 if gone => fail(n),
            0 => {
                THROUGH.fetch_add(1, Ordering::SeqCst);
            }
            FAULT => {
                if !gone && STEP.load(Ordering::SeqCst) != 2 * round + 2 {
                    EARLY.fetch_add(1, Ordering::SeqCst);
                }
                gone = true;
            }
            _ => fail(n),
        }
    }
    // The call has returned: no core reaches the page as it was.
    if copy(A) != FAULT {
        fail(n + 1);
    }
}

/// The other thread notes its core and then says the round's page is used: this core
/// holds the translation.
fn seen(round: u64) {
    USED_ON.store(u64::from(cpu_current()), Ordering::SeqCst);
    SEEN.store(round + 1, Ordering::SeqCst);
}

/// The other thread notes its core and then says the round is finished.
fn acked(round: u64) {
    ENDED_ON.store(u64::from(cpu_current()), Ordering::SeqCst);
    ACKED.store(round + 1, Ordering::SeqCst);
}

/// This thread's range call of a round, `call`, between two readings of its core: what the
/// call returned and the core, if it was one core both times.
fn on_one_core<T>(call: impl FnOnce() -> T) -> (T, Option<u32>) {
    let before = cpu_current();
    let result = call();
    (result, (cpu_current() == before).then_some(before))
}

/// Counts the round as crossed if this thread made its call on `core` and the other thread
/// was on one other core throughout (it has acknowledged the round, so both its notes are
/// this round's).
fn crossed(core: Option<u32>) {
    let (used, ended) = (
        USED_ON.load(Ordering::SeqCst),
        ENDED_ON.load(Ordering::SeqCst),
    );
    if core.is_some_and(|core| used == ended && used != u64::from(core)) {
        CROSSED.fetch_add(1, Ordering::SeqCst);
    }
}

/// The other thread's start: settles its stack and says so.
fn settle() {
    touch_stack(REACH);
    READY.store(true, Ordering::SeqCst);
}

/// The other thread's end in the modes that end in a fault: waits for [`LAST`], then
/// leaves the process to `last`, which must not return.
fn last_access(last: fn()) -> ! {
    if wait_set(&LAST) {
        last();
        // It went through.
        fail(98);
    }
    thread_exit(1)
}

/// The other thread of [`unmap`].
extern "C" fn unmap_reader(_: usize) -> ! {
    settle();
    for round in 0..ROUNDS {
        if !wait_for(&STEP, 2 * round + 1) {
            fail(60);
        }
        // Its own read: this core holds the page's translation from here on.
        if peek(A + MARK_AT) != mark(round) {
            fail(61);
        }
        seen(round);
        copies_until_returned(round, copy_from, 62);
        acked(round);
    }
    last_access(|| {
        let _ = core::hint::black_box(peek(A));
    })
}

/// This thread maps a page, writes a mark and unmaps the page, [`ROUNDS`] times; the other
/// thread, which has just read the mark, has the kernel read the page meanwhile.
fn unmap(log: Option<Handle>) -> i64 {
    let Ok(v) = vmo_create(PAGE) else {
        return 10;
    };
    let Ok(helper) = spawn_thread(STACK, unmap_reader, 0) else {
        return 11;
    };
    check!(12, wait_set(&READY));
    for round in 0..ROUNDS {
        check!(13, vmo_map_range(v, A, 0, PAGE, MAP_WRITE) == Ok(()));
        poke(A + MARK_AT, mark(round));
        STEP.store(2 * round + 1, Ordering::SeqCst);
        check!(14, wait_for(&SEEN, round + 1));
        let (unmapped, core) = on_one_core(|| vm_unmap(A, PAGE));
        check!(15, unmapped == Ok(()));
        STEP.store(2 * round + 2, Ordering::SeqCst);
        check!(16, wait_for(&ACKED, round + 1));
        crossed(core);
        let failed = FAILED.load(Ordering::SeqCst);
        check!(failed as i64, failed == 0);
    }
    check!(97, raced(log));
    held(log, "range_race: unmap held\n");
    LAST.store(true, Ordering::SeqCst);
    // The other thread's read of the unmapped page kills the process.
    let _ = helper.join();
    98
}

/// The other thread of [`replace`]: reads the page itself the whole time.
extern "C" fn replace_reader(_: usize) -> ! {
    settle();
    for round in 0..ROUNDS {
        if !wait_for(&STEP, 2 * round + 1) {
            fail(70);
        }
        // The page is the old object's (`mark`), then the new one's (`!mark`), never
        // missing and never the old one's again.
        let (old, new) = (mark(round), !mark(round));
        if peek(A + MARK_AT) != old {
            fail(71);
        }
        seen(round);
        let mut replaced = false;
        while STEP.load(Ordering::SeqCst) != 2 * round + 2 {
            let now = peek(A + MARK_AT);
            if now == new {
                if !replaced && STEP.load(Ordering::SeqCst) != 2 * round + 2 {
                    EARLY.fetch_add(1, Ordering::SeqCst);
                }
                replaced = true;
            } else if now != old || replaced {
                fail(72);
            } else {
                THROUGH.fetch_add(1, Ordering::SeqCst);
            }
        }
        // The call has returned: no core reaches the old page any more.
        if peek(A + MARK_AT) != new || copy_from(A) != 0 {
            fail(73);
        }
        acked(round);
    }
    thread_exit(0)
}

/// This thread maps one object's page, then replaces it with another object's,
/// [`ROUNDS`] times, turn about; the other thread reads the page the whole time.
fn replace(log: Option<Handle>) -> i64 {
    let (Ok(x), Ok(y)) = (vmo_create(PAGE), vmo_create(PAGE)) else {
        return 20;
    };
    let Ok(helper) = spawn_thread(STACK, replace_reader, 0) else {
        return 21;
    };
    check!(22, wait_set(&READY));
    check!(23, vmo_map_range(x, A, 0, PAGE, 0) == Ok(()));
    for round in 0..ROUNDS {
        // The object that is mapped now, and the one that replaces it.
        let (old, new) = if round % 2 == 0 { (x, y) } else { (y, x) };
        check!(24, vmo_write(old, MARK_AT, &[mark(round)]) == Ok(()));
        check!(25, vmo_write(new, MARK_AT, &[!mark(round)]) == Ok(()));
        STEP.store(2 * round + 1, Ordering::SeqCst);
        check!(26, wait_for(&SEEN, round + 1));
        let (replaced, core) = on_one_core(|| vmo_map_range(new, A, 0, PAGE, MAP_REPLACE));
        check!(27, replaced == Ok(()));
        STEP.store(2 * round + 2, Ordering::SeqCst);
        check!(28, wait_for(&ACKED, round + 1));
        crossed(core);
        let failed = FAILED.load(Ordering::SeqCst);
        check!(failed as i64, failed == 0);
    }
    check!(29, helper.join().is_ok_and(|s| s.code == 0));
    check!(97, raced(log));
    held(log, "range_race: replace held\n");
    0
}

/// The other thread of [`protect`].
extern "C" fn protect_writer(_: usize) -> ! {
    settle();
    for round in 0..ROUNDS {
        if !wait_for(&STEP, 2 * round + 1) {
            fail(80);
        }
        // Its own write: this core holds a writable translation of the page from here on.
        poke(A + MARK_AT + 1, mark(round));
        if peek(A + MARK_AT) != mark(round) {
            fail(81);
        }
        seen(round);
        copies_until_returned(round, copy_to, 82);
        // It still reads, and holds what was written before the call.
        if peek(A + MARK_AT) != mark(round) || peek(A + MARK_AT + 1) != mark(round) {
            fail(84);
        }
        if copy_from(A) != 0 {
            fail(85);
        }
        acked(round);
    }
    last_access(|| poke(A, 1))
}

/// This thread maps a page writable (a new mapping each round: nothing gives write back),
/// writes a mark and protects the page, [`ROUNDS`] times; the other thread, which has just
/// written the page, has the kernel write it meanwhile.
fn protect(log: Option<Handle>) -> i64 {
    let Ok(v) = vmo_create(PAGE) else {
        return 30;
    };
    let Ok(helper) = spawn_thread(STACK, protect_writer, 0) else {
        return 31;
    };
    check!(32, wait_set(&READY));
    for round in 0..ROUNDS {
        check!(
            33,
            vmo_map_range(v, A, 0, PAGE, MAP_REPLACE | MAP_WRITE) == Ok(())
        );
        poke(A + MARK_AT, mark(round));
        STEP.store(2 * round + 1, Ordering::SeqCst);
        check!(34, wait_for(&SEEN, round + 1));
        let (protected, core) = on_one_core(|| vm_protect(A, PAGE));
        check!(35, protected == Ok(()));
        STEP.store(2 * round + 2, Ordering::SeqCst);
        check!(36, wait_for(&ACKED, round + 1));
        crossed(core);
        let failed = FAILED.load(Ordering::SeqCst);
        check!(failed as i64, failed == 0);
    }
    check!(97, raced(log));
    held(log, "range_race: protect held\n");
    LAST.store(true, Ordering::SeqCst);
    // The other thread's write to the protected page kills the process.
    let _ = helper.join();
    98
}

/// Logs that every round held.
fn held(log: Option<Handle>, line: &str) {
    if let Some(log) = log {
        let _ = debug_write(log, line);
    }
}

/// Logs how the threads raced: the copies (or reads) that went through while a call was
/// under way, the rounds in which the other thread saw the change before the call had
/// returned, and the rounds in which the two threads were on different cores. Whether any
/// round was: if none, the run raced nothing, and says so.
fn raced(log: Option<Handle>) -> bool {
    let crossed = CROSSED.load(Ordering::SeqCst) > 0;
    let Some(log) = log else {
        return crossed;
    };
    let mut text = [0u8; 96];
    let mut at = 0;
    let mut put = |bytes: &[u8]| {
        for &b in bytes {
            if at < text.len() {
                text[at] = b;
                at += 1;
            }
        }
    };
    put(b"range_race: ");
    for (count, what) in [
        (&THROUGH, &b" through, "[..]),
        (&EARLY, &b" early, "[..]),
        (&CROSSED, &b" crossed\n"[..]),
    ] {
        let mut digits = [0u8; 20];
        let mut n = count.load(Ordering::SeqCst);
        let mut i = digits.len();
        loop {
            i -= 1;
            digits[i] = b'0' + (n % 10) as u8;
            n /= 10;
            if n == 0 {
                break;
            }
        }
        put(&digits[i..]);
        put(what);
    }
    if let Ok(text) = core::str::from_utf8(&text[..at]) {
        let _ = debug_write(log, text);
    }
    if !crossed {
        let _ = debug_write(
            log,
            "range_race: the two threads were never on different cores: nothing raced\n",
        );
    }
    crossed
}

#[unsafe(no_mangle)]
fn main() -> i64 {
    touch_stack(REACH);
    let mut boot = bootstrap();
    let Some(job) = boot.take("job") else {
        return 1;
    };
    JOB.store(job.0, Ordering::SeqCst);
    let Ok(port) = port_create() else {
        return 2;
    };
    PORT.store(port.0, Ordering::SeqCst);
    let log = boot.take("debug_log");
    if boot.take("unmap").is_some() {
        return unmap(log);
    }
    if boot.take("replace").is_some() {
        return replace(log);
    }
    if boot.take("protect").is_some() {
        return protect(log);
    }
    3
}
