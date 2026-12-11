//! The rules `std` keeps on Sumi (plan 7b Tasks 5 and 6): threads, thread-locals, locks and
//! time; files, processes, stdio streams and `std::os::sumi`. The services boot runs it as
//! `stdrules`, with `/boot` in its view and a `job` to start programs in. It runs each case in
//! order and prints `<case> passed` (the log shows `stdrules  <case> passed`), then `all passed`;
//! at the first case that does not hold it prints `<case> FAILED: <reason>` and exits 1, which
//! `supervisor` logs as `stdrules crashed (exited with 1)` and xtask fails the boot on.
//!
//! - `threads_count`: 4 threads, released together by a `Barrier`, each add 1 to a `Mutex<u64>`
//!   10 000 times: 40 000.
//! - `condvar_ping_pong`: the main thread and one other hand a turn back and forth 1000
//!   times through a `Mutex` and a `Condvar` (each wait bounded by [`WAIT`]).
//! - `thread_local_distinct`: 4 threads, running together, each count a `thread_local!`
//!   counter to their own total and see only it; the main thread's stays 0. A lazily made
//!   `thread_local!` value with `Drop` is made 4 times and dropped 4 times once the 4 joins
//!   have returned (plan 7b ruling G11: each thread runs its destructors before it ends).
//! - `tdata_initial_values` (invariant T3): thread-locals with a non-zero const initialiser (the
//!   program's `.tdata`), one of them over-aligned (64), hold their initial values and their
//!   alignment on the main thread and on 4 threads, each before any write to them.
//! - `timed_wait_times_out`: `Condvar::wait_timeout(50 ms)` with nothing to notify it reports
//!   `timed_out()`, after at least 50 ms (a timed futex wait, `deadline_after`).
//! - `sleep_at_least`: `sleep(50 ms)` takes at least 50 ms by `Instant`.
//! - `once_runs_once`: 8 threads released together race a `OnceLock`: its initialiser runs
//!   once and all 8 see its value.
//! - `instant_monotonic`: 4 threads take 10 000 readings of `Instant` between them; none is
//!   earlier than the latest one any thread had published before it read the clock. A round is
//!   repeated (at most [`MONOTONIC_ROUNDS`] times) until the readings were taken on at least two
//!   cores, so the check crosses cores.
//! - `join_loop_flat` (plan 7b Task 5 fix round, I2): after a warm-up round,
//!   [`MEASURED_ROUNDS`] more rounds of [`LOOP_THREADS`] threads, each started and joined in
//!   turn, leave the usage of this program's `job` (its own leaf below it included: frames,
//!   kernel bytes, threads) exactly where it was: a joined thread's stack range is used again,
//!   so no new page table is made, and nothing of a thread stays on the heap.
//! - `detach_loop_flat` (I1): the same with threads never joined natively: each step drops a
//!   `JoinHandle` at once and runs a `thread::scope` of two threads (whose handles the scope
//!   drops). The usage stays within [`DETACH_SLACK_FRAMES`] frames and
//!   [`DETACH_SLACK_KERNEL_BYTES`] of the warm-up's: `std` reaps ended threads it was not asked
//!   to join, and only the ranges of the most threads alive at once are ever made.
//! - `fs_reads_boot`: `std::fs::read` of `/boot/etc/services.conf` is the bytes `sumi_rt::file`
//!   reads; `read_dir("/boot")` holds `bin` and `etc`; `/boot/bin` is a directory.
//! - `fs_errors`: opening `/boot/nope` is `NotFound`; `File::create("/boot/x")` is
//!   `PermissionDenied` (`/boot` refuses opens that would write, plan 7d Task 3).
//! - `cwd_relative`: after `set_current_dir("/boot/etc")`, `read("services.conf")` and
//!   `read("../etc/./services.conf")` read the file (`..` is resolved here, never sent) and
//!   `current_dir()` is `/boot/etc`; `set_current_dir` to a file is `NotADirectory`.
//! - `command_runs_child` (invariant P2): `std-child 7`, found through `PATH=/boot/bin`, with
//!   `Y=2` and piped stdin and stdout: it reads the 1000 bytes written to it and writes its
//!   arguments, its handles' names (`ctl`, `debug_log`, `fd:0`, `fd:1`, `ns`: by name, from
//!   its start-up message), that its own `ns` opens a file, its environment and that count; it
//!   exits with 7.
//! - `command_kill`: `std-child sleep`, killed: no exit code.
//! - `parallel_opens` (Review Focus 5): 8 threads each make 50 `metadata` calls on their own
//!   file of `/boot/bin`, all at once: each gets its own file's size every time.
//! - `opens_outrun_the_queue` (Review Focus 5, beyond the queue): `std-child opens 80`, with
//!   this program's own channel as its `ns`, opens from 80 threads at once while nothing
//!   answers for 2 s, so the connection's queue (64 messages) fills, and the opens past it
//!   wait for room instead of failing (`WouldBlock`). Then each `Open` is answered as a
//!   directory: all 80 succeed.
//! - `pipe_directions` (spec §11.3): a pipe's read end refuses `stream_write` and its write
//!   end `stream_read` with `AccessDenied`; so do a child's piped stdin and stdout ends.
//! - `stdout_reader_gone` (Review Focus 3): `std-child 0` with its stdout's reader dropped
//!   reads 100 KB from its stdin, then writes: it ends at once with 141, and logs nothing
//!   (xtask fails the boot on a `std-child` panic line).
//! - `interrupt_opt_in`: `std-child interrupt` sends `HandlesInterrupts` on its `ctl`; on the
//!   `Interrupt` sent back it logs `interrupted` (xtask waits for that line) and exits 0.
//! - `silent_console`: a child on a console that never answers is not held for ever (its
//!   request ends with `TimedOut` after `std`'s 10 s), and a terminal mark on a stream it has
//!   no handle for is no terminal.
//! - `one_heap`: this program links `sumi-rt` (feature `std`), which then has no heap of its
//!   own: a large block straight from `std`'s heap (`System`) is still given, apart from a
//!   global allocation and from what `sumi-rt` allocated. With two heaps, both in the heap's
//!   zone (each from its own random page since phase 7.5b; before, both from `HEAP_BASE`), the
//!   second to map over the first would fail. The case cannot fail on its own: with
//!   `sumi-rt`'s allocator linked in, this program would abort (101) the first time `std`
//!   grows its heap, so the boot's `stdrules crashed` line is the real check.
//! - `std_passes_the_cmdline` (phase 7.6 §5.11, invariant J14): `std-child "a b" é`, given
//!   this program's `job`, reads its own command line back from `process_info` through it:
//!   `std-child a b é`, what `std` passed (`cmdline_of` of the arguments, the program's name
//!   first, as the child sees them).
//! - `std_passes_session_on` (phase 7.6 §5.11, invariant P2): `std-child session` is given
//!   this program's `job` and, as `session`, a job handle with all of `JOB_RIGHTS`
//!   (`CommandExt::session(Some(…))`: the child gets that one). It starts two grandchildren:
//!   by default the grandchild holds `session` with exactly `SESSION_RIGHTS` (`std` hands on a
//!   narrowed duplicate of its own); with `session(None)` it holds none.
//! - `no_memory_reads_not_enough_memory` (phase 7.6 §5.11): `std-child open-error`, whose `ns`
//!   is this program's own channel, opens `/q`; the `Open` is answered `NO_MEMORY`
//!   (`from_error(Error::NoMemory)`), and the error `std` makes of that answer is
//!   `OutOfMemory`, `not enough memory` (`status_error`).
//! - `cap_refusal_reads_not_enough_memory` (pre-flight A14): a start in a job whose cap
//!   allows no process is refused by the kernel with `NoMemory`, which `std` gives as
//!   `OutOfMemory` displaying `not enough memory` (`format_error`), not `NoMemory (os error
//!   -6)`.

#![feature(sumi_ext)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::fs::{self, File};
use std::io::{ErrorKind, Read, Write};
use std::os::sumi::handle::AsRawHandle;
use std::os::sumi::handle::{FromRawHandle, OwnedHandle};
use std::os::sumi::process::{ChildExt, CommandExt};
use std::path::Path;
use std::process::{Child, Command, ExitCode, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Barrier, Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use sumi_proto::ctl::Message;
use sumi_proto::dir::Open;
use sumi_proto::header::HEADER_LEN;
use sumi_proto::{OK, from_error, kind};
use sumi_sys::{Error, Handle, JobLimits, MsgInfo, SESSION_RIGHTS, SIG_PEER_CLOSED, SIG_READABLE};

/// The longest any one wait of a case may take before the case fails (no case hangs).
const WAIT: Duration = Duration::from_secs(20);
/// The most rounds `instant_monotonic` takes to see two cores.
const MONOTONIC_ROUNDS: usize = 10;

type Case = fn() -> Result<(), String>;

const CASES: &[(&str, Case)] = &[
    ("threads_count", threads_count),
    ("condvar_ping_pong", condvar_ping_pong),
    ("thread_local_distinct", thread_local_distinct),
    ("tdata_initial_values", tdata_initial_values),
    ("timed_wait_times_out", timed_wait_times_out),
    ("sleep_at_least", sleep_at_least),
    ("once_runs_once", once_runs_once),
    ("instant_monotonic", instant_monotonic),
    ("join_loop_flat", join_loop_flat),
    ("detach_loop_flat", detach_loop_flat),
    ("fs_reads_boot", fs_reads_boot),
    ("fs_errors", fs_errors),
    ("cwd_relative", cwd_relative),
    ("command_runs_child", command_runs_child),
    ("command_kill", command_kill),
    ("parallel_opens", parallel_opens),
    ("opens_outrun_the_queue", opens_outrun_the_queue),
    ("pipe_directions", pipe_directions),
    ("stdout_reader_gone", stdout_reader_gone),
    ("interrupt_opt_in", interrupt_opt_in),
    ("one_heap", one_heap),
    ("silent_console", silent_console),
    ("std_passes_the_cmdline", std_passes_the_cmdline),
    ("std_passes_session_on", std_passes_session_on),
    (
        "no_memory_reads_not_enough_memory",
        no_memory_reads_not_enough_memory,
    ),
    (
        "cap_refusal_reads_not_enough_memory",
        cap_refusal_reads_not_enough_memory,
    ),
];

/// Where `std-child` is.
const PATH: &str = "/boot/bin";
/// The file `fs_reads_boot` and `cwd_relative` read.
const SERVICES_CONF: &str = "/boot/etc/services.conf";

/// How much of its main stack this program touches first (rule E1, docs/invariants.md): more
/// than any case goes down, so the frames `join_loop_flat` and `detach_loop_flat` count never
/// include a main-stack page first touched between their readings.
const REACH: usize = 256 << 10;

fn main() -> ExitCode {
    sumi_rt::touch_stack(REACH);
    // SAFETY: no other thread runs yet, so nothing reads the environment meanwhile.
    unsafe { std::env::set_var("PATH", PATH) };
    for (name, case) in CASES {
        match case() {
            Ok(()) => println!("{name} passed"),
            Err(why) => {
                println!("{name} FAILED: {why}");
                return ExitCode::FAILURE;
            }
        }
    }
    println!("all passed");
    ExitCode::SUCCESS
}

/// Starts a thread running `f`, or says why it could not.
fn spawn<T: Send + 'static>(
    f: impl FnOnce() -> T + Send + 'static,
) -> Result<JoinHandle<T>, String> {
    thread::Builder::new()
        .spawn(f)
        .map_err(|e| format!("cannot start a thread: {e}"))
}

/// Waits for `t` to end and returns what it returned.
fn join<T>(t: JoinHandle<T>) -> Result<T, String> {
    t.join().map_err(|_| "a thread panicked".to_string())
}

/// Locks `m`; a panic aborts the process here, so a lock is never poisoned.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn threads_count() -> Result<(), String> {
    let count = Arc::new(Mutex::new(0u64));
    // Released together: without the barrier a thread could finish before the next one
    // starts, and a broken lock would pass.
    let start = Arc::new(Barrier::new(4));
    let mut threads = Vec::new();
    for _ in 0..4 {
        let (count, start) = (Arc::clone(&count), Arc::clone(&start));
        threads.push(spawn(move || {
            start.wait();
            for _ in 0..10_000 {
                *lock(&count) += 1;
            }
        })?);
    }
    for t in threads {
        join(t)?;
    }
    let n = *lock(&count);
    if n != 40_000 {
        return Err(format!("counted {n}, not 40000"));
    }
    Ok(())
}

/// Whose turn it is, and how many round trips the other thread has finished.
struct Table {
    state: Mutex<(bool, u32)>,
    turned: Condvar,
}

const ROUND_TRIPS: u32 = 1000;

fn condvar_ping_pong() -> Result<(), String> {
    let table = Arc::new(Table {
        state: Mutex::new((false, 0)),
        turned: Condvar::new(),
    });
    let other = {
        let table = Arc::clone(&table);
        spawn(move || -> Result<(), String> {
            for i in 0..ROUND_TRIPS {
                let (mut state, waited) = table
                    .turned
                    .wait_timeout_while(lock(&table.state), WAIT, |s| !s.0)
                    .unwrap_or_else(PoisonError::into_inner);
                if waited.timed_out() {
                    return Err(format!("the other thread's turn {i} never came"));
                }
                state.0 = false;
                state.1 += 1;
                table.turned.notify_one();
            }
            Ok(())
        })?
    };
    for i in 0..ROUND_TRIPS {
        let mut state = lock(&table.state);
        state.0 = true;
        table.turned.notify_one();
        let (state, waited) = table
            .turned
            .wait_timeout_while(state, WAIT, |s| s.0)
            .unwrap_or_else(PoisonError::into_inner);
        if waited.timed_out() {
            return Err(format!("round trip {i} never came back"));
        }
        if state.1 != i + 1 {
            return Err(format!("round trip {i} came back as {}", state.1));
        }
    }
    join(other)??;
    Ok(())
}

static TRACKERS_MADE: AtomicUsize = AtomicUsize::new(0);
static TRACKERS_DROPPED: AtomicUsize = AtomicUsize::new(0);

/// A thread-local value that counts how often it is made and dropped.
struct Tracker;

impl Tracker {
    fn new() -> Tracker {
        TRACKERS_MADE.fetch_add(1, Ordering::SeqCst);
        Tracker
    }
}

impl Drop for Tracker {
    fn drop(&mut self) {
        TRACKERS_DROPPED.fetch_add(1, Ordering::SeqCst);
    }
}

thread_local! {
    static COUNTER: Cell<u64> = const { Cell::new(0) };
    static TRACKER: Tracker = Tracker::new();
}

fn thread_local_distinct() -> Result<(), String> {
    let start = Arc::new(Barrier::new(4));
    let mut threads = Vec::new();
    for k in 0..4u64 {
        let start = Arc::clone(&start);
        threads.push(spawn(move || -> Result<(), String> {
            TRACKER.with(|_| ());
            start.wait();
            let total = (k + 1) * 1000;
            for i in 0..total {
                COUNTER.set(COUNTER.get() + 1);
                if i % 100 == 0 {
                    thread::yield_now();
                }
            }
            match COUNTER.get() {
                n if n == total => Ok(()),
                n => Err(format!("thread {k} counted {n}, not {total}")),
            }
        })?);
    }
    for t in threads {
        join(t)??;
    }
    if COUNTER.get() != 0 {
        return Err(format!("the main thread's counter is {}", COUNTER.get()));
    }
    let made = TRACKERS_MADE.load(Ordering::SeqCst);
    let dropped = TRACKERS_DROPPED.load(Ordering::SeqCst);
    if made != 4 || dropped != 4 {
        return Err(format!(
            "thread-local values made {made} times and dropped {dropped} times, not 4 and 4"
        ));
    }
    Ok(())
}

/// A value the program's `.tdata` holds: over-aligned, so its thread-local area needs more than
/// the word alignment the thread pointer has.
#[repr(align(64))]
struct Wide(Cell<u64>);

thread_local! {
    static SEEDED: Cell<u64> = const { Cell::new(0x5eed_1234_abcd) };
    static WIDE: Wide = const { Wide(Cell::new(0x71de_0000_0001)) };
}

/// Checks `SEEDED` and `WIDE` on this thread: their initial values and `WIDE`'s alignment,
/// then that writes stay on this thread's copy.
fn check_tdata(who: &str) -> Result<(), String> {
    let seeded = SEEDED.get();
    if seeded != 0x5eed_1234_abcd {
        return Err(format!("{who}: a thread-local starts as {seeded:#x}"));
    }
    WIDE.with(|w| {
        let at = std::ptr::from_ref(w) as usize;
        if !at.is_multiple_of(64) {
            return Err(format!("{who}: an align(64) thread-local sits at {at:#x}"));
        }
        if w.0.get() != 0x71de_0000_0001 {
            return Err(format!(
                "{who}: the over-aligned one starts as {:#x}",
                w.0.get()
            ));
        }
        Ok(())
    })?;
    SEEDED.set(1);
    WIDE.with(|w| w.0.set(2));
    Ok(())
}

fn tdata_initial_values() -> Result<(), String> {
    // The main thread first (no other case touches these two), then threads that read before
    // they write, started together.
    check_tdata("the main thread")?;
    let start = Arc::new(Barrier::new(4));
    let mut threads = Vec::new();
    for k in 0..4 {
        let start = Arc::clone(&start);
        threads.push(spawn(move || {
            start.wait();
            check_tdata(&format!("thread {k}"))
        })?);
    }
    for t in threads {
        join(t)??;
    }
    if SEEDED.get() != 1 {
        return Err("a thread's write reached the main thread's copy".to_string());
    }
    Ok(())
}

fn timed_wait_times_out() -> Result<(), String> {
    let asked = Duration::from_millis(50);
    let lock = Mutex::new(());
    let turned = Condvar::new();
    let start = Instant::now();
    let (_guard, result) = turned
        .wait_timeout(lock.lock().unwrap_or_else(PoisonError::into_inner), asked)
        .unwrap_or_else(PoisonError::into_inner);
    let took = start.elapsed();
    if !result.timed_out() {
        return Err("a wait nothing notified did not time out".to_string());
    }
    if took < asked {
        return Err(format!("wait_timeout({asked:?}) took {took:?}"));
    }
    Ok(())
}

fn sleep_at_least() -> Result<(), String> {
    let asked = Duration::from_millis(50);
    let start = Instant::now();
    thread::sleep(asked);
    let took = start.elapsed();
    if took < asked {
        return Err(format!("sleep({asked:?}) took {took:?}"));
    }
    Ok(())
}

fn once_runs_once() -> Result<(), String> {
    let cell = Arc::new(OnceLock::new());
    let runs = Arc::new(AtomicUsize::new(0));
    let start = Arc::new(Barrier::new(8));
    let mut threads = Vec::new();
    for k in 0..8usize {
        let (cell, runs, start) = (Arc::clone(&cell), Arc::clone(&runs), Arc::clone(&start));
        threads.push(spawn(move || {
            start.wait();
            *cell.get_or_init(|| {
                runs.fetch_add(1, Ordering::SeqCst);
                // Give the others time to arrive while it runs.
                thread::yield_now();
                k
            })
        })?);
    }
    let mut seen = Vec::new();
    for t in threads {
        seen.push(join(t)?);
    }
    let runs = runs.load(Ordering::SeqCst);
    if runs != 1 {
        return Err(format!("the initialiser ran {runs} times"));
    }
    if seen.iter().any(|&v| v != seen[0]) {
        return Err(format!("the threads saw {seen:?}"));
    }
    Ok(())
}

fn instant_monotonic() -> Result<(), String> {
    let base = Instant::now();
    // Nanoseconds after `base` of the latest reading any thread has published.
    let latest = Arc::new(AtomicU64::new(0));
    // A bit per core a reading was taken on.
    let cores = Arc::new(AtomicU64::new(0));
    for round in 1..=MONOTONIC_ROUNDS {
        let start = Arc::new(Barrier::new(4));
        let mut threads = Vec::new();
        for _ in 0..4 {
            let (latest, cores, start) =
                (Arc::clone(&latest), Arc::clone(&cores), Arc::clone(&start));
            threads.push(spawn(move || -> Result<(), String> {
                start.wait();
                for _ in 0..2500 {
                    // Acquire: pairs with the `fetch_max` that published it, which came after
                    // that thread's reading.
                    let before = latest.load(Ordering::Acquire);
                    let core = sumi_sys::cpu_current();
                    let now = Instant::now()
                        .checked_duration_since(base)
                        .ok_or("a reading before the first one")?;
                    let now =
                        u64::try_from(now.as_nanos()).map_err(|_| "a reading past 2^64 ns")?;
                    if now < before {
                        return Err(format!(
                            "a reading at {now} ns on core {core} after one at {before} ns"
                        ));
                    }
                    // Release: see the load above.
                    latest.fetch_max(now, Ordering::AcqRel);
                    cores.fetch_or(1 << core.min(63), Ordering::Relaxed);
                }
                Ok(())
            })?);
        }
        for t in threads {
            join(t)??;
        }
        let seen = cores.load(Ordering::Relaxed).count_ones();
        if seen >= 2 {
            println!("instant_monotonic: {round} round(s) of 10000 readings on {seen} cores");
            return Ok(());
        }
    }
    Err(format!(
        "{MONOTONIC_ROUNDS} rounds of readings all ran on one core"
    ))
}

/// How many threads a round of `join_loop_flat` and `detach_loop_flat` starts.
const LOOP_THREADS: usize = 256;
/// The rounds after the warm-up: 4096 threads, so a leak of one small heap block (32 bytes)
/// per thread shows as two 64 KiB heap chunks.
const MEASURED_ROUNDS: usize = 16;
/// What `detach_loop_flat` allows its usage to grow by. A step's detached thread may still be
/// alive while the step's two scoped threads run, or have ended before them: by chance, so a
/// measured round may have one more thread alive at once than the warm-up had (three of a
/// step's, not two), and that one needs a fresh range and handle-table room. Since phase 7.5b
/// a thread's range is its 2 MiB default stack and its area, so a fresh one takes one or two
/// page tables of its own (one per 2 MiB of the zone; the kernel keeps them after an unmap):
/// 12 frames are room for about four fresh ranges (rule E1: page tables of fresh ranges are
/// given as a bound), where one can come.
///
/// The overlap is held to that by the test, not left to chance (the final review's flake
/// table): each step waits for its detached thread to end before the next step starts one
/// (`only_main_runs`). Before, a detached thread that lived on under load, over several
/// steps, added a range a step, and one full run in eight grew by 16 frames against this
/// bound (phase 7.5b Task 9), with every thread ended and the kernel bytes unchanged. The
/// first runs with the bound at 12 had used none of it (184 frames to 184; review of Task 3,
/// m-9).
///
/// A thread that is never reaped keeps its thread-local page, the stack pages it touched and
/// its kernel thread object, which the kernel-byte bound sees: a leak grows with the 4 096
/// threads, by thousands of frames, not by a range's page tables.
const DETACH_SLACK_FRAMES: u64 = 12;
const DETACH_SLACK_KERNEL_BYTES: u64 = 2 * 4096;

/// The usage of the `job` this program was given (its leaf, where it runs, is below it) once
/// only the main thread runs: it waits (at most [`WAIT`]) for every other thread to end, then
/// starts and joins one, so `std` reaps every ended thread it has listed.
fn settled_usage(job: Handle) -> Result<sumi_sys::JobLimits, String> {
    only_main_runs(job)?;
    join(spawn(|| ())?)?;
    sumi_sys::job_usage(job).map_err(|e| format!("job_usage: {e:?}"))
}

/// Waits (at most [`WAIT`]) until `job` has one thread, the main one: every other has ended.
/// It gives the processor up first, which is nearly always enough for a thread that does
/// nothing, and sleeps only if that was not.
fn only_main_runs(job: Handle) -> Result<(), String> {
    let deadline = Instant::now() + WAIT;
    for tries in 0u32.. {
        let usage = sumi_sys::job_usage(job).map_err(|e| format!("job_usage: {e:?}"))?;
        if usage.threads == 1 {
            break;
        }
        if Instant::now() > deadline {
            return Err(format!("{} threads still alive", usage.threads));
        }
        if tries < 16 {
            thread::yield_now();
        } else {
            thread::sleep(Duration::from_millis(1));
        }
    }
    Ok(())
}

/// Runs `round` once (a warm-up), then [`MEASURED_ROUNDS`] times, and compares the settled
/// usage after the warm-up with that after the last, allowing `frames` and `kernel_bytes` of
/// growth.
fn usage_stays_flat(
    round: impl Fn(Handle) -> Result<(), String>,
    frames: u64,
    kernel_bytes: u64,
) -> Result<(), String> {
    // Closed when this returns.
    let owned = std::os::sumi::startup::take("job").ok_or("no job handle")?;
    let job = Handle(owned.as_raw_handle());
    round(job)?;
    let before = settled_usage(job)?;
    for _ in 0..MEASURED_ROUNDS {
        round(job)?;
    }
    let after = settled_usage(job)?;
    if after.frames > before.frames + frames
        || after.kernel_bytes > before.kernel_bytes + kernel_bytes
        || after.threads != before.threads
    {
        return Err(format!(
            "usage went from {} frames, {} kernel bytes, {} threads to {} frames, {} kernel \
             bytes, {} threads",
            before.frames,
            before.kernel_bytes,
            before.threads,
            after.frames,
            after.kernel_bytes,
            after.threads
        ));
    }
    println!(
        "{} frames, {} kernel bytes before; {} frames, {} kernel bytes after",
        before.frames, before.kernel_bytes, after.frames, after.kernel_bytes
    );
    Ok(())
}

fn join_loop_flat() -> Result<(), String> {
    usage_stays_flat(
        |_| {
            for _ in 0..LOOP_THREADS {
                join(spawn(|| ())?)?;
            }
            Ok(())
        },
        0,
        0,
    )
}

fn detach_loop_flat() -> Result<(), String> {
    usage_stays_flat(
        |job| {
            for _ in 0..LOOP_THREADS / 3 {
                drop(spawn(|| ())?);
                thread::scope(|s| -> Result<(), String> {
                    for _ in 0..2 {
                        thread::Builder::new()
                            .spawn_scoped(s, || ())
                            .map_err(|e| format!("cannot start a scoped thread: {e}"))?;
                    }
                    Ok(())
                })?;
                // The step's detached thread has ended before the next step starts one
                // ([`DETACH_SLACK_FRAMES`]: at most three of a step's threads alive at once).
                only_main_runs(job)?;
            }
            Ok(())
        },
        DETACH_SLACK_FRAMES,
        DETACH_SLACK_KERNEL_BYTES,
    )
}

/// `Ok(v)`, or the error said with `what`.
fn ok<T, E: std::fmt::Display>(r: Result<T, E>, what: &str) -> Result<T, String> {
    r.map_err(|e| format!("{what}: {e}"))
}

/// `r` must fail with `kind`.
fn fails_with<T>(r: std::io::Result<T>, kind: ErrorKind, what: &str) -> Result<(), String> {
    match r {
        Ok(_) => Err(format!("{what} succeeded")),
        Err(e) if e.kind() == kind => Ok(()),
        Err(e) => Err(format!("{what}: {e} ({:?}), not {kind:?}", e.kind())),
    }
}

/// The file at `path` (absolute, in this process's view) as `sumi-rt`'s client reads it.
fn rt_read(path: &str) -> Result<Vec<u8>, String> {
    let root = sumi_rt::ns::root().ok_or("sumi_rt::ns::root: none")?;
    let opened = sumi_rt::ns::open(root, path, 0, sumi_sys::WAIT_FOREVER);
    let _ = sumi_sys::handle_close(root);
    let (conn, _) = opened.map_err(|s| format!("sumi_rt::ns::open({path}): status {s}"))?;
    let bytes = sumi_rt::file::read_all(conn, 1 << 20, sumi_sys::WAIT_FOREVER);
    let _ = sumi_sys::handle_close(conn);
    bytes.map_err(|s| format!("sumi_rt::file::read_all({path}): status {s}"))
}

fn fs_reads_boot() -> Result<(), String> {
    let by_std = ok(fs::read(SERVICES_CONF), "std::fs::read")?;
    let by_rt = rt_read(SERVICES_CONF)?;
    if by_std != by_rt || by_std.is_empty() {
        return Err(format!(
            "std read {} bytes, sumi-rt {} bytes, not the same",
            by_std.len(),
            by_rt.len()
        ));
    }
    let mut names = Vec::new();
    for entry in ok(fs::read_dir("/boot"), "read_dir(/boot)")? {
        let entry = ok(entry, "an entry of /boot")?;
        names.push(entry.file_name().to_string_lossy().into_owned());
    }
    for want in ["bin", "etc"] {
        if !names.iter().any(|n| n == want) {
            return Err(format!("/boot holds {names:?}, without {want}"));
        }
    }
    if !ok(fs::metadata("/boot/bin"), "metadata(/boot/bin)")?.is_dir() {
        return Err("/boot/bin is not a directory".to_string());
    }
    let meta = ok(fs::metadata(SERVICES_CONF), "metadata(services.conf)")?;
    if !meta.is_file() || meta.len() != by_std.len() as u64 {
        return Err(format!("services.conf's metadata says {meta:?}"));
    }
    Ok(())
}

fn fs_errors() -> Result<(), String> {
    fails_with(
        File::open("/boot/nope"),
        ErrorKind::NotFound,
        "open(/boot/nope)",
    )?;
    fails_with(
        File::create("/boot/x"),
        ErrorKind::PermissionDenied,
        "File::create(/boot/x)",
    )?;
    fails_with(
        fs::read("/boot/bin"),
        ErrorKind::IsADirectory,
        "read(/boot/bin)",
    )
}

fn cwd_relative() -> Result<(), String> {
    let result = cwd_relative_in_etc();
    // Back to `/` whatever happened, for the cases after this one.
    ok(std::env::set_current_dir("/"), "set_current_dir(/)")?;
    result
}

fn cwd_relative_in_etc() -> Result<(), String> {
    let whole = ok(fs::read(SERVICES_CONF), "read(services.conf)")?;
    ok(
        std::env::set_current_dir("/boot/etc"),
        "set_current_dir(/boot/etc)",
    )?;
    for relative in [
        "services.conf",
        "../etc/./services.conf",
        "../../boot/etc/services.conf",
    ] {
        if ok(fs::read(relative), relative)? != whole {
            return Err(format!("{relative} read other bytes"));
        }
    }
    let cwd = ok(std::env::current_dir(), "current_dir")?;
    if cwd != Path::new("/boot/etc") {
        return Err(format!("current_dir() is {cwd:?}"));
    }
    fails_with(
        std::env::set_current_dir("/boot/etc/services.conf"),
        ErrorKind::NotADirectory,
        "set_current_dir(services.conf)",
    )?;
    let cwd = ok(std::env::current_dir(), "current_dir")?;
    if cwd != Path::new("/boot/etc") {
        return Err(format!("a refused set_current_dir moved to {cwd:?}"));
    }
    Ok(())
}

/// Waits (at most [`WAIT`]) for `child` to end; one still running is killed and the case fails.
fn wait_child(child: &mut Child) -> Result<ExitStatus, String> {
    let start = Instant::now();
    loop {
        if let Some(status) = ok(child.try_wait(), "try_wait")? {
            return Ok(status);
        }
        if start.elapsed() > WAIT {
            let _ = child.kill();
            return Err(format!("the child had not ended after {WAIT:?}"));
        }
        thread::sleep(Duration::from_millis(10));
    }
}

/// `std-child` with `arg`, its log through a duplicate of this process's `debug_log` (so that
/// a panic of it would show).
fn std_child(arg: &str) -> Command {
    let mut cmd = Command::new("std-child");
    cmd.arg(arg);
    if let Some(log) = std::os::sumi::startup::take("debug_log") {
        cmd.handle("debug_log", log);
    }
    cmd
}

fn command_runs_child() -> Result<(), String> {
    let mut child = ok(
        std_child("7")
            .env("Y", "2")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn(),
        "spawn std-child 7",
    )?;
    let mut stdin = child.stdin.take().ok_or("no stdin pipe")?;
    ok(stdin.write_all(&[b'x'; 1000]), "writing to the child")?;
    drop(stdin);
    let mut out = String::new();
    let mut stdout = child.stdout.take().ok_or("no stdout pipe")?;
    ok(stdout.read_to_string(&mut out), "reading the child")?;
    let status = wait_child(&mut child)?;
    let lines: Vec<&str> = out.lines().collect();
    for want in [
        r#"args ["std-child", "7"]"#,
        r#"handles ["ctl", "debug_log", "fd:0", "fd:1", "ns"]"#,
        "ns works",
        "Y=2",
        "PATH=/boot/bin",
        "stdin 1000",
    ] {
        if !lines.contains(&want) {
            return Err(format!("the child wrote {out:?}, without {want:?}"));
        }
    }
    if status.code() != Some(7) {
        return Err(format!("the child ended with {status}"));
    }
    Ok(())
}

fn command_kill() -> Result<(), String> {
    let mut child = ok(
        std_child("sleep").stdin(Stdio::null()).spawn(),
        "spawn std-child sleep",
    )?;
    if ok(child.try_wait(), "try_wait")?.is_some() {
        return Err("the sleeping child had already ended".to_string());
    }
    ok(child.kill(), "kill")?;
    let status = wait_child(&mut child)?;
    if status.code().is_some() || status.success() {
        return Err(format!("the killed child ended with {status}"));
    }
    Ok(())
}

fn parallel_opens() -> Result<(), String> {
    let mut files = Vec::new();
    for entry in ok(fs::read_dir("/boot/bin"), "read_dir(/boot/bin)")? {
        let path = ok(entry, "an entry of /boot/bin")?.path();
        let size = ok(fs::metadata(&path), "metadata")?.len();
        files.push((path, size));
    }
    // Different sizes make a reply given to the wrong thread show.
    files.sort_by_key(|&(_, size)| size);
    files.dedup_by_key(|&mut (_, size)| size);
    if files.len() < 8 {
        return Err(format!(
            "/boot/bin has {} sizes of file, not 8",
            files.len()
        ));
    }
    let start = Arc::new(Barrier::new(8));
    let mut threads = Vec::new();
    for (path, size) in files.into_iter().take(8) {
        let start = Arc::clone(&start);
        threads.push(spawn(move || -> Result<(), String> {
            start.wait();
            for i in 0..50 {
                let got = ok(fs::metadata(&path), "metadata")?.len();
                if got != size {
                    return Err(format!("{path:?}: call {i} said {got} bytes, not {size}"));
                }
            }
            Ok(())
        })?);
    }
    for t in threads {
        join(t)??;
    }
    Ok(())
}

fn stdout_reader_gone() -> Result<(), String> {
    let mut child = ok(
        std_child("0")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn(),
        "spawn std-child 0",
    )?;
    drop(child.stdout.take());
    let mut stdin = child.stdin.take().ok_or("no stdin pipe")?;
    // The child reads all of it before it writes; if it ended early anyway, the write here
    // is `BrokenPipe`, which is not this case's to judge: its status says what happened.
    match stdin.write_all(&vec![b'x'; 100_000]) {
        Ok(()) => {}
        Err(e) if e.kind() == ErrorKind::BrokenPipe => {}
        Err(e) => return Err(format!("writing to the child: {e}")),
    }
    drop(stdin);
    let status = wait_child(&mut child)?;
    if status.code() != Some(141) {
        return Err(format!("the child ended with {status}, not 141"));
    }
    Ok(())
}

fn interrupt_opt_in() -> Result<(), String> {
    let mut child = ok(
        std_child("interrupt").stdin(Stdio::null()).spawn(),
        "spawn std-child interrupt",
    )?;
    let result = interrupt(&child);
    if result.is_err() {
        let _ = child.kill();
    }
    result?;
    let status = wait_child(&mut child)?;
    if status.code() != Some(0) {
        return Err(format!("the interrupted child ended with {status}"));
    }
    Ok(())
}

/// Waits for `child`'s `HandlesInterrupts` on its `ctl`, then sends it `Interrupt`.
fn interrupt(child: &Child) -> Result<(), String> {
    let ctl = Handle(child.ctl());
    let deadline = sumi_sys::clock_get() + WAIT.as_nanos() as u64;
    let mut buf = [0u8; HEADER_LEN];
    let mut handles = [Handle(0); 1];
    let mut info = MsgInfo::default();
    loop {
        match sumi_sys::channel_read(ctl, &mut buf, &mut handles, &mut info) {
            Ok(()) => break,
            Err(sumi_sys::Error::ShouldWait) => {
                sumi_sys::wait_one(ctl, SIG_READABLE | SIG_PEER_CLOSED, deadline)
                    .map_err(|e| format!("waiting for HandlesInterrupts: {e:?}"))?;
            }
            Err(e) => return Err(format!("reading ctl: {e:?}")),
        }
    }
    if info.handles != 0 {
        return Err("HandlesInterrupts came with handles".to_string());
    }
    let got = Message::decode(&buf[..(info.bytes as usize).min(HEADER_LEN)]);
    if got != Ok(Message::HandlesInterrupts) {
        return Err(format!("ctl said {got:?}, not HandlesInterrupts"));
    }
    let n = ok(Message::Interrupt.encode(&mut buf), "encoding Interrupt")?;
    sumi_sys::channel_write(ctl, &buf[..n], &[]).map_err(|e| format!("sending Interrupt: {e:?}"))
}

fn one_heap() -> Result<(), String> {
    // `sumi-rt` allocates through the global allocator: `std`'s.
    let by_rt = rt_read(SERVICES_CONF)?;
    let boxed = Box::new([7u8; 4096]);
    let layout = Layout::from_size_align(256 * 1024, 4096).map_err(|e| e.to_string())?;
    // SAFETY: `layout` has a non-zero size.
    let block = unsafe { System.alloc(layout) };
    if block.is_null() {
        return Err("std's heap could not grow: something else maps its addresses".to_string());
    }
    let start = block as usize;
    let end = start + layout.size();
    let apart = |p: usize, len: usize| p + len <= start || p >= end;
    let result = if !apart(boxed.as_ptr() as usize, boxed.len())
        || !apart(by_rt.as_ptr() as usize, by_rt.len())
    {
        Err("std's heap gave memory already in use".to_string())
    } else {
        // SAFETY: `block` is `layout.size()` bytes, just allocated and not shared.
        unsafe { block.write_bytes(1, layout.size()) };
        Ok(())
    };
    // SAFETY: `block` came from `System.alloc` with `layout`, and is freed once.
    unsafe { System.dealloc(block, layout) };
    result
}

/// The opens `opens_outrun_the_queue` makes at once: more than a channel's queue holds (64).
const QUEUED_OPENS: usize = 80;

fn opens_outrun_the_queue() -> Result<(), String> {
    let (client, server) = sumi_sys::channel_create().map_err(|e| format!("channel: {e:?}"))?;
    // SAFETY: `client` was just made and nothing else owns it; the command takes it.
    let ns = unsafe { OwnedHandle::from_raw_handle(client.0) };
    let spawned = std_child("opens")
        .arg(QUEUED_OPENS.to_string())
        .stdin(Stdio::null())
        .handle("ns", ns)
        .spawn();
    let result = match spawned {
        Ok(mut child) => {
            let served = serve_opens(server, &mut child);
            if served.is_err() {
                let _ = child.kill();
            }
            served
                .and_then(|()| wait_child(&mut child))
                .and_then(|status| match status.code() {
                    Some(0) => Ok(()),
                    _ => Err(format!("std-child opens ended with {status}")),
                })
        }
        Err(e) => Err(format!("spawn std-child opens: {e}")),
    };
    let _ = sumi_sys::handle_close(server);
    result
}

/// Lets the child's opens fill `server`'s queue (64 messages; channel ends cannot be
/// duplicated, so nothing here can probe it: with opens that fail on a full queue, as before
/// the fix, this case fails), then answers [`QUEUED_OPENS`] `Open`s as directories.
fn serve_opens(server: Handle, child: &mut Child) -> Result<(), String> {
    let deadline = sumi_sys::clock_get() + WAIT.as_nanos() as u64;
    sumi_sys::wait_one(server, SIG_READABLE, deadline)
        .map_err(|e| format!("waiting for the first Open: {e:?}"))?;
    // The child's threads are released together; give them all time to write.
    thread::sleep(Duration::from_secs(2));
    let mut served = 0;
    let mut buf = [0u8; 2048];
    let mut handles = [Handle(0); 4];
    while served < QUEUED_OPENS {
        if sumi_sys::clock_get() > deadline {
            return Err(format!("{served} of {QUEUED_OPENS} opens came"));
        }
        let mut info = MsgInfo::default();
        match sumi_sys::channel_read(server, &mut buf, &mut handles, &mut info) {
            Ok(()) => {}
            Err(Error::ShouldWait) => {
                if ok(child.try_wait(), "try_wait")?.is_some() {
                    return Err(format!(
                        "the child ended after {served} of {QUEUED_OPENS} opens came"
                    ));
                }
                let soon = sumi_sys::clock_get() + 50_000_000;
                let _ = sumi_sys::wait_one(server, SIG_READABLE, soon);
                continue;
            }
            Err(e) => {
                let status = wait_child(child).map(|s| s.to_string());
                return Err(format!(
                    "reading Open {served}: {e:?} (the child: {})",
                    status.unwrap_or_else(|e| e)
                ));
            }
        }
        let got = &handles[..(info.handles as usize).min(handles.len())];
        let bytes = &buf[..(info.bytes as usize).min(buf.len())];
        let decoded = Open::decode(bytes);
        let answered = match (decoded, got) {
            (Ok(_), &[end]) => sumi_rt::serve::on_open(end, OK, kind::DIR)
                .map(|()| {
                    let _ = sumi_sys::handle_close(end);
                })
                .map_err(|e| format!("answering an Open: {e:?}")),
            _ => {
                for &h in got {
                    let _ = sumi_sys::handle_close(h);
                }
                Err(format!(
                    "not an Open with its end: {} handles, status {:?}",
                    got.len(),
                    decoded.err()
                ))
            }
        };
        answered?;
        served += 1;
    }
    Ok(())
}

/// `stream_write` on `h` must be refused with `AccessDenied`.
fn refuses_write(h: u64, what: &str) -> Result<(), String> {
    match sumi_sys::stream_write(Handle(h), b"x") {
        Err(Error::AccessDenied) => Ok(()),
        other => Err(format!("a write on {what}: {other:?}, not AccessDenied")),
    }
}

/// `stream_read` on `h` must be refused with `AccessDenied`.
fn refuses_read(h: u64, what: &str) -> Result<(), String> {
    match sumi_sys::stream_read(Handle(h), &mut [0u8; 8]) {
        Err(Error::AccessDenied) => Ok(()),
        other => Err(format!("a read on {what}: {other:?}, not AccessDenied")),
    }
}

/// A program on a console that does not answer (the final fix wave: final review M-3, Task 6
/// m-8 and m-9). `std-child terminal` is started marked a terminal on all three streams, with
/// a `tty` connection whose other end this case holds and never reads.
///
/// - Its request to the terminal ends with `TimedOut` after `std`'s deadline: a console that
///   dropped a reply (it had no kernel memory to write it) no longer holds its asker for
///   ever.
/// - A mark alone is no terminal: its stdin (`Stdio::null()`, no handle) and its stderr (this
///   service has none to inherit) are not one; its stdout, a stream with the mark, is.
fn silent_console() -> Result<(), String> {
    let (ours, theirs) = sumi_sys::channel_create().map_err(|e| format!("channel: {e:?}"))?;
    // SAFETY: both ends were just made and are owned by nothing else.
    let (ours, theirs) = unsafe {
        (
            OwnedHandle::from_raw_handle(ours.0),
            OwnedHandle::from_raw_handle(theirs.0),
        )
    };
    let mut child = ok(
        std_child("terminal")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .handle("tty", theirs)
            .terminal(0b111)
            .spawn(),
        "spawn std-child terminal",
    )?;
    let status = wait_child(&mut child)?;
    drop(ours);
    match status.code() {
        Some(12) => Ok(()),
        Some(code @ 10..=17) => Err(format!(
            "is_terminal said {:#05b} of stdin, stdout and stderr (bits 0, 1, 2), not 0b010",
            code - 10
        )),
        Some(31) => Err("the request was answered".into()),
        Some(33) => Err("the request did not end at its deadline".into()),
        _ => Err(format!("the child ended with {status}")),
    }
}

fn pipe_directions() -> Result<(), String> {
    let (mut reader, mut writer) = ok(std::io::pipe(), "pipe")?;
    refuses_write(reader.as_raw_handle(), "the read end")?;
    refuses_read(writer.as_raw_handle(), "the write end")?;
    // Its own directions still work, and a clone keeps the same narrowing.
    ok(writer.write_all(b"ab"), "writing the pipe")?;
    let mut two = [0u8; 2];
    ok(reader.read_exact(&mut two), "reading the pipe")?;
    let (reader2, writer2) = (
        ok(reader.try_clone(), "cloning the read end")?,
        ok(writer.try_clone(), "cloning the write end")?,
    );
    refuses_write(reader2.as_raw_handle(), "a clone of the read end")?;
    refuses_read(writer2.as_raw_handle(), "a clone of the write end")?;
    // A child's piped ends: this process keeps stdin's write end and stdout's read end.
    let mut child = ok(
        std_child("0")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn(),
        "spawn std-child 0",
    )?;
    let checked = (|| {
        let stdin = child.stdin.as_ref().ok_or("no stdin pipe")?;
        let stdout = child.stdout.as_ref().ok_or("no stdout pipe")?;
        refuses_read(stdin.as_raw_handle(), "a child's stdin")?;
        refuses_write(stdout.as_raw_handle(), "a child's stdout")
    })();
    drop(child.stdin.take());
    let mut out = Vec::new();
    if let Some(mut stdout) = child.stdout.take() {
        let _ = stdout.read_to_end(&mut out);
    }
    let status = wait_child(&mut child)?;
    checked?;
    if status.code() != Some(0) {
        return Err(format!("std-child 0 ended with {status}"));
    }
    Ok(())
}

/// This program's `job` (a duplicate with its rights: `std` keeps its own).
fn own_job() -> Result<OwnedHandle, String> {
    std::os::sumi::startup::take("job").ok_or_else(|| "this program has no job".to_string())
}

/// Reads `child`'s piped stdout to its end, then waits for it.
fn output_of(child: &mut Child) -> Result<(String, ExitStatus), String> {
    let mut out = String::new();
    let mut stdout = child.stdout.take().ok_or("no stdout pipe")?;
    ok(stdout.read_to_string(&mut out), "reading the child")?;
    let status = wait_child(child)?;
    Ok((out, status))
}

fn std_passes_the_cmdline() -> Result<(), String> {
    let mut child = ok(
        std_child("a b")
            .arg("é")
            .handle("job", own_job()?)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn(),
        "spawn std-child \"a b\" é",
    )?;
    let (out, status) = output_of(&mut child)?;
    if out != "cmdline std-child a b é\n" || status.code() != Some(0) {
        return Err(format!(
            "the child wrote {out:?} and ended with {status}, not \"cmdline std-child a b é\""
        ));
    }
    Ok(())
}

fn std_passes_session_on() -> Result<(), String> {
    // More than `SESSION_RIGHTS` (`MANAGE`, `SPAWN`): what the child hands on must be narrowed.
    let session = own_job()?;
    let mut child = ok(
        std_child("session")
            .handle("job", own_job()?)
            .session(Some(session))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn(),
        "spawn std-child session",
    )?;
    let (out, status) = output_of(&mut child)?;
    let lines: Vec<&str> = out.lines().collect();
    let want = [
        format!("default session {SESSION_RIGHTS:#x}"),
        "none session none".to_string(),
    ];
    if lines != want || status.code() != Some(0) {
        return Err(format!(
            "the child wrote {out:?} and ended with {status}, not {want:?}"
        ));
    }
    Ok(())
}

fn no_memory_reads_not_enough_memory() -> Result<(), String> {
    let (client, server) = sumi_sys::channel_create().map_err(|e| format!("channel: {e:?}"))?;
    // SAFETY: `client` was just made and nothing else owns it; the command takes it.
    let ns = unsafe { OwnedHandle::from_raw_handle(client.0) };
    let spawned = std_child("open-error")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .handle("ns", ns)
        .spawn();
    let result = match spawned {
        Ok(mut child) => {
            let answered = answer_open(server, from_error(Error::NoMemory));
            if answered.is_err() {
                let _ = child.kill();
            }
            answered.and_then(|()| output_of(&mut child))
        }
        Err(e) => Err(format!("spawn std-child open-error: {e}")),
    };
    let _ = sumi_sys::handle_close(server);
    let (out, status) = result?;
    let want = "error OutOfMemory: not enough memory\n";
    if out != want || status.code() != Some(0) {
        return Err(format!(
            "the child wrote {out:?} and ended with {status}, not {want:?}"
        ));
    }
    Ok(())
}

/// Answers the first `Open` that comes on `server` with `status` (at most [`WAIT`]).
fn answer_open(server: Handle, status: sumi_proto::Status) -> Result<(), String> {
    let deadline = sumi_sys::clock_get() + WAIT.as_nanos() as u64;
    sumi_sys::wait_one(server, SIG_READABLE, deadline)
        .map_err(|e| format!("waiting for the Open: {e:?}"))?;
    let mut buf = [0u8; 2048];
    let mut handles = [Handle(0); 4];
    let mut info = MsgInfo::default();
    sumi_sys::channel_read(server, &mut buf, &mut handles, &mut info)
        .map_err(|e| format!("reading the Open: {e:?}"))?;
    let got = &handles[..(info.handles as usize).min(handles.len())];
    let bytes = &buf[..(info.bytes as usize).min(buf.len())];
    match (Open::decode(bytes), got) {
        // `on_open` closes the end after an answer that is not `OK`.
        (Ok(_), &[end]) => sumi_rt::serve::on_open(end, status, 0)
            .map_err(|e| format!("answering the Open: {e:?}")),
        (decoded, _) => {
            for &h in got {
                let _ = sumi_sys::handle_close(h);
            }
            Err(format!(
                "not an Open with its end: {} handles, status {:?}",
                got.len(),
                decoded.err()
            ))
        }
    }
}

fn cap_refusal_reads_not_enough_memory() -> Result<(), String> {
    let job = own_job()?;
    let none = JobLimits {
        processes: 0,
        ..JobLimits::UNLIMITED
    };
    let capped = sumi_sys::job_create(Handle(job.as_raw_handle()), &none, 0)
        .map_err(|e| format!("job_create: {e:?}"))?;
    // SAFETY: `capped` was just made and nothing else owns it; the command takes it.
    let capped = unsafe { OwnedHandle::from_raw_handle(capped.0) };
    match std_child("7").stdin(Stdio::null()).job(capped).spawn() {
        Ok(mut child) => {
            let _ = child.kill();
            let _ = child.wait();
            Err("a child started in a job that allows no process".to_string())
        }
        Err(e)
            if e.kind() == ErrorKind::OutOfMemory
                && e.to_string().contains("not enough memory") =>
        {
            Ok(())
        }
        Err(e) => Err(format!(
            "the start was refused with {e} ({:?}), not \"not enough memory\"",
            e.kind()
        )),
    }
}
