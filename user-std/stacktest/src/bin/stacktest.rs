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
//! - `stacktest giveback <MiB>` (phase 7.5b Task 9): recurses through that much of its main
//!   stack, hands the stack below it back to the system (`sumi_rt::stack::give_back_below`,
//!   the `vm_give_back` system call) and checks that its job is charged that much less; then
//!   the same on a thread of `std`'s. Prints `giveback <MiB> ok`. Both stacks are found
//!   through `std` (`std::os::sumi::thread::stack_bounds`).
//!
//! - `stacktest relro` (phase 7.7 Task 2; invariant M6): writes, through a raw pointer, to a
//!   `static` table of function pointers. Such a constant lies in the run the linker marks
//!   read-only after relocation, which `std`'s start makes read-only before `main`: the
//!   write is a page fault and the kernel kills the program. It prints `relro: the write
//!   went through` and exits with 1 only if nothing stopped it.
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

/// What `giveback` keeps below the stack pointer, and the slack of its check: the frames of
/// the calls between the recursion's start and the hand-back.
const GIVE_BACK_MARGIN: usize = 64 << 10;

/// Recurses through `bytes` of the calling thread's stack and hands them back: the frames
/// `job` is charged before the recursion, at its end and after the hand-back.
fn recurse_and_give_back(job: sumi_sys::Handle, bytes: usize) -> Result<[u64; 3], String> {
    let used = || {
        sumi_sys::job_usage(job)
            .map(|used| used.frames)
            .map_err(|e| format!("job_usage: {e:?}"))
    };
    let before = used()?;
    let top = here();
    black_box(recurse(top, bytes));
    let deep = used()?;
    sumi_rt::stack::give_back_below(GIVE_BACK_MARGIN)
        .map_err(|e| format!("give_back_below: {e:?}"))?;
    Ok([before, deep, used()?])
}

/// Whether a recursion through `bytes` was charged and then given back, all but the margin
/// (twice: the rounding, and the frames above the recursion's start).
fn given_back(bytes: usize, [before, deep, after]: [u64; 3]) -> bool {
    let pages = (bytes.saturating_sub(2 * GIVE_BACK_MARGIN) / 4096) as u64;
    deep.saturating_sub(before) >= pages && deep.saturating_sub(after) >= pages
}

fn giveback(mib: usize) -> ExitCode {
    let Some(job) = std::os::sumi::startup::take("job") else {
        eprintln!("stacktest: no job to measure");
        return ExitCode::from(1);
    };
    let job = sumi_sys::Handle(job.as_raw_handle());
    let bytes = mib * MIB;
    let main = recurse_and_give_back(job, bytes);
    let thread = std::thread::Builder::new()
        .stack_size(bytes + MIB)
        .spawn(move || recurse_and_give_back(job, bytes))
        .map_err(|e| e.to_string())
        .and_then(|thread| {
            thread
                .join()
                .unwrap_or_else(|_| Err("the thread panicked".into()))
        });
    for (name, counts) in [("the main stack", main), ("a thread's stack", thread)] {
        match counts {
            Ok(counts) if given_back(bytes, counts) => {}
            Ok([before, deep, after]) => {
                eprintln!(
                    "stacktest: {name}: {before} frames, {deep} at the deepest, {after} after \
                     handing back"
                );
                return ExitCode::from(1);
            }
            Err(e) => {
                eprintln!("stacktest: {name}: {e}");
                return ExitCode::from(1);
            }
        }
    }
    println!("giveback {mib} ok");
    ExitCode::SUCCESS
}

fn first() -> u32 {
    1
}

fn second() -> u32 {
    2
}

/// A constant table of function pointers: each entry is relocated at start, so the linker
/// puts the table in the run it marks read-only after relocation (`.data.rel.ro`).
static HANDLERS: [fn() -> u32; 2] = [first, second];

fn relro() -> ExitCode {
    let handlers = black_box(&HANDLERS);
    if handlers[0]() != 1 || handlers[1]() != 2 {
        eprintln!("stacktest: the table does not hold its functions");
        return ExitCode::from(2);
    }
    let slot = (&raw const HANDLERS).addr();
    let value = second as fn() -> u32 as usize;
    // The store, in assembly: the table is a constant to the compiler, which may assume
    // nothing writes it.
    // SAFETY: none is needed for memory safety: the store faults, or this check fails.
    unsafe {
        std::arch::asm!("mov qword ptr [{slot}], {value}", slot = in(reg) slot, value = in(reg) value, options(nostack));
    }
    // Only reached if the store did not fault.
    println!("relro: the write went through");
    ExitCode::from(1)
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
        ["giveback", n] if mib(n).is_some_and(|n| (1..=7).contains(&n)) => {
            giveback(mib(n).unwrap_or(1))
        }
        ["relro"] => relro(),
        _ => {
            eprintln!(
                "usage: stacktest deep <MiB, at most 7> | thread <MiB> [deep] | usage | \
                 giveback <MiB, 1 to 7> | relro"
            );
            ExitCode::from(2)
        }
    }
}
