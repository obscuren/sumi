//! One process of the thread storm, a kernel stress test of threads on every core at once
//! (`thread_storm_survives`). The test starts eight in a ring of channels; for [`STORM_NS`]
//! each runs four threads, which mix every kind of work across cores:
//! - the main thread starts victims (this program again, with `victim`) and kills them, some
//!   while they are still starting their threads, the rest once their threads run, spin,
//!   block in `futex_wait` and map and unmap memory ([`kill_a_victim`]);
//! - [`channel_worker`] writes numbered messages to `next` and reads `prev`'s, checking their
//!   order;
//! - [`thread_worker`] starts a child thread with `thread_create` and joins it, again and
//!   again, on one reused stack;
//! - [`map_worker`] maps, fills, checks and unmaps memory objects.
//!
//! All of them (and the children) add to one counter under a `sumi_rt::sync::Mutex`. Once
//! the time is up the main thread joins the workers, checks that the counter holds exactly
//! the additions made, logs what was done, and exits with 0.
//!
//! Bootstrap: `next`, `prev` (channel ends), `job` (where victims start), `elf` (this image)
//! and `debug_log`; or, for a victim, `victim` (a channel end it says `up` on).
//!
//! Exit codes, 0 if every check held:
//! - 1 a bootstrap handle is missing; 2 a worker did not start;
//! - 10–16 a victim went wrong ([`kill_a_victim`]);
//! - 30–35 [`channel_worker`], 40–44 [`thread_worker`], 50–56 [`map_worker`] (the worker's
//!   own exit code), 60 a worker was killed;
//! - 70 the counter is not the sum of the additions; 71 no message arrived, 72 no victim was
//!   killed, 73 no child thread was joined, 74 no memory object was mapped.
//!
//! A victim exits with 1 if it could not start its threads, and with 2 if it was not killed
//! within [`VICTIM_NS`].
#![no_std]
#![no_main]

use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use sumi_rt::sync::Mutex;
use sumi_rt::{
    Error, Handle, KILL_BY_MANAGE, MAP_WRITE, MsgInfo, ProcessStatus, SIG_EXITED, SIG_PEER_CLOSED,
    SIG_READABLE, STATUS_EXITED, STATUS_KILLED, ThreadHandle, bootstrap, channel_create,
    channel_read, channel_write, clock_get, deadline_after, debug_format, futex_wait, handle_close,
    process_kill, process_status, spawn, spawn_thread, thread_create, thread_exit, vmo_create,
    vmo_map, vmo_read, vmo_unmap, wait_one, yield_now,
};

const MS: u64 = 1_000_000;
const SECOND: u64 = 1_000_000_000;
/// How long the storm lasts.
const STORM_NS: u64 = 20 * SECOND;
/// The most rounds any loop makes, should the clock not move on.
const MAX_ROUNDS: u64 = 10_000_000;
/// How long the main thread waits for a victim's `up`, and for a killed victim to end.
const VICTIM_WAIT_NS: u64 = 5 * SECOND;
/// How long a victim lasts if nobody kills it.
const VICTIM_NS: u64 = 10 * SECOND;
/// Each worker's stack, and each child's.
const STACK: u64 = 16 << 10;
/// Where [`thread_worker`] maps its children's stack, and where [`map_worker`] (or a victim's
/// mapper) maps its memory objects: far from where `spawn_thread` maps stacks.
const CHILD_STACK_AT: u64 = 0x5100_0000_0000;
const MAP_AT: u64 = 0x5000_0000_0000;
/// The additions a child thread makes.
const CHILD_ADDS: u64 = 64;

/// When the storm ends (`clock_get` time).
static DEADLINE: AtomicU64 = AtomicU64::new(0);
/// The counter every thread adds to, under its lock.
static COUNTER: Mutex<u64> = Mutex::new(0);
/// The additions made to [`COUNTER`], counted outside the lock.
static ADDED: AtomicU64 = AtomicU64::new(0);
/// The channel ends of [`channel_worker`].
static NEXT: AtomicU64 = AtomicU64::new(0);
static PREV: AtomicU64 = AtomicU64::new(0);
/// What the workers did, for the log line and the final checks.
static RECEIVED: AtomicU64 = AtomicU64::new(0);
static JOINED: AtomicU64 = AtomicU64::new(0);
static MAPPED: AtomicU64 = AtomicU64::new(0);

/// Whether the storm (or a victim's life) still goes on.
fn going() -> bool {
    clock_get() < DEADLINE.load(Ordering::Relaxed)
}

/// Adds 1 to [`COUNTER`] `n` times, each under its lock.
fn add(n: u64) {
    for _ in 0..n {
        *COUNTER.lock() += 1;
    }
    // Relaxed: read only once every adder has been joined.
    ADDED.fetch_add(n, Ordering::Relaxed);
}

#[unsafe(no_mangle)]
fn main() -> i64 {
    let mut boot = bootstrap();
    if let Some(ctl) = boot.take("victim") {
        return victim(ctl);
    }
    let (Some(next), Some(prev), Some(job), Some(elf), Some(log)) = (
        boot.take("next"),
        boot.take("prev"),
        boot.take("job"),
        boot.take("elf"),
        boot.take("debug_log"),
    ) else {
        return 1;
    };
    DEADLINE.store(deadline_after(STORM_NS), Ordering::Relaxed);
    NEXT.store(next.0, Ordering::Relaxed);
    PREV.store(prev.0, Ordering::Relaxed);
    let mut workers = [ThreadHandle(Handle(0)); 3];
    let entries: [extern "C" fn(usize) -> !; 3] = [channel_worker, thread_worker, map_worker];
    for (w, entry) in workers.iter_mut().zip(entries) {
        match spawn_thread(STACK, entry, 0) {
            Ok(h) => *w = h,
            Err(_) => return 2,
        }
    }

    let mut victims = 0u64;
    while going() && victims < MAX_ROUNDS {
        // Every third victim is killed while it may still be starting its threads.
        if let Err(code) = kill_a_victim(job, elf, !victims.is_multiple_of(3)) {
            return code;
        }
        victims += 1;
        add(1);
    }

    for w in workers {
        match w.join() {
            Ok(ProcessStatus {
                state: STATUS_EXITED,
                code: 0,
                ..
            }) => {}
            Ok(ProcessStatus {
                state: STATUS_EXITED,
                code,
                ..
            }) => return code,
            _ => return 60,
        }
    }
    let total = *COUNTER.lock();
    let added = ADDED.load(Ordering::Relaxed);
    let (received, joined, mapped) = (
        RECEIVED.load(Ordering::Relaxed),
        JOINED.load(Ordering::Relaxed),
        MAPPED.load(Ordering::Relaxed),
    );
    let _ = debug_format(
        log,
        format_args!(
            "{victims} victims killed, {received} messages, {joined} threads joined, \
             {mapped} maps, counter {total}"
        ),
    );
    if total != added {
        return 70;
    }
    for (code, count) in [(71, received), (72, victims), (73, joined), (74, mapped)] {
        if count == 0 {
            return code;
        }
    }
    0
}

/// Starts a victim in `job` from the image `elf`, waits (at most [`VICTIM_WAIT_NS`]) for its
/// `up` if `after_up`, kills it and checks that it ends killed. Errors: 10 no channel, 11 it
/// did not start, 12 the kill failed, 13 it did not end in time, 14 its status could not be
/// read, 15 it ended but not killed by the kill, 16 a handle did not close.
fn kill_a_victim(job: Handle, elf: Handle, after_up: bool) -> Result<(), i64> {
    let (ours, theirs) = channel_create().map_err(|_| 10)?;
    let Ok((_, victim)) = spawn(
        job,
        elf,
        None,
        &[theirs],
        b"victim\0",
        "storm_victim",
        None,
        &[],
    ) else {
        let _ = handle_close(ours);
        let _ = handle_close(theirs);
        return Err(11);
    };
    if after_up {
        // Its threads run, spin, block or map once it has said `up` (or the wait ran out).
        let _ = wait_one(
            ours,
            SIG_READABLE | SIG_PEER_CLOSED,
            deadline_after(VICTIM_WAIT_NS),
        );
    }
    let result = process_kill(victim)
        .map_err(|_| 12)
        .and_then(|()| wait_one(victim, SIG_EXITED, deadline_after(VICTIM_WAIT_NS)).map_err(|_| 13))
        .and_then(|_| process_status(victim).map_err(|_| 14))
        .and_then(|status| {
            if status.state == STATUS_KILLED && status.vector == KILL_BY_MANAGE {
                Ok(())
            } else {
                Err(15)
            }
        });
    let closed = handle_close(victim).and(handle_close(ours));
    result?;
    closed.map_err(|_| 16)
}

/// Sends numbered messages to `next` and reads `prev`'s, which must come in order, until the
/// storm ends. A full queue is skipped (retried next round); a closed peer (its process ended
/// first) ends the writing or reading. Exits with 0; 30 a write failed, 31 a read failed, 32 a
/// message of the wrong size, 33 one out of order.
extern "C" fn channel_worker(_: usize) -> ! {
    let next = Handle(NEXT.load(Ordering::Relaxed));
    let prev = Handle(PREV.load(Ordering::Relaxed));
    let (mut sent, mut expected) = (0u64, 0u64);
    let (mut writing, mut reading) = (true, true);
    let mut rounds = 0u64;
    while going() && rounds < MAX_ROUNDS {
        rounds += 1;
        let mut moved = false;
        if writing {
            match channel_write(next, &sent.to_le_bytes(), &[]) {
                Ok(()) => {
                    sent += 1;
                    moved = true;
                }
                Err(Error::ShouldWait) => {}
                Err(Error::PeerClosed) => writing = false,
                Err(_) => thread_exit(30),
            }
        }
        while reading {
            let mut buf = [0u8; 8];
            let mut info = MsgInfo::default();
            match channel_read(prev, &mut buf, &mut [], &mut info) {
                Ok(()) if info.bytes != 8 || info.handles != 0 => thread_exit(32),
                Ok(()) if u64::from_le_bytes(buf) != expected => thread_exit(33),
                Ok(()) => {
                    expected += 1;
                    moved = true;
                }
                Err(Error::ShouldWait) => break,
                Err(Error::PeerClosed) => reading = false,
                Err(_) => thread_exit(31),
            }
        }
        if rounds.is_multiple_of(16) {
            add(1);
        }
        if !moved {
            // Both queues stuck for now: let the neighbours run (at most a millisecond).
            let _ = wait_one(prev, SIG_READABLE | SIG_PEER_CLOSED, deadline_after(MS));
        }
    }
    RECEIVED.store(expected, Ordering::Relaxed);
    thread_exit(0)
}

/// A child of [`thread_worker`]: adds [`CHILD_ADDS`] times and exits with `code`.
extern "C" fn child(code: usize) -> ! {
    add(CHILD_ADDS);
    thread_exit(code as i64)
}

/// Starts a child thread and joins it, again and again, until the storm ends. The children
/// share one stack, made here: each has ended (been joined) before the next starts on it.
/// Exits with 0; 40 no stack, 41 it could not be mapped, 42 a child did not start, 43 one did
/// not end with its own code, 44 the stack could not be unmapped.
extern "C" fn thread_worker(_: usize) -> ! {
    let Ok(stack) = vmo_create(STACK) else {
        thread_exit(40)
    };
    let mapped = vmo_map(stack, CHILD_STACK_AT, MAP_WRITE);
    // The mapping holds the object.
    let _ = handle_close(stack);
    if mapped.is_err() {
        thread_exit(41);
    }
    let mut joined = 0u64;
    while going() && joined < MAX_ROUNDS {
        let code = joined % 100;
        let Ok(h) = thread_create(
            child,
            sumi_rt::entry_sp(CHILD_STACK_AT + STACK),
            code as usize,
        ) else {
            thread_exit(42)
        };
        match h.join() {
            Ok(ProcessStatus {
                state: STATUS_EXITED,
                code: c,
                ..
            }) if c == code as i64 => {}
            _ => thread_exit(43),
        }
        joined += 1;
    }
    if vmo_unmap(CHILD_STACK_AT).is_err() {
        thread_exit(44);
    }
    JOINED.store(joined, Ordering::Relaxed);
    thread_exit(0)
}

/// Maps a memory object of one to four pages, writes each page through the mapping, checks
/// each through `vmo_read`, unmaps it and closes it, until the storm ends. Exits with 0; 50 no
/// object, 51 it could not be mapped, 52 a read failed, 53 it held the wrong value, 54 the
/// unmap failed, 55 the close failed, 56 the mapping was still there after the unmap.
extern "C" fn map_worker(_: usize) -> ! {
    let mut n = 0u64;
    while going() && n < MAX_ROUNDS {
        let pages = 1 + n % 4;
        let Ok(vmo) = vmo_create(pages * 4096) else {
            thread_exit(50)
        };
        if vmo_map(vmo, MAP_AT, MAP_WRITE) != Ok(MAP_AT) {
            thread_exit(51);
        }
        for p in 0..pages {
            let word = (MAP_AT + p * 4096) as *mut u64;
            // SAFETY: the object is mapped writable at MAP_AT, `pages` pages long, and only
            // this thread uses that range.
            unsafe { word.write_volatile(n ^ p) };
        }
        for p in 0..pages {
            let mut buf = [0u8; 8];
            if vmo_read(vmo, p * 4096, &mut buf).is_err() {
                thread_exit(52);
            }
            if u64::from_le_bytes(buf) != n ^ p {
                thread_exit(53);
            }
        }
        if vmo_unmap(MAP_AT).is_err() {
            thread_exit(54);
        }
        if handle_close(vmo).is_err() {
            thread_exit(55);
        }
        // The mapping is gone: there is nothing left to unmap.
        if vmo_unmap(MAP_AT) != Err(Error::Invalid) {
            thread_exit(56);
        }
        n += 1;
        if n.is_multiple_of(8) {
            add(1);
        }
    }
    MAPPED.store(n, Ordering::Relaxed);
    thread_exit(0)
}

/// A futex word a victim's threads wait on; nobody wakes it.
static NEVER: AtomicU32 = AtomicU32::new(0);

/// A victim: starts a thread that spins in user mode, one that blocks in `futex_wait` and one
/// that maps and unmaps memory, says `up` on `ctl`, and blocks in `futex_wait` itself, until it
/// is killed or [`VICTIM_NS`] has passed.
fn victim(ctl: Handle) -> i64 {
    DEADLINE.store(deadline_after(VICTIM_NS), Ordering::Relaxed);
    let entries: [extern "C" fn(usize) -> !; 3] = [spinner, sleeper, mapper];
    for entry in entries {
        if spawn_thread(STACK, entry, 0).is_err() {
            return 1;
        }
    }
    let _ = channel_write(ctl, b"up", &[]);
    let _ = futex_wait(&NEVER, 0, DEADLINE.load(Ordering::Relaxed));
    2
}

/// Spins in user mode (a system call only every 2^14 rounds, to read the clock).
extern "C" fn spinner(_: usize) -> ! {
    let mut n = 0u64;
    while n < 1 << 34 {
        n = core::hint::black_box(n + 1);
        if n.is_multiple_of(1 << 14) && !going() {
            break;
        }
    }
    thread_exit(2)
}

/// Blocks in `futex_wait`.
extern "C" fn sleeper(_: usize) -> ! {
    let _ = futex_wait(&NEVER, 0, DEADLINE.load(Ordering::Relaxed));
    thread_exit(2)
}

/// Maps and unmaps a page, writing to it in between.
extern "C" fn mapper(_: usize) -> ! {
    let mut n = 0u64;
    while going() && n < MAX_ROUNDS {
        if let Ok(vmo) = vmo_create(4096) {
            if vmo_map(vmo, MAP_AT, MAP_WRITE) == Ok(MAP_AT) {
                // SAFETY: mapped writable at MAP_AT a moment ago; only this thread uses it.
                unsafe { (MAP_AT as *mut u64).write_volatile(n) };
                let _ = vmo_unmap(MAP_AT);
            }
            let _ = handle_close(vmo);
        }
        n += 1;
        if n.is_multiple_of(64) {
            yield_now();
        }
    }
    thread_exit(2)
}
