//! Exercises user threads through the system calls. What it does depends on the names its
//! bootstrap passes (the kernel tests start it in each way):
//! - `debug_log` and `proc` (a process handle), in a job whose priority ceiling is 20: the
//!   rules (see [`rules`]). Exits with 0 if every rule held, otherwise with the number of the
//!   first check that failed.
//! - `limit` and `ctl`, in a job that allows 3 threads: [`limit`].
//! - `fault`, `ctl` and `go`: [`fault`].
//! - `exit` and `ctl`: [`exit_all`].
//! - `last`: [`last`].
//! - `close`: [`close`].
#![no_std]
#![no_main]

use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use sumi_rt::{
    Error, Handle, MsgInfo, ProcessStatus, SIG_EXITED, SIG_PEER_CLOSED, SIG_READABLE,
    STATUS_EXITED, STATUS_RUNNING, ThreadHandle, WAIT_FOREVER, bootstrap, channel_create,
    channel_read_blocking, channel_write, clock_get, cpu_current, deadline_after, handle_close,
    handle_duplicate, port_create, port_wait, rights, spawn_thread, thread_create_raw, thread_exit,
    thread_self, thread_set_priority, thread_status, touch_stack, wait_one, yield_now,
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

/// How a thread that called `thread_exit(code)` stands.
fn exited(code: i64) -> ProcessStatus {
    ProcessStatus {
        state: STATUS_EXITED,
        code,
        vector: 0,
    }
}

#[unsafe(no_mangle)]
fn main() -> i64 {
    let mut boot = bootstrap();
    if boot.take("limit").is_some() {
        return boot.take("ctl").map_or(100, limit);
    }
    if boot.take("fault").is_some() {
        return match (boot.take("ctl"), boot.take("go")) {
            (Some(ctl), Some(go)) => fault(ctl, go),
            _ => 100,
        };
    }
    if boot.take("exit").is_some() {
        return boot.take("ctl").map_or(100, exit_all);
    }
    if boot.take("last").is_some() {
        last();
    }
    if boot.take("close").is_some() {
        return close();
    }
    match (boot.take("debug_log"), boot.take("proc")) {
        (Some(_), Some(proc)) => rules(proc),
        _ => 100,
    }
}

/// What each of the eight threads of [`rules`] adds to.
static SUM: AtomicU64 = AtomicU64::new(0);
/// Set by the detached thread of [`rules`].
static DETACHED_RAN: AtomicBool = AtomicBool::new(false);

/// One of eight threads: adds its index to [`SUM`] and exits with it.
extern "C" fn adder(index: usize) -> ! {
    SUM.fetch_add(index as u64, Ordering::SeqCst);
    thread_exit(index as i64)
}

/// The detached thread: sets [`DETACHED_RAN`].
extern "C" fn detached(_: usize) -> ! {
    DETACHED_RAN.store(true, Ordering::SeqCst);
    thread_exit(0)
}

/// The rules, in a job whose ceiling is 20; `proc` is a process handle.
fn rules(proc: Handle) -> i64 {
    // Eight threads: each adds its index and exits with it; joining gives that status.
    let mut threads = [None; 8];
    for (i, t) in threads.iter_mut().enumerate() {
        let Ok(h) = spawn_thread(STACK, adder, i) else {
            return 1;
        };
        *t = Some(h);
    }
    for (i, t) in threads.into_iter().enumerate() {
        let Some(t) = t else { return 2 };
        check!(3, t.join() == Ok(exited(i as i64)));
    }
    check!(4, SUM.load(Ordering::SeqCst) == (0..8).sum::<u64>());

    // thread_status: a process handle is the wrong type; a thread handle needs WAIT.
    check!(5, thread_status(proc) == Err(Error::WrongType));
    let Ok(me) = thread_self() else {
        return 6;
    };
    let me = me.handle();
    check!(7, thread_status(me).map(|s| s.state) == Ok(STATUS_RUNNING));
    let Ok(no_wait) = handle_duplicate(me, rights::MANAGE) else {
        return 8;
    };
    check!(9, thread_status(no_wait) == Err(Error::AccessDenied));

    // thread_set_priority: above PRIORITY_MAX is Invalid, above the job's ceiling (20) is
    // AccessDenied, at the ceiling is fine; it needs MANAGE, on a thread.
    check!(10, thread_set_priority(me, 32) == Err(Error::Invalid));
    check!(11, thread_set_priority(me, u64::MAX) == Err(Error::Invalid));
    check!(12, thread_set_priority(me, 31) == Err(Error::AccessDenied));
    check!(13, thread_set_priority(me, 21) == Err(Error::AccessDenied));
    check!(14, thread_set_priority(me, 20) == Ok(()));
    check!(15, thread_set_priority(proc, 1) == Err(Error::WrongType));
    let Ok(no_manage) = handle_duplicate(me, rights::WAIT) else {
        return 16;
    };
    check!(
        17,
        thread_set_priority(no_manage, 1) == Err(Error::AccessDenied)
    );
    check!(18, thread_set_priority(me, 0) == Ok(()));
    check!(19, thread_set_priority(me, 16) == Ok(()));

    // A detached thread (its handle closed at once) runs on.
    let Ok(t) = spawn_thread(STACK, detached, 0) else {
        return 20;
    };
    check!(21, handle_close(t.handle()) == Ok(()));
    let deadline = clock_get() + 5_000_000_000;
    while !DETACHED_RAN.load(Ordering::SeqCst) && clock_get() < deadline {
        yield_now();
    }
    check!(22, DETACHED_RAN.load(Ordering::SeqCst));
    0
}

/// The private channel the blocked threads of [`limit`] wait on, and its other end.
static PARKED: AtomicU64 = AtomicU64::new(0);

/// How many [`parked`] threads are settled: each has touched all of its stack it will use.
static SETTLED: AtomicU64 = AtomicU64::new(0);

/// What a thread of [`limit`] touches of its stack before the test counts frames: more than
/// anything it does afterwards reaches.
const REACH: usize = 8 << 10;

/// Touches its stack and counts itself in [`SETTLED`] (rule E1: from then on it takes no
/// frame), then waits on the end in [`PARKED`] until its peer closes; exits with 0.
extern "C" fn parked(_: usize) -> ! {
    touch_stack(REACH);
    SETTLED.fetch_add(1, Ordering::SeqCst);
    let _ = wait_one(
        Handle(PARKED.load(Ordering::SeqCst)),
        SIG_PEER_CLOSED,
        WAIT_FOREVER,
    );
    thread_exit(0)
}

/// Exits at once.
extern "C" fn quick(_: usize) -> ! {
    thread_exit(5)
}

/// In a job that allows 3 threads: starts two threads (which block), writes `ready` on `ctl`
/// and waits for `go`; then a third `thread_create` must fail with `NoMemory`, which it reports
/// as `done`, and waits for `go` again. (The test compares the job's usage at `ready` and at
/// `done`.) Then it lets the two go, and once one has ended a new thread fits again. Exits
/// with 0 if all held.
fn limit(ctl: Handle) -> i64 {
    let Ok((park, unpark)) = channel_create() else {
        return 1;
    };
    PARKED.store(park.0, Ordering::SeqCst);
    let (Ok(a), Ok(b)) = (
        spawn_thread(STACK, parked, 0),
        spawn_thread(STACK, parked, 0),
    ) else {
        return 2;
    };
    // The test compares the job's usage at `ready` and at `done`, and a stack is charged a page
    // at a time, as its thread first touches it (invariant M10). Rule E1: `ready` is said only
    // once every thread has touched what it will use of its stack. A thread that has not run
    // yet would be charged its first page, and maybe a page table, after the count was taken.
    touch_stack(REACH);
    let patience = clock_get() + 10_000_000_000;
    while SETTLED.load(Ordering::SeqCst) != 2 {
        check!(13, clock_get() < patience);
        yield_now();
    }
    check!(3, channel_write(ctl, b"ready", &[]) == Ok(()));
    let mut buf = [0u8; 8];
    let mut info = MsgInfo::default();
    check!(
        4,
        channel_read_blocking(ctl, &mut buf, &mut [], &mut info) == Ok(())
    );
    // No stack is needed: the call fails before any thread starts.
    let third = thread_create_raw(quick as *const () as u64, 0x1000, 0);
    check!(5, channel_write(ctl, b"done", &[]) == Ok(()));
    check!(6, third == Error::NoMemory as i64);
    check!(
        12,
        channel_read_blocking(ctl, &mut buf, &mut [], &mut info) == Ok(())
    );
    check!(7, handle_close(unpark) == Ok(()));
    check!(8, a.join() == Ok(exited(0)));
    check!(9, b.join() == Ok(exited(0)));
    let Ok(c) = spawn_thread(STACK, quick, 0) else {
        return 10;
    };
    check!(11, c.join() == Ok(exited(5)));
    0
}

/// Thread 2 of [`fault`]: waits for `go` (its argument), then dereferences null.
extern "C" fn faulter(go: usize) -> ! {
    let _ = wait_one(Handle(go as u64), SIG_READABLE, WAIT_FOREVER);
    // SAFETY: deliberately faults: the process is killed with #PF.
    unsafe { core::ptr::read_volatile(core::ptr::null::<u64>()) };
    thread_exit(1)
}

/// Starts thread 2 ([`faulter`]), sends a handle to itself (thread 1) and one to thread 2
/// through `ctl`, then blocks in `wait_one` on `ctl` until the process ends. Returns only if
/// something failed.
fn fault(ctl: Handle, go: Handle) -> i64 {
    let Ok(two) = spawn_thread(STACK, faulter, go.0 as usize) else {
        return 1;
    };
    let Ok(one) = thread_self() else {
        return 2;
    };
    check!(
        3,
        channel_write(ctl, b"threads", &[one.handle(), two.handle()]) == Ok(())
    );
    let _ = wait_one(ctl, SIG_READABLE, WAIT_FOREVER);
    4
}

/// Tells the spinners of [`exit_all`] to stop (only if the exit failed to end them).
static STOP: AtomicBool = AtomicBool::new(false);
/// How many spinners have started, and the core each first ran on.
static STARTED: AtomicU32 = AtomicU32::new(0);
static CORES: [AtomicU32; 3] = [const { AtomicU32::new(u32::MAX) }; 3];
/// The end the blocked thread of [`exit_all`] waits on (never written).
static BLOCK_ON: AtomicU64 = AtomicU64::new(0);

/// Spins in user mode (no system call) until [`STOP`], at most 2^34 rounds.
extern "C" fn spinner(index: usize) -> ! {
    CORES[index].store(cpu_current(), Ordering::SeqCst);
    STARTED.fetch_add(1, Ordering::SeqCst);
    let mut n = 0u64;
    while !STOP.load(Ordering::Relaxed) && n < 1 << 34 {
        n = core::hint::black_box(n + 1);
    }
    thread_exit(1)
}

/// Blocks in `wait_one` without a deadline on [`BLOCK_ON`].
extern "C" fn blocked(_: usize) -> ! {
    let _ = wait_one(
        Handle(BLOCK_ON.load(Ordering::SeqCst)),
        SIG_READABLE,
        WAIT_FOREVER,
    );
    thread_exit(1)
}

/// Starts three threads spinning in user mode and one blocked in `wait_one`, then reports on
/// `ctl` the cores the spinners run on and the clock (three `u32`s and a `u64`, little-endian)
/// and calls `exit(7)`. Returns only if something failed.
fn exit_all(ctl: Handle) -> i64 {
    let Ok((never, _keep)) = channel_create() else {
        return 1;
    };
    BLOCK_ON.store(never.0, Ordering::SeqCst);
    for i in 0..3 {
        if spawn_thread(STACK, spinner, i).is_err() {
            return 2;
        }
    }
    if spawn_thread(STACK, blocked, 0).is_err() {
        return 3;
    }
    let deadline = clock_get() + 5_000_000_000;
    while STARTED.load(Ordering::SeqCst) < 3 {
        check!(4, clock_get() < deadline);
        yield_now();
    }
    // Time for the blocked thread to block.
    let _ = wait_one(never, SIG_READABLE, deadline_after(20_000_000));
    let mut report = [0u8; 20];
    for (dst, core) in report.as_chunks_mut::<4>().0.iter_mut().zip(&CORES) {
        *dst = core.load(Ordering::SeqCst).to_le_bytes();
    }
    report[12..].copy_from_slice(&clock_get().to_le_bytes());
    check!(5, channel_write(ctl, &report, &[]) == Ok(()));
    sumi_rt::exit(7)
}

/// Waits for the thread named by its argument to end, checks it exited with 3, and exits with
/// 9 (2 or 4 if something failed).
extern "C" fn outliver(first: usize) -> ! {
    let first = Handle(first as u64);
    if wait_one(first, SIG_EXITED, deadline_after(10_000_000_000)) != Ok(SIG_EXITED) {
        thread_exit(2);
    }
    if thread_status(first) != Ok(exited(3)) {
        thread_exit(4);
    }
    thread_exit(9)
}

/// The first thread calls `thread_exit(3)` while another runs; that one then exits with 9, the
/// last thread to end: the process ends as exited with 9.
fn last() -> ! {
    let Ok(me) = thread_self() else {
        sumi_rt::exit(1)
    };
    if spawn_thread(STACK, outliver, me.handle().0 as usize).is_err() {
        sumi_rt::exit(2);
    }
    thread_exit(3)
}

/// What the closer of [`close`] does to the handle the main thread waits through.
#[derive(Clone, Copy)]
enum Action {
    Close = 0,
    Move = 1,
}

/// The handle the main thread waits through, and the end [`Action::Move`] sends it through.
static TARGET: AtomicU64 = AtomicU64::new(0);
static MOVE_TO: AtomicU64 = AtomicU64::new(0);
/// Set by the main thread right before it waits.
static WAITING: AtomicBool = AtomicBool::new(false);

/// Waits until the main thread is about to wait, gives it 50 ms to block, then closes or moves
/// [`TARGET`] (as its argument says); exits with 0, or 1 if that failed.
extern "C" fn closer(action: usize) -> ! {
    let deadline = clock_get() + 5_000_000_000;
    while !WAITING.load(Ordering::SeqCst) && clock_get() < deadline {
        yield_now();
    }
    if let Ok((nap, _peer)) = channel_create() {
        let _ = wait_one(nap, SIG_READABLE, deadline_after(50_000_000));
    }
    let target = Handle(TARGET.load(Ordering::SeqCst));
    let done = if action == Action::Close as usize {
        handle_close(target)
    } else {
        channel_write(Handle(MOVE_TO.load(Ordering::SeqCst)), b"", &[target])
    };
    thread_exit(if done.is_ok() { 0 } else { 1 })
}

/// Starts [`closer`] with `action` on `target`, runs `wait` (which must block), and checks that
/// it returned `BadHandle` and the closer exited with 0.
fn while_waiting(
    target: Handle,
    action: Action,
    wait: impl FnOnce() -> Result<(), Error>,
) -> Result<(), i64> {
    TARGET.store(target.0, Ordering::SeqCst);
    WAITING.store(false, Ordering::SeqCst);
    let closer: ThreadHandle = spawn_thread(STACK, closer, action as usize).map_err(|_| 1)?;
    WAITING.store(true, Ordering::SeqCst);
    let result = wait();
    if closer.join() != Ok(exited(0)) {
        return Err(2);
    }
    if result != Err(Error::BadHandle) {
        return Err(3);
    }
    Ok(())
}

/// Closing (or moving) a handle another thread waits through ends that wait with `BadHandle`:
/// `wait_one` on a channel end closed, `port_wait` on a port closed, and `wait_one` on
/// a channel end moved out in a `channel_write`. Exits with 0 if all held.
fn close() -> i64 {
    let five_s = || deadline_after(5_000_000_000);
    // wait_one, the handle closed.
    let Ok((a, _a_peer)) = channel_create() else {
        return 1;
    };
    if let Err(e) = while_waiting(a, Action::Close, || {
        wait_one(a, SIG_READABLE, five_s()).map(|_| ())
    }) {
        return 10 + e;
    }
    // port_wait, the port closed (ruling S16, carried over to ports).
    let Ok(port) = port_create() else {
        return 2;
    };
    if let Err(e) = while_waiting(port, Action::Close, || {
        port_wait(port, five_s()).map(|_| ())
    }) {
        return 20 + e;
    }
    // wait_one, the handle moved out.
    let (Ok((c, _c_peer)), Ok((to, _to_peer))) = (channel_create(), channel_create()) else {
        return 4;
    };
    MOVE_TO.store(to.0, Ordering::SeqCst);
    if let Err(e) = while_waiting(c, Action::Move, || {
        wait_one(c, SIG_READABLE, five_s()).map(|_| ())
    }) {
        return 30 + e;
    }
    0
}
