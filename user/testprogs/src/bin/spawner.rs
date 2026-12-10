//! Spawns a program from a memory object (ruling R3) and checks the process calls on it. Its
//! bootstrap passes `debug_log`, `job`, `elf` (a memory object holding the `handle_rules`
//! image) and `spin_elf` (one holding `spin`).
//!
//! If the first spawn fails, it exits with that error's code (negative), for the kernel test
//! that passes a job without `SPAWN`. Otherwise it exits with 0 if every check held, else with
//! the number of the first that failed.
#![no_std]
#![no_main]

use sumi_rt::{
    Error, Handle, KILL_BY_MANAGE, SIG_EXITED, STATUS_EXITED, STATUS_KILLED, STATUS_RUNNING,
    WAIT_FOREVER, bootstrap, debug_write, handle_duplicate, process_kill, process_status, rights,
    spawn, wait_one,
};

macro_rules! check {
    ($n:expr, $cond:expr) => {
        if !$cond {
            return $n;
        }
    };
}

#[unsafe(no_mangle)]
fn main() -> i64 {
    let mut boot = bootstrap();
    let (Some(log), Some(job), Some(elf), Some(spin_elf)) = (
        boot.take("debug_log"),
        boot.take("job"),
        boot.take("elf"),
        boot.take("spin_elf"),
    ) else {
        return 100;
    };

    // The child gets a debug log of its own; on success it is no longer ours.
    let Ok(child_log) = handle_duplicate(log, rights::WRITE | rights::DUPLICATE | rights::TRANSFER)
    else {
        return 101;
    };
    let (pid, child) = match spawn(
        job,
        elf,
        None,
        &[child_log],
        b"debug_log\0",
        "handle_rules",
        None,
        &[],
    ) {
        Ok(spawned) => spawned,
        Err(e) => return e as i64,
    };
    check!(1, pid > 0);
    check!(2, debug_write(child_log, "x") == Err(Error::BadHandle));
    check!(
        3,
        wait_one(child, SIG_EXITED, WAIT_FOREVER).is_ok_and(|s| s & SIG_EXITED != 0)
    );
    let Ok(status) = process_status(child) else {
        return 4;
    };
    check!(5, (status.state, status.code) == (STATUS_EXITED, 0));
    let _ = debug_write(log, "child exited with 0");

    // Status and kill on a process that runs until it is killed.
    let Ok((_, spinner)) = spawn(job, spin_elf, None, &[], &[], "spin", None, &[]) else {
        return 6;
    };
    let Ok(status) = process_status(spinner) else {
        return 7;
    };
    check!(7, status.state == STATUS_RUNNING);
    // Killing needs MANAGE, the status needs WAIT.
    let Ok(wait_only) = handle_duplicate(spinner, rights::WAIT) else {
        return 8;
    };
    check!(8, process_kill(wait_only) == Err(Error::AccessDenied));
    let Ok(manage_only) = handle_duplicate(spinner, rights::MANAGE) else {
        return 9;
    };
    check!(9, process_status(manage_only) == Err(Error::AccessDenied));
    check!(10, process_kill(manage_only) == Ok(()));
    check!(
        11,
        wait_one(wait_only, SIG_EXITED, WAIT_FOREVER).is_ok_and(|s| s & SIG_EXITED != 0)
    );
    let Ok(status) = process_status(spinner) else {
        return 12;
    };
    check!(
        12,
        (status.state, status.vector) == (STATUS_KILLED, KILL_BY_MANAGE)
    );
    // Killing a process that has ended does nothing.
    check!(13, process_kill(spinner) == Ok(()));
    // Other kinds of handle are the wrong type.
    check!(14, process_status(log) == Err(Error::WrongType));
    check!(14, process_kill(job) == Err(Error::WrongType));
    check!(15, process_status(Handle(0)) == Err(Error::BadHandle));
    0
}
