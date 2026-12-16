//! Races between the threads of one process, for the kernel tests. Its bootstrap passes one of
//! these names (any object will do):
//! - `create`: thread A loops `thread_create` while thread B calls `exit(0)` ([`create`]);
//! - `syscall`: thread A makes 64 KiB `channel_write`/`channel_read` round trips while thread B
//!   calls `exit(0)` ([`syscall`]);
//! - `unmap`: thread A reads channel messages into a page that thread B maps and unmaps over
//!   and over ([`unmap`]).
//!
//! The first two only end through `exit(0)` (any other code means something failed); the third
//! exits with 0 if every check held, otherwise with the number of the first that failed.
#![no_std]
#![no_main]

use core::arch::naked_asm;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use sumi_abi::SYS_THREAD_EXIT;
use sumi_rt::{
    Error, Handle, MAP_WRITE, MsgInfo, bootstrap, channel_create, channel_read, channel_read_raw,
    channel_write, clock_get, handle_close, spawn_thread, thread_create_raw, thread_exit,
    vmo_create, vmo_map, vmo_unmap, yield_now,
};

macro_rules! check {
    ($n:expr, $cond:expr) => {
        if !$cond {
            return $n;
        }
    };
}

/// Every spawned thread's stack.
const STACK: u64 = 16 << 10;

#[unsafe(no_mangle)]
fn main() -> i64 {
    let mut boot = bootstrap();
    if boot.take("create").is_some() {
        create()
    } else if boot.take("syscall").is_some() {
        syscall()
    } else if boot.take("unmap").is_some() {
        unmap()
    } else {
        100
    }
}

/// Threads [`create`] has made.
static CREATED: AtomicU64 = AtomicU64::new(0);

/// A thread that exits at once without touching its stack, so that any number of them can
/// share one (or none).
#[unsafe(naked)]
extern "C" fn quick_exit(_: usize) -> ! {
    #[cfg(target_arch = "aarch64")]
    naked_asm!("mov x8, {nr}","mov x0,xzr","svc #0","brk #0",nr=const SYS_THREAD_EXIT);
    #[cfg(target_arch = "x86_64")]
    naked_asm!(
        "mov eax, {nr}",
        "xor edi, edi",
        "syscall",
        "ud2",
        nr = const SYS_THREAD_EXIT,
    )
}

/// Thread B of [`create`]: once A has made a few threads, ends the process with `exit(0)`.
extern "C" fn exit_after_creates(_: usize) -> ! {
    let deadline = clock_get() + 5_000_000_000;
    while CREATED.load(Ordering::SeqCst) < 3 && clock_get() < deadline {
        yield_now();
    }
    sumi_rt::exit(0)
}

/// Thread A loops `thread_create` (closing each handle) while thread B calls `exit(0)`. Once
/// the process is ending a create fails with `Invalid` or makes a thread that never reaches
/// user mode; A ends with the process. Exits with 1 if it is still running after a million
/// creates.
fn create() -> i64 {
    if spawn_thread(STACK, exit_after_creates, 0).is_err() {
        return 2;
    }
    for _ in 0..1_000_000 {
        let h = thread_create_raw(quick_exit as *const () as u64, 0x1000, 0);
        if let Ok(h) = u64::try_from(h) {
            let _ = handle_close(Handle(h));
            CREATED.fetch_add(1, Ordering::SeqCst);
        }
    }
    1
}

/// Round trips [`syscall`]'s thread A has made.
static ROUNDS: AtomicU64 = AtomicU64::new(0);
/// The payloads of [`syscall`]'s round trips.
static mut OUT: [u8; 65_536] = [0; 65_536];
static mut IN: [u8; 65_536] = [0; 65_536];

/// Thread B of [`syscall`]: once A has made a few round trips, ends the process with `exit(0)`.
extern "C" fn exit_mid_way(_: usize) -> ! {
    let deadline = clock_get() + 5_000_000_000;
    while ROUNDS.load(Ordering::SeqCst) < 4 && clock_get() < deadline {
        yield_now();
    }
    sumi_rt::exit(0)
}

/// Thread A makes 64 KiB `channel_write`/`channel_read` round trips through a channel of its
/// own, while thread B calls `exit(0)` mid-way: A is in a system call (copying 64 KiB) much of
/// the time. Exits with 1 if it is still running after 100 000 round trips, with 3 or 4 if a
/// round trip failed.
fn syscall() -> i64 {
    let Ok((a, b)) = channel_create() else {
        return 2;
    };
    if spawn_thread(STACK, exit_mid_way, 0).is_err() {
        return 2;
    }
    let (out, inn) = (&raw const OUT, &raw mut IN);
    // SAFETY: only this thread touches the buffers.
    let (out, inn) = unsafe { (&*out, &mut *inn) };
    let mut info = MsgInfo::default();
    for _ in 0..100_000 {
        check!(3, channel_write(a, out, &[]) == Ok(()));
        check!(4, channel_read(b, inn, &mut [], &mut info) == Ok(()));
        ROUNDS.fetch_add(1, Ordering::SeqCst);
    }
    1
}

/// The page [`unmap`]'s thread B maps and unmaps, and A reads into.
const PAGE: u64 = 0x1000_0000;
/// Map/unmap rounds of thread B.
const UNMAP_ROUNDS: u32 = 1000;
/// The memory object B maps.
static VMO: AtomicU64 = AtomicU64::new(0);
/// Set by B once its rounds are done (the page is then mapped for good), or failed.
static B_DONE: AtomicBool = AtomicBool::new(false);
static B_FAILED: AtomicBool = AtomicBool::new(false);

/// Thread B of [`unmap`]: maps and unmaps [`PAGE`] [`UNMAP_ROUNDS`] times, then maps it for
/// good.
extern "C" fn map_unmap(_: usize) -> ! {
    let vmo = Handle(VMO.load(Ordering::SeqCst));
    for _ in 0..UNMAP_ROUNDS {
        if vmo_map(vmo, PAGE, MAP_WRITE) != Ok(PAGE) || vmo_unmap(PAGE).is_err() {
            B_FAILED.store(true, Ordering::SeqCst);
        }
    }
    if vmo_map(vmo, PAGE, MAP_WRITE) != Ok(PAGE) {
        B_FAILED.store(true, Ordering::SeqCst);
    }
    B_DONE.store(true, Ordering::SeqCst);
    thread_exit(0)
}

/// Thread A writes messages to itself and reads each into [`PAGE`] while B maps and unmaps it:
/// every read is either whole (0) or `Fault` with the message kept, so each message is read
/// exactly once, in order (message `i` has `i % 64 + 1` bytes; the info goes to A's stack,
/// which stays mapped). Reads and faults must both happen while B runs.
fn unmap() -> i64 {
    let (Ok((w, r)), Ok(vmo)) = (channel_create(), vmo_create(4096)) else {
        return 1;
    };
    VMO.store(vmo.0, Ordering::SeqCst);
    let Ok(b) = spawn_thread(STACK, map_unmap, 0) else {
        return 2;
    };
    let payload = [0x5au8; 64];
    let (mut faults, mut reads_during, mut i) = (0u64, 0u64, 0usize);
    let deadline = clock_get() + 60_000_000_000;
    // Until B is done, and a few more with the page mapped for good.
    let mut after = 0;
    while after < 8 {
        check!(3, clock_get() < deadline);
        let b_done = B_DONE.load(Ordering::SeqCst);
        let len = i % 64 + 1;
        check!(4, channel_write(w, &payload[..len], &[]) == Ok(()));
        let mut tries = 0u32;
        loop {
            let mut info = MsgInfo::default();
            let mut handles = [0u64; 1];
            let got = channel_read_raw(
                r,
                PAGE,
                4096,
                handles.as_mut_ptr() as u64,
                1,
                &raw mut info as u64,
            );
            if got == 0 {
                check!(5, info.bytes as usize == len && info.handles == 0);
                break;
            }
            check!(6, got == Error::Fault as i64);
            faults += 1;
            tries += 1;
            check!(7, tries < 1_000_000);
        }
        if b_done {
            after += 1;
        } else {
            reads_during += 1;
        }
        i += 1;
    }
    check!(8, !B_FAILED.load(Ordering::SeqCst));
    // Nothing left over: each message was read exactly once.
    let mut info = MsgInfo::default();
    check!(
        9,
        channel_read(r, &mut [0; 64], &mut [], &mut info) == Err(Error::ShouldWait)
    );
    check!(10, faults > 0 && reads_during > 0);
    check!(11, b.join().is_ok_and(|s| s.code == 0));
    0
}
