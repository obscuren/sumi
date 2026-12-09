//! The fude-start boot's stack checks (phase 7.5b Task 3; spec §3, §6):
//!
//! - `stacktest deep <MiB>`: recurses through that much of its main stack (8 MiB, fill-on-touch:
//!   invariant M10) and prints `deep <MiB> ok`.
//! - `stacktest thread <MiB> [deep]`: starts a thread with a stack of that size and, with
//!   `deep`, recurses through all of it but the last [`THREAD_MARGIN`] (the thread's own start
//!   lies there); prints `thread <MiB> ok`. A size over the most (256 MiB) is refused by
//!   `std` with `a thread's stack may be at most 256 MiB`, said on stderr (exit 1). Deeper than
//!   the job's budget, the touch that has no room kills the program (invariant M8).
//! - `stacktest usage`: touches one page of its stack, then prints `usage <n> KiB`, the memory
//!   its pipeline's job (its start-up `job`) is charged: what it touched, not its 8 MiB stack.
//!
//! Exit codes: 0 done, 1 refused (the reason on stderr), 2 bad arguments.

#![feature(sumi_ext)]

use std::hint::black_box;
use std::os::sumi::handle::AsRawHandle;
use std::process::ExitCode;

const MIB: usize = 1 << 20;

/// What `thread <MiB> deep` leaves untouched at the bottom of the thread's stack: room for the
/// frames `std` and the closure take before the recursion starts, and for the deepest frame.
const THREAD_MARGIN: usize = 64 << 10;

/// Recurses until the frames below `top` (an address in the caller's frame) take `bytes`;
/// returns how deep it went. Each level writes its own 1 KiB, so every page on the way is
/// touched (and filled) in order.
#[inline(never)]
fn recurse(top: usize, bytes: usize) -> usize {
    let mut frame = [0u8; 1024];
    black_box(&mut frame);
    let here = frame.as_ptr() as usize;
    if top.saturating_sub(here) >= bytes {
        return 1;
    }
    1 + black_box(recurse(top, bytes))
}

/// An address in the caller's frame: where a recursion counts from.
#[inline(always)]
fn here() -> usize {
    let mark = 0u8;
    black_box(&mark) as *const u8 as usize
}

fn deep(mib: usize) -> ExitCode {
    let top = here();
    black_box(recurse(top, mib * MIB));
    println!("deep {mib} ok");
    ExitCode::SUCCESS
}

fn thread(mib: usize, deep: bool) -> ExitCode {
    let Some(size) = mib.checked_mul(MIB) else {
        eprintln!("stacktest: {mib} MiB is no size");
        return ExitCode::from(2);
    };
    let spawned = std::thread::Builder::new().stack_size(size).spawn(move || {
        if deep {
            let top = here();
            black_box(recurse(top, size.saturating_sub(THREAD_MARGIN)));
        }
    });
    let joined = match spawned {
        Ok(thread) => thread.join(),
        Err(e) => {
            eprintln!("stacktest: {e}");
            return ExitCode::from(1);
        }
    };
    if joined.is_err() {
        eprintln!("stacktest: the thread panicked");
        return ExitCode::from(1);
    }
    println!("thread {mib} ok");
    ExitCode::SUCCESS
}

fn usage() -> ExitCode {
    sumi_rt::touch_stack(4096);
    let Some(job) = std::os::sumi::startup::take("job") else {
        eprintln!("stacktest: no job to measure");
        return ExitCode::from(1);
    };
    match sumi_sys::job_usage(sumi_sys::Handle(job.as_raw_handle())) {
        Ok(used) => {
            println!("usage {} KiB", used.frames * 4);
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("stacktest: job_usage: {e:?}");
            ExitCode::from(1)
        }
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let mib = |s: &str| s.parse::<usize>().ok();
    match args.as_slice() {
        ["deep", n] if mib(n).is_some_and(|n| n <= 7) => deep(mib(n).unwrap_or(0)),
        ["thread", n] => mib(n).map_or(ExitCode::from(2), |n| thread(n, false)),
        ["thread", n, "deep"] => mib(n).map_or(ExitCode::from(2), |n| thread(n, true)),
        ["usage"] => usage(),
        _ => {
            eprintln!("usage: stacktest deep <MiB, at most 7> | thread <MiB> [deep] | usage");
            ExitCode::from(2)
        }
    }
}
