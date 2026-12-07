//! Exercises futexes through the system calls, and the `sumi_rt::sync::Mutex` built on them.
//! What it does depends on the names its bootstrap passes (the kernel tests start it in each
//! way):
//! - `rules` and `ctl`: the rules ([`rules`]). Exits with 0 if every rule held, otherwise with
//!   the number of the first check that failed.
//! - `mutex` and `ctl`: four threads add to a counter under a mutex ([`mutex`]).
//! - `pingpong` and `ctl`: two threads hand a turn back and forth through two futex words
//!   ([`pingpong`]).
//! - `kill` and `ctl`: three threads block in `futex_wait` until the process is killed
//!   ([`kill`]).
//!
//! Every mode reports to the kernel test through `ctl`.
#![no_std]
#![no_main]

use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use sumi_rt::sync::Mutex;
use sumi_rt::{
    Error, Handle, MsgInfo, ProcessStatus, STATUS_EXITED, ThreadHandle, WAIT_FOREVER, bootstrap,
    channel_read_blocking, channel_write, clock_get, cpu_current, deadline_after, futex_wait,
    futex_wait_raw, futex_wake, futex_wake_raw, spawn_thread, thread_exit, wait_one, yield_now,
};

macro_rules! check {
    ($n:expr, $cond:expr) => {
        if !$cond {
            return $n;
        }
    };
}

/// Every thread's stack.
const STACK: u64 = 16 << 10;
/// The top of user space: no user address is at or above it.
const USER_TOP: u64 = 0x0000_8000_0000_0000;
/// An aligned user address nothing is mapped at.
const UNMAPPED: u64 = 0x7000_0000_0000;
const MS: u64 = 1_000_000;
const SECOND: u64 = 1_000_000_000;

#[unsafe(no_mangle)]
fn main() -> i64 {
    let mut boot = bootstrap();
    // For the panic handler.
    let _ = boot.take("debug_log");
    let Some(ctl) = boot.take("ctl") else {
        return 100;
    };
    if boot.take("rules").is_some() {
        rules(ctl)
    } else if boot.take("mutex").is_some() {
        mutex(ctl)
    } else if boot.take("pingpong").is_some() {
        pingpong(ctl)
    } else if boot.take("kill").is_some() {
        kill(ctl)
    } else {
        100
    }
}

/// How a thread that called `thread_exit(code)` stands.
fn exited(code: i64) -> ProcessStatus {
    ProcessStatus {
        state: STATUS_EXITED,
        code,
        vector: 0,
    }
}

/// Waits for the kernel test's next message on `ctl`.
fn receive(ctl: Handle) -> bool {
    let mut buf = [0u8; 8];
    let mut info = MsgInfo::default();
    channel_read_blocking(ctl, &mut buf, &mut [], &mut info).is_ok()
}

/// Sends the kernel test `tag` followed by the addresses of `words`.
fn report(ctl: Handle, tag: &[u8; 8], words: &[&AtomicU32]) -> bool {
    let mut buf = [0u8; 8 + 3 * 8];
    buf[..8].copy_from_slice(tag);
    for (i, word) in words.iter().enumerate() {
        let addr = word.as_ptr() as u64;
        buf[8 + 8 * i..16 + 8 * i].copy_from_slice(&addr.to_le_bytes());
    }
    channel_write(ctl, &buf[..8 + 8 * words.len()], &[]).is_ok()
}

/// The word [`rules`] checks values against.
static WORD: AtomicU32 = AtomicU32::new(5);
/// The word the three waiters of [`rules`] wait on (while it holds 0).
static GATE: AtomicU32 = AtomicU32::new(0);
/// A word nobody waits on.
static OTHER: AtomicU32 = AtomicU32::new(0);
/// How many of the three waiters have returned from `futex_wait` and noted their index.
static WOKEN: AtomicU32 = AtomicU32::new(0);
/// The next free slot of [`WOKEN_ORDER`]; a waiter takes one before it counts in [`WOKEN`].
static WOKEN_SLOT: AtomicU32 = AtomicU32::new(0);
/// The index of each waiter in the order they returned from `futex_wait` (`u32::MAX`: none
/// yet).
static WOKEN_ORDER: [AtomicU32; 3] = [const { AtomicU32::new(u32::MAX) }; 3];

/// Waiter `index` of the three of [`rules`]: waits on [`GATE`] while it holds 0 (at most
/// 30 s), then notes its index in [`WOKEN_ORDER`]; exits with 0 once woken, else with 1.
extern "C" fn gate_waiter(index: usize) -> ! {
    let woke = futex_wait(&GATE, 0, deadline_after(30 * SECOND));
    // The index is stored before the waiter counts as woken: once `WOKEN` reaches 2 (the
    // third still blocked), slots 0 and 1 are both filled.
    let slot = WOKEN_SLOT.fetch_add(1, Ordering::SeqCst) as usize;
    WOKEN_ORDER[slot].store(index as u32, Ordering::SeqCst);
    WOKEN.fetch_add(1, Ordering::SeqCst);
    thread_exit(if woke.is_ok() { 0 } else { 1 })
}

/// The rules: a wait whose word does not hold the value returns `ValueChanged`; bad
/// addresses are `Invalid` or `Fault`; a deadline ends a wait with `TimedOut`; a wake with
/// no waiter wakes none; and a wake wakes at most `count` waiters, oldest first, leaving the
/// rest blocked.
fn rules(ctl: Handle) -> i64 {
    let word = WORD.as_ptr() as u64;
    check!(
        1,
        futex_wait(&WORD, 6, WAIT_FOREVER) == Err(Error::ValueChanged)
    );
    check!(2, futex_wait(&WORD, 6, 0) == Err(Error::ValueChanged));
    // Misaligned, at the top of user space, or above it: `Invalid`, before anything is read.
    for (n, addr) in [
        (3, word + 1),
        (4, word + 2),
        (5, USER_TOP),
        (6, u64::MAX - 3),
    ] {
        check!(
            n,
            futex_wait_raw(addr, 5, WAIT_FOREVER) == Error::Invalid as i64
        );
        check!(10 + n, futex_wake_raw(addr, 1) == Error::Invalid as i64);
    }
    // `expected` must fit 32 bits.
    check!(
        17,
        futex_wait_raw(word, (1 << 32) | 5, WAIT_FOREVER) == Error::Invalid as i64
    );
    // Nothing mapped there: `Fault`. A wake reads no memory, and finds no waiter.
    check!(
        18,
        futex_wait_raw(UNMAPPED, 0, WAIT_FOREVER) == Error::Fault as i64
    );
    check!(19, futex_wake_raw(UNMAPPED, 1) == 0);
    // A deadline 20 ms ahead: `TimedOut`, once it has passed.
    let deadline = deadline_after(20 * MS);
    check!(20, futex_wait(&WORD, 5, deadline) == Err(Error::TimedOut));
    check!(21, clock_get() >= deadline);
    // A deadline already past checks once.
    check!(22, futex_wait(&WORD, 5, 0) == Err(Error::TimedOut));
    // No waiter: nothing to wake.
    check!(23, futex_wake(&WORD, 10) == Ok(0));
    check!(24, futex_wake(&WORD, 0) == Ok(0));

    // Three waiters on GATE, started one at a time: the kernel test tells us once it sees
    // each one blocked, so they block (and are queued) in index order.
    check!(31, report(ctl, b"waiting\0", &[&GATE]));
    let mut waiters = [ThreadHandle(Handle(0)); 3];
    for (index, waiter) in waiters.iter_mut().enumerate() {
        match spawn_thread(STACK, gate_waiter, index) {
            Ok(h) => *waiter = h,
            Err(_) => return 30,
        }
        check!(32, receive(ctl));
    }
    // A wake of another word, or of none, wakes nobody.
    check!(33, futex_wake(&OTHER, 3) == Ok(0));
    check!(34, futex_wake(&GATE, 0) == Ok(0));
    check!(35, futex_wake(&GATE, 2) == Ok(2));
    let deadline = deadline_after(10 * SECOND);
    while WOKEN.load(Ordering::SeqCst) < 2 {
        check!(36, clock_get() < deadline);
        yield_now();
    }
    // The third stays blocked.
    check!(
        37,
        wait_one(ctl, 0, deadline_after(20 * MS)) == Err(Error::TimedOut)
    );
    check!(38, WOKEN.load(Ordering::SeqCst) == 2);
    // Oldest first: the two woken are waiters 0 and 1 (in either order: they may run in
    // either order once woken), never 2.
    let first_two = [&WOKEN_ORDER[0], &WOKEN_ORDER[1]].map(|w| w.load(Ordering::SeqCst));
    check!(43, first_two == [0, 1] || first_two == [1, 0]);
    check!(39, futex_wake(&GATE, 1) == Ok(1));
    for waiter in waiters {
        check!(40, waiter.join() == Ok(exited(0)));
    }
    check!(41, WOKEN.load(Ordering::SeqCst) == 3);
    check!(44, WOKEN_ORDER[2].load(Ordering::SeqCst) == 2);
    check!(42, futex_wake(&GATE, 1) == Ok(0));
    0
}

/// Threads of [`mutex`], and the increments each makes.
const ADDERS: usize = 4;
const INCREMENTS: u64 = 20_000;
/// The counter [`mutex`]'s threads add to.
static COUNTER: Mutex<u64> = Mutex::new(0);
/// The cores [`mutex`]'s threads were seen on, a bit per core.
static CORES: AtomicU64 = AtomicU64::new(0);
/// How many adders have started.
static ADDERS_STARTED: AtomicU32 = AtomicU32::new(0);

/// One adder of [`mutex`]: [`INCREMENTS`] increments of [`COUNTER`], each under the lock,
/// noting the cores it runs on.
///
/// It counts only once every adder has started (or 10 s have passed), yielding until then: the
/// adders contend for the lock at once, and while one waits its core stays busy, so the next
/// adder is placed on another core. Without that, an adder could finish before the next one
/// is made, and each new one would go to the same idle core.
extern "C" fn adder(_: usize) -> ! {
    ADDERS_STARTED.fetch_add(1, Ordering::SeqCst);
    let until = deadline_after(10 * SECOND);
    while ADDERS_STARTED.load(Ordering::SeqCst) < ADDERS as u32 && clock_get() < until {
        yield_now();
    }
    let mut cores = 0u64;
    for i in 0..INCREMENTS {
        let mut counter = COUNTER.lock();
        // A read and a write, not one atomic step: two threads in here at once lose updates.
        // SAFETY: the guard gives this thread the only access to the counter.
        unsafe {
            let value = core::ptr::read_volatile(&raw const *counter);
            core::ptr::write_volatile(&raw mut *counter, value + 1);
        }
        drop(counter);
        if i % 256 == 0 {
            cores |= 1 << cpu_current();
        }
    }
    CORES.fetch_or(cores, Ordering::SeqCst);
    thread_exit(0)
}

/// Four threads add to [`COUNTER`] under its mutex; once all have ended, sends the kernel test
/// the counter and the cores the threads were seen on (two `u64`s).
fn mutex(ctl: Handle) -> i64 {
    let mut adders = [ThreadHandle(Handle(0)); ADDERS];
    for a in &mut adders {
        match spawn_thread(STACK, adder, 0) {
            Ok(h) => *a = h,
            Err(_) => return 1,
        }
    }
    for a in adders {
        check!(2, a.join() == Ok(exited(0)));
    }
    let mut out = [0u8; 16];
    out[..8].copy_from_slice(&COUNTER.lock().to_le_bytes());
    out[8..].copy_from_slice(&CORES.load(Ordering::SeqCst).to_le_bytes());
    check!(3, channel_write(ctl, &out, &[]) == Ok(()));
    0
}

/// Turns of [`pingpong`].
const ROUNDS: u32 = 5000;
/// Turn `i` begins when [`PING`] becomes `i`, and ends when [`PONG`] does.
static PING: AtomicU32 = AtomicU32::new(0);
static PONG: AtomicU32 = AtomicU32::new(0);
/// When [`pingpong`] gives up: every wait's deadline.
static GIVE_UP: AtomicU64 = AtomicU64::new(0);
/// `futex_wait`s of [`pingpong`] that blocked and were woken, and that found the word
/// changed already.
static WOKEN_WAITS: AtomicU64 = AtomicU64::new(0);
static CHANGED_WAITS: AtomicU64 = AtomicU64::new(0);
/// The cores [`pingpong`]'s two threads were seen on (a bit per core), each.
static PING_CORES: AtomicU64 = AtomicU64::new(0);
static PONG_CORES: AtomicU64 = AtomicU64::new(0);

/// Waits until `word` holds `next`, while it holds `next - 1`. 0, or the number of what went
/// wrong: the word held something else, or the wait timed out (a lost wakeup) or failed.
fn await_turn(word: &AtomicU32, next: u32) -> i64 {
    loop {
        let now = word.load(Ordering::SeqCst);
        if now == next {
            return 0;
        }
        if now != next - 1 {
            return 1;
        }
        match futex_wait(word, next - 1, GIVE_UP.load(Ordering::SeqCst)) {
            Ok(()) => WOKEN_WAITS.fetch_add(1, Ordering::SeqCst),
            Err(Error::ValueChanged) => CHANGED_WAITS.fetch_add(1, Ordering::SeqCst),
            Err(Error::TimedOut) => return 2,
            Err(_) => return 3,
        };
    }
}

/// Sets `word` to `value` and wakes its waiter.
fn pass_turn(word: &AtomicU32, value: u32) -> bool {
    word.store(value, Ordering::SeqCst);
    futex_wake(word, 1).is_ok()
}

/// The second thread of [`pingpong`]: answers each turn on [`PING`] on [`PONG`]. Exits with
/// 0, or 10 + what [`await_turn`] reported, or 20 if a wake failed.
extern "C" fn ponger(_: usize) -> ! {
    for i in 1..=ROUNDS {
        let failed = await_turn(&PING, i);
        if failed != 0 {
            thread_exit(10 + failed);
        }
        if !pass_turn(&PONG, i) {
            thread_exit(20);
        }
        if i % 64 == 0 {
            PONG_CORES.fetch_or(1 << cpu_current(), Ordering::SeqCst);
        }
    }
    thread_exit(0)
}

/// Two threads pass a turn back and forth [`ROUNDS`] times: each sets a word, then wakes it;
/// the other waits while the word holds its old value. A wakeup lost between a waiter's check
/// and its block leaves both waiting until the 60 s deadline, which fails the test. Sends the
/// kernel test the waits that were woken, the waits that found the word changed, and the cores
/// each thread was seen on (four `u64`s).
fn pingpong(ctl: Handle) -> i64 {
    GIVE_UP.store(deadline_after(60 * SECOND), Ordering::SeqCst);
    let Ok(pong) = spawn_thread(STACK, ponger, 0) else {
        return 1;
    };
    for i in 1..=ROUNDS {
        check!(2, pass_turn(&PING, i));
        let failed = await_turn(&PONG, i);
        check!(10 + failed, failed == 0);
        if i % 64 == 0 {
            PING_CORES.fetch_or(1 << cpu_current(), Ordering::SeqCst);
        }
    }
    check!(4, pong.join() == Ok(exited(0)));
    check!(5, clock_get() < GIVE_UP.load(Ordering::SeqCst));
    let report = [&WOKEN_WAITS, &CHANGED_WAITS, &PING_CORES, &PONG_CORES];
    let mut out = [0u8; 32];
    for (chunk, value) in out.as_chunks_mut::<8>().0.iter_mut().zip(report) {
        *chunk = value.load(Ordering::SeqCst).to_le_bytes();
    }
    check!(6, channel_write(ctl, &out, &[]) == Ok(()));
    0
}

/// The words [`kill`]'s threads wait on: one without a deadline, one with a deadline a minute
/// away, and the main thread's.
static FOREVER: AtomicU32 = AtomicU32::new(0);
static LONG: AtomicU32 = AtomicU32::new(0);
static MAIN: AtomicU32 = AtomicU32::new(0);

extern "C" fn wait_forever(_: usize) -> ! {
    let _ = futex_wait(&FOREVER, 0, WAIT_FOREVER);
    thread_exit(1)
}

extern "C" fn wait_long(_: usize) -> ! {
    let _ = futex_wait(&LONG, 0, deadline_after(60 * SECOND));
    thread_exit(1)
}

/// Three threads block in `futex_wait` (after telling the kernel test the words' addresses)
/// until the process is killed. Returns 1 if the main thread's wait ever ends.
fn kill(ctl: Handle) -> i64 {
    if spawn_thread(STACK, wait_forever, 0).is_err() || spawn_thread(STACK, wait_long, 0).is_err() {
        return 2;
    }
    check!(3, report(ctl, b"waiting\0", &[&FOREVER, &LONG, &MAIN]));
    let _ = futex_wait(&MAIN, 0, WAIT_FOREVER);
    1
}
