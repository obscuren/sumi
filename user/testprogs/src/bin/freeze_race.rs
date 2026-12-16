//! Races `vmo_freeze` against a writable `vmo_map` of the same object, on two cores (phase 7.8
//! Task 3; invariant M15), for the kernel tests. Each round makes a fresh object holding a
//! `ret`; then this thread maps it writable while the other thread freezes it, both let go
//! at the same instant. Exactly one wins, never both and never neither: either the mapping
//! went through (and a store through it reads back) and the freeze was `Busy`, or the freeze
//! went through (and its handle maps executable, and the `ret` there runs) and the mapping
//! was `Invalid`. Its bootstrap passes `code` (the code authority) and optionally
//! `debug_log`.
//!
//! A round is a race only if the two threads are on different cores, so each counts the
//! rounds in which they were, by `cpu_current`: each thread reads its core just before its
//! call and just after it has returned, and the round is *crossed* if each read one core both
//! times and the two cores differ. The counts are logged (`N mapped, M frozen, K crossed`),
//! and a run with no crossed round fails (97): it raced nothing.
//!
//! Exits with the number of the first check that failed; 97 if no round was crossed.
#![no_std]
#![no_main]

use core::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};

use sumi_rt::{
    Error, Handle, MAP_EXEC, MAP_WRITE, bootstrap, clock_get, cpu_current, debug_write,
    handle_close, spawn_thread, thread_exit, touch_stack, vmo_create, vmo_freeze, vmo_map,
    vmo_read, vmo_unmap, vmo_write,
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
/// Where this thread maps the object writable, and where the frozen handle is mapped
/// executable (below the program's image, which is at 1 TiB or above).
const A: u64 = 0x1000_0000;
const X: u64 = 0x2000_0000;
/// How long a wait for the other thread may take.
const PATIENCE_NS: u64 = 60_000_000_000;
/// What each thread touches of its stack before it starts: more than it reaches afterwards.
const REACH: usize = 8 << 10;
/// The rounds.
const ROUNDS: u64 = 200;
/// `ret`, at the start of each round's object.
#[cfg(target_arch = "x86_64")]
const RET: &[u8] = &[0xc3];
#[cfg(target_arch = "aarch64")]
const RET: &[u8] = &0xd65f03c0u32.to_le_bytes();

/// The code authority's handle, for the other thread.
static CODE: AtomicU64 = AtomicU64::new(0);
/// The round's object, for the other thread.
static OBJECT: AtomicU64 = AtomicU64::new(0);
/// Set once the other thread has settled.
static READY: AtomicBool = AtomicBool::new(false);
/// `round + 1` once the other thread is waiting at the start line of round `round`.
static ARMED: AtomicU64 = AtomicU64::new(0);
/// `round + 1` once this thread lets both go in round `round`.
static GO: AtomicU64 = AtomicU64::new(0);
/// `round + 1` once the other thread's freeze of round `round` has returned.
static DONE: AtomicU64 = AtomicU64::new(0);
/// What the other thread's freeze returned: the new handle, or the negative error.
static FROZE: AtomicI64 = AtomicI64::new(0);
/// The core the other thread was on before and after its call, if it was one ([`u64::MAX`]
/// if it moved).
static ITS_CORE: AtomicU64 = AtomicU64::new(0);
/// The rounds each call won, and the rounds that crossed.
static MAPPED: AtomicU64 = AtomicU64::new(0);
static FROZEN: AtomicU64 = AtomicU64::new(0);
static CROSSED: AtomicU64 = AtomicU64::new(0);

/// Waits (spinning, so that the thread stays on its core) until `counter` is `value`;
/// whether it was in time.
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

/// `call` between two readings of the thread's core: its result, and the core if it was
/// one core both times.
fn on_one_core<T>(call: impl FnOnce() -> T) -> (T, Option<u32>) {
    let before = cpu_current();
    let result = call();
    (result, (cpu_current() == before).then_some(before))
}

fn poke(addr: u64, value: u8) {
    // SAFETY: callers pass an address inside a live writable mapping.
    unsafe { core::ptr::write_volatile(addr as *mut u8, value) }
}

/// Calls the code at `addr`: a `ret` in a live executable mapping.
fn call(addr: u64) {
    // SAFETY: callers pass the address of a `ret` instruction in a live executable mapping,
    // which returns at once and touches nothing.
    let f: extern "C" fn() = unsafe { core::mem::transmute(addr as *const ()) };
    f();
}

/// The other thread: freezes each round's object the moment it is let go.
extern "C" fn freezer(_: usize) -> ! {
    touch_stack(REACH);
    READY.store(true, Ordering::SeqCst);
    let code = Handle(CODE.load(Ordering::SeqCst));
    for round in 0..ROUNDS {
        ARMED.store(round + 1, Ordering::SeqCst);
        if !wait_for(&GO, round + 1) {
            thread_exit(1);
        }
        let vmo = Handle(OBJECT.load(Ordering::SeqCst));
        let (result, core) = on_one_core(|| vmo_freeze(code, vmo));
        FROZE.store(
            match result {
                Ok(h) => h.0 as i64,
                Err(e) => e as i64,
            },
            Ordering::SeqCst,
        );
        ITS_CORE.store(core.map_or(u64::MAX, u64::from), Ordering::SeqCst);
        DONE.store(round + 1, Ordering::SeqCst);
    }
    thread_exit(0)
}

/// One round: a fresh object, mapped writable here while the other thread freezes it.
fn round(round: u64) -> i64 {
    let Ok(vmo) = vmo_create(PAGE) else {
        return 10;
    };
    check!(11, vmo_write(vmo, 0, RET) == Ok(()));
    OBJECT.store(vmo.0, Ordering::SeqCst);
    check!(12, wait_for(&ARMED, round + 1));
    GO.store(round + 1, Ordering::SeqCst);
    let (mapped, core) = on_one_core(|| vmo_map(vmo, A, MAP_WRITE));
    check!(13, wait_for(&DONE, round + 1));
    let froze = FROZE.load(Ordering::SeqCst);
    let its = ITS_CORE.load(Ordering::SeqCst);
    if core.is_some_and(|core| its != u64::MAX && its != u64::from(core)) {
        CROSSED.fetch_add(1, Ordering::SeqCst);
    }
    match (mapped, froze) {
        // The mapping won: the freeze saw it and was refused; a store goes through.
        (Ok(at), f) if f == Error::Busy as i64 => {
            check!(14, at == A);
            poke(A + 1, 0x5a);
            let mut back = [0u8; 1];
            check!(15, vmo_read(vmo, 1, &mut back) == Ok(()));
            check!(16, back[0] == 0x5a);
            check!(17, vmo_unmap(A) == Ok(()));
            MAPPED.fetch_add(1, Ordering::SeqCst);
        }
        // The freeze won: the mapping was refused; the new handle maps executable and
        // the code there runs; nothing writes the object any more.
        (Err(Error::Invalid), f) if f > 0 => {
            let frozen = Handle(f as u64);
            check!(18, vmo_map(frozen, X, MAP_EXEC) == Ok(X));
            call(X);
            check!(19, vmo_unmap(X) == Ok(()));
            check!(20, vmo_write(vmo, 0, &[0]) == Err(Error::Invalid));
            check!(21, handle_close(frozen) == Ok(()));
            FROZEN.fetch_add(1, Ordering::SeqCst);
        }
        // Both, or neither, or anything else.
        (Ok(_), _) => return 30,
        (Err(_), f) if f > 0 => return 31,
        (Err(_), _) => return 32,
    }
    check!(40, handle_close(vmo) == Ok(()));
    0
}

/// Logs the counts; whether any round crossed.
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
    put(b"freeze_race: ");
    for (count, what) in [
        (&MAPPED, &b" mapped, "[..]),
        (&FROZEN, &b" frozen, "[..]),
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
            "freeze_race: the two threads were never on different cores: nothing raced\n",
        );
    }
    crossed
}

#[unsafe(no_mangle)]
fn main() -> i64 {
    touch_stack(REACH);
    let mut boot = bootstrap();
    let Some(code) = boot.take("code") else {
        return 1;
    };
    let log = boot.take("debug_log");
    CODE.store(code.0, Ordering::SeqCst);
    let Ok(helper) = spawn_thread(STACK, freezer, 0) else {
        return 2;
    };
    let deadline = clock_get() + PATIENCE_NS;
    while !READY.load(Ordering::SeqCst) {
        check!(3, clock_get() < deadline);
        core::hint::spin_loop();
    }
    for n in 0..ROUNDS {
        let failed = round(n);
        if failed != 0 {
            return failed;
        }
    }
    check!(4, helper.join().is_ok_and(|s| s.code == 0));
    check!(97, raced(log));
    if let Some(log) = log {
        let _ = debug_write(log, "freeze_race: held\n");
    }
    0
}
