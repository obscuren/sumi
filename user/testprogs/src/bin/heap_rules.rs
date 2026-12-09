//! Exercises `sumi-rt`'s heap and its address allocator (`vm`), run by the kernel test
//! `heap_rules_hold`:
//! - 1000 `Vec<u8>` of 10 KiB, all held at once, then freed, then again (twice): the later
//!   rounds reuse the memory (their peaks, measured with `job_usage` on this program's own job,
//!   are at most twice the first's);
//! - four threads `Box` and free 10 000 objects each, at once, and each finds its own values;
//! - in a job of 64 frames, a child (this program again, with `oom`) that allocates 1 MiB ends
//!   with `Exited(101)` (it logs `out of memory`);
//! - one 1 MiB `Vec`, larger than a heap chunk, works here;
//! - 1000 rounds of `vm::map_anywhere` + `vm::unmap` of a 2-page object get the same address;
//!   unmapped ranges are reused first-fit, split, and merged with their neighbours.
//!
//! Bootstrap: `debug_log`, `job` (its own job, `MANAGE | SPAWN`) and `elf` (this image); or,
//! for the child, `debug_log` and `oom`.
//!
//! Exit codes, 0 if every check held: 1 a bootstrap handle is missing; 10–13 the reuse rounds
//! ([`reuse`]); 20–22 the threads ([`threads`], [`churn`]); 30–35 the child ([`oom`]); 40 the
//! big `Vec` ([`big`]); 50–60 the address allocator ([`vm_reuse`], [`vm_ranges`]). The child
//! exits with 2 if its allocation returned.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::vec;
use alloc::vec::Vec;

use sumi_rt::vm::{self, VM_BASE};
use sumi_rt::{
    Error, Handle, JobLimits, MAP_WRITE, ProcessStatus, SIG_EXITED, STATUS_EXITED, ThreadHandle,
    bootstrap, channel_create, deadline_after, debug_format, handle_close, handle_duplicate,
    job_create, job_usage, process_status, rights, spawn, spawn_thread, thread_exit, vmo_create,
    wait_one,
};

const SECOND: u64 = 1_000_000_000;
/// The vectors of a reuse round, and their size.
const VECS: usize = 1000;
const VEC_BYTES: usize = 10 << 10;
/// Threads of [`threads`], the objects each makes, and how many it keeps alive at once.
const THREADS: usize = 4;
const OBJECTS: u64 = 10_000;
const KEPT: usize = 16;

#[unsafe(no_mangle)]
fn main() -> i64 {
    let mut boot = bootstrap();
    if boot.take("oom").is_some() {
        // The child: the panic log handle, then 1 MiB in a job of 64 frames.
        let _ = boot.take("debug_log");
        let v: Vec<u8> = Vec::with_capacity(1 << 20);
        core::hint::black_box(&v);
        return 2;
    }
    let (Some(log), Some(job), Some(elf)) =
        (boot.take("debug_log"), boot.take("job"), boot.take("elf"))
    else {
        return 1;
    };
    let checks: [&dyn Fn() -> Result<(), i64>; 5] = [
        &|| reuse(log, job),
        &threads,
        &|| oom(log, job, elf),
        &big,
        &vm_reuse,
    ];
    for check in checks {
        if let Err(code) = check() {
            return code;
        }
    }
    0
}

/// The frames this program's job holds now.
fn frames(job: Handle) -> Result<u64, i64> {
    job_usage(job).map(|u| u.frames).map_err(|_| 10)
}

/// Holds [`VECS`] vectors of [`VEC_BYTES`] at once, checks them and frees them; returns the
/// frames the job held at the peak above `base`.
fn fill_and_free(job: Handle, base: u64) -> Result<u64, i64> {
    let mut vecs: Vec<Vec<u8>> = Vec::with_capacity(VECS);
    for i in 0..VECS {
        let mut v = vec![0u8; VEC_BYTES];
        v[0] = i as u8;
        v[VEC_BYTES - 1] = !(i as u8);
        vecs.push(v);
    }
    let peak = frames(job)?.saturating_sub(base);
    for (i, v) in vecs.iter().enumerate() {
        if v[0] != i as u8
            || v[VEC_BYTES - 1] != !(i as u8)
            || v[1..VEC_BYTES - 1].iter().any(|&b| b != 0)
        {
            return Err(11);
        }
    }
    drop(vecs);
    Ok(peak)
}

/// Rounds of [`fill_and_free`]: the first grows the heap, the later ones reuse it, so none
/// peaks past twice the first's peak. (Three rounds, not two: a heap that never freed anything
/// would peak at about twice the first after the second, and three times after the third.)
/// 10 the usage could not be read, 11 a vector held the wrong bytes, 12 the heap did not grow,
/// 13 a later round grew it past twice the first's peak.
fn reuse(log: Handle, job: Handle) -> Result<(), i64> {
    let base = frames(job)?;
    let first = fill_and_free(job, base)?;
    if first < (VECS * VEC_BYTES / 4096) as u64 {
        return Err(12);
    }
    let (second, third) = (fill_and_free(job, base)?, fill_and_free(job, base)?);
    let _ = debug_format(
        log,
        format_args!("reuse: peaks of {first}, {second} and {third} frames"),
    );
    if second.max(third) > 2 * first {
        return Err(13);
    }
    Ok(())
}

/// One of [`threads`]' workers (`seed` names it): makes [`OBJECTS`] boxes of varying sizes,
/// keeping [`KEPT`] alive at a time, each filled with a value naming this thread and the box;
/// checks each before freeing it. Exits with 0; 22 a box held another value.
extern "C" fn churn(seed: usize) -> ! {
    let mut kept: [Option<(u64, Box<[u64]>)>; KEPT] = core::array::from_fn(|_| None);
    let check = |slot: &Option<(u64, Box<[u64]>)>| match slot {
        Some((value, b)) => b.iter().all(|w| w == value),
        None => true,
    };
    for n in 0..OBJECTS {
        let slot = (n as usize) % KEPT;
        if !check(&kept[slot]) {
            thread_exit(22);
        }
        let value = (seed as u64) << 32 | n;
        let len = 1 + (n as usize * 7) % 61;
        kept[slot] = Some((value, vec![value; len].into_boxed_slice()));
    }
    if !kept.iter().all(check) {
        thread_exit(22);
    }
    thread_exit(0)
}

/// [`THREADS`] [`churn`] threads at once. 20 one did not start, 21 one could not be joined,
/// or its own exit code.
fn threads() -> Result<(), i64> {
    let mut workers = [ThreadHandle(Handle(0)); THREADS];
    for (i, w) in workers.iter_mut().enumerate() {
        *w = spawn_thread(16 << 10, churn, i + 1).map_err(|_| 20)?;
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
            }) => return Err(code),
            _ => return Err(21),
        }
    }
    Ok(())
}

/// Starts the child in a job of 64 frames and checks that it ends with `Exited(101)`. 30 no
/// job, 31 no handles for it, 32 it did not start, 33 it did not end within 30 s, 34 it ended
/// otherwise, 35 a handle did not close.
fn oom(log: Handle, job: Handle, elf: Handle) -> Result<(), i64> {
    let limits = JobLimits {
        frames: 64,
        ..JobLimits::UNLIMITED
    };
    let small = job_create(job, &limits, 0).map_err(|_| 30)?;
    let child_log = handle_duplicate(log, rights::WRITE | rights::TRANSFER).map_err(|_| 31)?;
    let (ours, marker) = channel_create().map_err(|_| 31)?;
    let spawned = spawn(
        small,
        elf,
        &[child_log, marker],
        b"debug_log\0oom\0",
        "heap_oom",
        None,
        &[],
    );
    let Ok((_, child)) = spawned else {
        return Err(32);
    };
    let ended = wait_one(child, SIG_EXITED, deadline_after(30 * SECOND));
    let status = process_status(child);
    let closed = handle_close(child)
        .and(handle_close(ours))
        .and(handle_close(small));
    ended.map_err(|_| 33)?;
    match status {
        Ok(ProcessStatus {
            state: STATUS_EXITED,
            code: 101,
            ..
        }) => {}
        _ => return Err(34),
    }
    closed.map_err(|_| 35)
}

/// One 1 MiB vector, larger than a heap chunk: allocated, written and read back. 40 a byte
/// read back wrong (an allocation that fails ends the program with 101).
fn big() -> Result<(), i64> {
    let mut v = vec![0u8; 1 << 20];
    for (i, b) in v.iter_mut().enumerate().step_by(4096) {
        *b = (i >> 12) as u8;
    }
    let ok = v.iter().enumerate().all(|(i, &b)| {
        b == if i.is_multiple_of(4096) {
            (i >> 12) as u8
        } else {
            0
        }
    });
    if !ok {
        return Err(40);
    }
    Ok(())
}

/// 1000 rounds of mapping a 2-page object with `vm::map_anywhere`, writing through it and
/// unmapping it: the same address each time. 50 no object, 51 a map failed, 52 another
/// address, 53 an address that is no page of the first 1 TiB of `vm`'s zone (where its random
/// start lies: invariant M9), 54 an unmap failed, 55 two live mappings overlap, 56 a bad unmap
/// was not refused.
fn vm_reuse() -> Result<(), i64> {
    const SIZE: u64 = 2 * 4096;
    let vmo = vmo_create(SIZE).map_err(|_| 50)?;
    let mut first = None;
    for round in 0..1000u64 {
        let addr = vm::map_anywhere(vmo, SIZE, MAP_WRITE).map_err(|_| 51)?;
        if *first.get_or_insert(addr) != addr {
            return Err(52);
        }
        if !(VM_BASE..VM_BASE + (1 << 40)).contains(&addr) || !addr.is_multiple_of(4096) {
            return Err(53);
        }
        let word = (addr + 4096) as *mut u64;
        // SAFETY: the object is mapped writable at `addr`, two pages long, and only this
        // thread uses the range.
        unsafe { word.write_volatile(round) };
        // SAFETY: as above.
        if unsafe { word.read_volatile() } != round {
            return Err(51);
        }
        vm::unmap(addr, SIZE).map_err(|_| 54)?;
    }
    // Two live mappings do not overlap.
    let a = vm::map_anywhere(vmo, SIZE, 0).map_err(|_| 51)?;
    let b = vm::map_anywhere(vmo, SIZE, 0).map_err(|_| 51)?;
    if a.abs_diff(b) < SIZE {
        return Err(55);
    }
    vm::unmap(a, SIZE).map_err(|_| 54)?;
    vm::unmap(b, SIZE).map_err(|_| 54)?;
    // Nothing is mapped there any more, and an address outside the region is not its own.
    if vm::unmap(a, SIZE) != Err(Error::Invalid) || vm::unmap(0x1000, SIZE) != Err(Error::Invalid) {
        return Err(56);
    }
    handle_close(vmo).map_err(|_| 50)?;
    // `first` is where `vm` started: nothing else in this program uses it.
    vm_ranges(first.ok_or(51)?)
}

/// Maps `size` bytes of a fresh object somewhere in the region; returns the object and the
/// address. 50 no object, 51 no mapping.
fn mapped(size: u64) -> Result<(Handle, u64), i64> {
    let vmo = vmo_create(size).map_err(|_| 50)?;
    let addr = vm::map_anywhere(vmo, size, 0).map_err(|_| 51)?;
    Ok((vmo, addr))
}

/// Unmaps what [`mapped`] mapped and closes its object. 54 it could not.
fn unmapped((vmo, addr): (Handle, u64), size: u64) -> Result<(), i64> {
    vm::unmap(addr, size).map_err(|_| 54)?;
    handle_close(vmo).map_err(|_| 54)
}

/// How `vm` reuses unmapped ranges: first-fit (57), splitting a larger range and keeping the
/// rest (58), and merging neighbours, both in its free list (59) and into the never-used top of
/// the region (60). `start` is where `vm`'s first mapping went, the random start of its zone.
fn vm_ranges(start: u64) -> Result<(), i64> {
    const S: u64 = 2 * 4096;

    // First-fit: a hole left by A, with B still mapped after it, gets the next mapping of A's
    // size.
    let a = mapped(S)?;
    let b = mapped(S)?;
    unmapped(a, S)?;
    let c = mapped(S)?;
    if c.1 != a.1 {
        return Err(57);
    }
    unmapped(c, S)?;
    unmapped(b, S)?;

    // Split: a smaller mapping takes the start of a freed larger range, and the rest of it is
    // still there for the next one.
    let big = mapped(2 * S)?;
    let guard = mapped(S)?;
    unmapped(big, 2 * S)?;
    let low = mapped(S)?;
    let high = mapped(S)?;
    if low.1 != big.1 || high.1 != big.1 + S {
        return Err(58);
    }
    unmapped(low, S)?;
    unmapped(high, S)?;
    unmapped(guard, S)?;

    // Merge in the free list: A and B freed (B first), with a guard still mapped after them,
    // make one range that a mapping of both their sizes gets.
    let a = mapped(S)?;
    let b = mapped(S)?;
    let guard = mapped(S)?;
    unmapped(b, S)?;
    unmapped(a, S)?;
    let both = mapped(2 * S)?;
    if both.1 != a.1 {
        return Err(59);
    }
    unmapped(both, 2 * S)?;
    unmapped(guard, S)?;

    // Merge into the top: A and B freed (A first), B the last range handed out. With nothing
    // left mapped, every freed range has rejoined the never-used top, so a mapping larger than
    // any before starts at the region's start again.
    let a = mapped(S)?;
    let b = mapped(S)?;
    unmapped(a, S)?;
    unmapped(b, S)?;
    let whole = mapped(32 * S)?;
    if whole.1 != start {
        return Err(60);
    }
    unmapped(whole, 32 * S)
}
