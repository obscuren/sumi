//! Spawns with `out_process` pointing at an unmapped page, then with the start-up bytes there.
//! Run by `spawn_fault_starts_nothing` with the kernel's early page checks switched off (a
//! ktest-only flag), so the fault comes from writing the new process's handle, the last step
//! before the child would start, or from copying the start-up bytes into the bootstrap message
//! the kernel has made: each spawn must be `Fault`, the child must never start (`job` lists no
//! process), and the handle listed for the child must stay here. Its bootstrap passes
//! `debug_log`, `job` and `elf` (an image that would run until killed). Exits with 0 if every
//! check held, otherwise with the number of the first that failed.
#![no_std]
#![no_main]

use sumi_rt::{
    Error, SpawnArgs, bootstrap, debug_write, handle_duplicate, job_list, rights, spawn_raw,
};

macro_rules! check {
    ($n:expr, $cond:expr) => {
        if !$cond {
            return $n;
        }
    };
}

/// A user address with nothing mapped.
const UNMAPPED: u64 = 0x1000_0000;

#[unsafe(no_mangle)]
fn main() -> i64 {
    let mut boot = bootstrap();
    let (Some(log), Some(job), Some(elf)) =
        (boot.take("debug_log"), boot.take("job"), boot.take("elf"))
    else {
        return 100;
    };
    let Ok(given) = handle_duplicate(log, rights::WRITE | rights::TRANSFER) else {
        return 101;
    };
    let handles = [given.0];
    let mut process = 0u64;
    let mut args = SpawnArgs {
        job: job.0,
        elf_vmo: elf.0,
        handles: handles.as_ptr(),
        nhandles: 1,
        names: c"debug_log".as_ptr().cast(),
        names_len: 10,
        identity: core::ptr::null(),
        name: b"never".as_ptr(),
        name_len: 5,
        out_process: UNMAPPED as *mut u64,
        startup: core::ptr::null(),
        startup_len: 0,
        interp_vmo: 0,
        cmdline: core::ptr::null(),
        cmdline_len: 0,
    };
    check!(
        1,
        spawn_raw(&args as *const SpawnArgs as u64) == Error::Fault as i64
    );
    // Nothing started in the job.
    let mut pids = [0u64; 4];
    check!(2, job_list(job, &mut pids) == Ok(0));
    // The listed handle is still ours.
    check!(3, debug_write(given, "listed handle stayed") == Ok(()));
    // The start-up bytes unmapped: the copy into the bootstrap faults after the child was
    // made, which drops it unstarted.
    args.out_process = &mut process;
    args.startup = UNMAPPED as *const u8;
    args.startup_len = 16;
    check!(
        4,
        spawn_raw(&args as *const SpawnArgs as u64) == Error::Fault as i64
    );
    check!(5, job_list(job, &mut pids) == Ok(0));
    check!(6, process == 0);
    check!(
        7,
        debug_write(given, "listed handle stayed after the start-up fault") == Ok(())
    );
    0
}
