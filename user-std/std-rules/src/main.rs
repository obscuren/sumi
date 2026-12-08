//! The rules `std` keeps on Sumi (plan 7b Task 5): threads, thread-locals, locks and time. The
//! services boot runs it as `stdrules`. It runs each case in order and prints `<case> passed`
//! (the log shows `stdrules  <case> passed`), then `all passed`; at the first case that does
//! not hold it prints `<case> FAILED: <reason>` and exits 1, which `supervisor` logs as
//! `stdrules crashed (exited with 1)` and xtask fails the boot on.
//!
//! - `threads_count`: 4 threads each add 1 to a `Mutex<u64>` 10 000 times: 40 000.
//! - `condvar_ping_pong`: the main thread and one other hand a turn back and forth 1000
//!   times through a `Mutex` and a `Condvar` (each wait bounded by [`WAIT`]).
//! - `thread_local_distinct`: 4 threads, running together, each count a `thread_local!`
//!   counter to their own total and see only it; the main thread's stays 0. A lazily made
//!   `thread_local!` value with `Drop` is made 4 times and dropped 4 times once the 4 joins
//!   have returned (plan 7b ruling G11: each thread runs its destructors before it ends).
//! - `sleep_at_least`: `sleep(50 ms)` takes at least 50 ms by `Instant`.
//! - `once_runs_once`: 8 threads released together race a `OnceLock`: its initialiser runs
//!   once and all 8 see its value.
//! - `instant_monotonic`: 4 threads take 10 000 readings of `Instant` between them; none is
//!   earlier than the latest one any thread had published before it read the clock. A round is
//!   repeated (at most [`MONOTONIC_ROUNDS`] times) until the readings were taken on at least two
//!   cores, so the check crosses cores.

use std::cell::Cell;
use std::process::ExitCode;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Barrier, Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// The longest any one wait of a case may take before the case fails (no case hangs).
const WAIT: Duration = Duration::from_secs(20);
/// The most rounds `instant_monotonic` takes to see two cores.
const MONOTONIC_ROUNDS: usize = 10;

type Case = fn() -> Result<(), String>;

const CASES: &[(&str, Case)] = &[
    ("threads_count", threads_count),
    ("condvar_ping_pong", condvar_ping_pong),
    ("thread_local_distinct", thread_local_distinct),
    ("sleep_at_least", sleep_at_least),
    ("once_runs_once", once_runs_once),
    ("instant_monotonic", instant_monotonic),
];

fn main() -> ExitCode {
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
    let mut threads = Vec::new();
    for _ in 0..4 {
        let count = Arc::clone(&count);
        threads.push(spawn(move || {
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
