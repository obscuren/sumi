//! Exercises job caps, reserves, `job_info` and the `APP` right through the system calls. Exits
//! with 0 if every rule held, otherwise with the number of the first check that failed.
//!
//! Its bootstrap passes `debug_log` and `job`: an empty job the kernel test made below the root
//! job, with caps of [`KERNEL_BYTES`] and [`FRAMES`] and no others, given with `JOB_RIGHTS`
//! (`READ` among them: it lists and describes, phase 7.6).
//! Every job it makes there is closed before it exits, so the test can check that the job's
//! usage and claims are back to nothing.
#![no_std]
#![no_main]

use sumi_rt::{
    APP_JOB_RIGHTS, Error, Handle, JOB_KERNEL_BYTES_MIN, JOB_NEW_APP, JobLimits, PRIORITY_MAX,
    bootstrap, handle_close, handle_duplicate, job_create, job_info, job_info_raw, job_kill,
    job_usage, job_usage_raw, rights,
};

macro_rules! check {
    ($n:expr, $cond:expr) => {
        if !$cond {
            return Err($n);
        }
    };
}

/// The caps of the job the test passes.
const KERNEL_BYTES: u64 = 1 << 20;
const FRAMES: u64 = 1000;

/// A kernel address: never user memory.
const KERNEL_PTR: u64 = 0xffff_8000_0000_0000;

/// What a buffer is filled with before a call writes into it.
const FILL: u8 = 0xa5;

#[unsafe(no_mangle)]
fn main() -> i64 {
    let mut boot = bootstrap();
    let (Some(log), Some(job)) = (boot.take("debug_log"), boot.take("job")) else {
        return 100;
    };
    match run(log, job) {
        Ok(()) => 0,
        Err(n) => n,
    }
}

/// Makes a job below `parent` with `limits`.
fn create(parent: Handle, limits: JobLimits) -> Result<Handle, Error> {
    job_create(parent, &limits, 0)
}

fn close(handles: &[Handle]) {
    for &h in handles {
        let _ = handle_close(h);
    }
}

fn run(log: Handle, job: Handle) -> Result<(), i64> {
    // The test's job: its own caps, the root's (no cap) for processes and threads, the root's
    // ceiling, no reserve.
    check_info(job, 1, |info| {
        info == JobLimits {
            kernel_bytes: KERNEL_BYTES,
            frames: FRAMES,
            processes: u64::MAX,
            threads: u64::MAX,
            max_priority: PRIORITY_MAX,
            reserve_kernel_bytes: 0,
            reserve_frames: 0,
        }
    })?;

    // A fresh job reports what it was given, capped by its parent: frames above the parent's
    // read as the parent's, "no cap" as the parent's cap in force.
    let given = JobLimits {
        kernel_bytes: u64::MAX,
        frames: 5000,
        processes: 4,
        threads: u64::MAX,
        max_priority: 20,
        reserve_kernel_bytes: 4096,
        reserve_frames: 10,
    };
    let a = create(job, given).map_err(|_| 2)?;
    check_info(a, 3, |info| {
        info == JobLimits {
            kernel_bytes: KERNEL_BYTES,
            frames: FRAMES,
            ..given
        }
    })?;
    // One level further down, below a parent whose own frames cap is above its grandparent's.
    let below = create(
        a,
        JobLimits {
            frames: 300,
            max_priority: 25,
            ..JobLimits::UNLIMITED
        },
    )
    .map_err(|_| 4)?;
    check_info(below, 5, |info| {
        info == JobLimits {
            kernel_bytes: KERNEL_BYTES,
            frames: 300,
            processes: 4,
            threads: u64::MAX,
            max_priority: 20,
            reserve_kernel_bytes: 0,
            reserve_frames: 0,
        }
    })?;
    close(&[below]);

    // A reserve above the job's own cap for that kind is Invalid, whatever is left.
    check!(
        6,
        create(
            job,
            JobLimits {
                frames: 10,
                reserve_frames: 11,
                ..JobLimits::UNLIMITED
            },
        )
        .map(close_one)
            == Err(Error::Invalid)
    );
    check!(
        7,
        create(
            job,
            JobLimits {
                kernel_bytes: JOB_KERNEL_BYTES_MIN,
                reserve_kernel_bytes: JOB_KERNEL_BYTES_MIN + 1,
                ..JobLimits::UNLIMITED
            },
        )
        .map(close_one)
            == Err(Error::Invalid)
    );
    // A kernel-bytes cap below the smallest a job may have is Invalid too; that smallest is
    // fine.
    check!(
        39,
        create(
            job,
            JobLimits {
                kernel_bytes: JOB_KERNEL_BYTES_MIN - 1,
                ..JobLimits::UNLIMITED
            },
        )
        .map(close_one)
            == Err(Error::Invalid)
    );
    let least = create(
        job,
        JobLimits {
            kernel_bytes: JOB_KERNEL_BYTES_MIN,
            ..JobLimits::UNLIMITED
        },
    )
    .map_err(|_| 40)?;
    close(&[least]);
    // A reserve equal to the job's own cap is fine.
    let exact = create(
        job,
        JobLimits {
            frames: 10,
            reserve_frames: 10,
            ..JobLimits::UNLIMITED
        },
    )
    .map_err(|_| 8)?;
    close(&[exact]);

    // A reserve larger than the parent has left is NoMemory. `a` holds 10 of the 1000 frames:
    // 990 are left; after 600 more, 390.
    let reserve = |frames| {
        create(
            job,
            JobLimits {
                reserve_frames: frames,
                ..JobLimits::UNLIMITED
            },
        )
    };
    check!(
        9,
        reserve(FRAMES + 1).map(close_one) == Err(Error::NoMemory)
    );
    let six = reserve(600).map_err(|_| 10)?;
    check!(11, reserve(391).map(close_one) == Err(Error::NoMemory));
    let rest = reserve(390).map_err(|_| 12)?;
    check!(13, reserve(1).map(close_one) == Err(Error::NoMemory));
    // A job's own charges fit inside its reserve: a child below `rest` reserving all of it.
    let inner = create(
        rest,
        JobLimits {
            reserve_frames: 390,
            ..JobLimits::UNLIMITED
        },
    )
    .map_err(|_| 14)?;
    close(&[inner]);
    // Closing a reserved job gives its reserve back.
    close(&[rest]);
    let again = reserve(390).map_err(|_| 15)?;
    close(&[again, six]);
    // The kernel-bytes reserve counts against the kernel-bytes cap the same way.
    check!(
        16,
        create(
            job,
            JobLimits {
                reserve_kernel_bytes: KERNEL_BYTES + 1,
                ..JobLimits::UNLIMITED
            },
        )
        .map(close_one)
            == Err(Error::NoMemory)
    );

    // A dead job's reserve comes back at once, even while its heap pages (here the child job
    // it holds) are still in use: a job that ends can be made again straight away. `RESERVE`
    // fits once in the test job's cap, not twice.
    const RESERVE: u64 = 640 << 10;
    let reserved = || {
        create(
            job,
            JobLimits {
                reserve_kernel_bytes: RESERVE,
                ..JobLimits::UNLIMITED
            },
        )
    };
    // Killed: its reserve is gone at the kill, though its child (in the job's pages, and
    // holding it) is still open.
    let dead = reserved().map_err(|_| 41)?;
    let held = create(dead, plain_limits()).map_err(|_| 42)?;
    check!(43, reserved().map(close_one) == Err(Error::NoMemory));
    check!(44, job_kill(dead).is_ok());
    close(&[dead]);
    let again = reserved().map_err(|_| 45)?;
    close(&[again, held]);
    // Its last handle closed: while a child is open, the job lives on, reserve and all; once
    // the child's handle closes too, nothing is left in it, and its reserve comes back with
    // that close, whenever its pages go. Several rounds, since on its own a page's release
    // may happen to come first.
    for _ in 0..20 {
        let closed = reserved().map_err(|_| 46)?;
        let held = create(closed, plain_limits()).map_err(|_| 47)?;
        close(&[closed]);
        check!(48, reserved().map(close_one) == Err(Error::NoMemory));
        close(&[held]);
        let again = reserved().map_err(|_| 49)?;
        close(&[again]);
    }

    // `job_info` and `job_usage` need READ (phase 7.6), which alone is enough...
    let read_only = handle_duplicate(job, rights::READ).map_err(|_| 17)?;
    check!(
        18,
        job_info(read_only).is_ok_and(|i| i.kernel_bytes == KERNEL_BYTES)
    );
    check!(19, job_usage(read_only).is_ok());
    let spawn_only = handle_duplicate(job, rights::SPAWN).map_err(|_| 20)?;
    check!(21, job_info(spawn_only) == Err(Error::AccessDenied));
    // ...and MANAGE without it describes nothing.
    let manage = handle_duplicate(job, rights::MANAGE | rights::SPAWN | rights::DUPLICATE)
        .map_err(|_| 50)?;
    check!(51, job_info(manage) == Err(Error::AccessDenied));
    check!(52, job_usage(manage) == Err(Error::AccessDenied));
    close(&[read_only, spawn_only, manage]);
    check!(22, job_info(log) == Err(Error::WrongType));
    check!(23, job_info_raw(job, KERNEL_PTR) == Error::Fault as i64);
    // A page of this program's own code: mapped, and not writable.
    let code = (main as *const () as u64) & !0xfff;
    check!(24, job_info_raw(job, code) == Error::Fault as i64);

    // Both write 56 bytes, a `JobLimits` image, and leave the 57th byte alone. A usage has no
    // ceiling and no reserves: those read 0.
    let mut buf = [FILL; 64];
    check!(25, job_usage_raw(a, buf.as_mut_ptr() as u64) == 0);
    check!(26, buf[56..].iter().all(|&b| b == FILL));
    check!(27, buf[32..56].iter().all(|&b| b == 0));
    let mut buf = [FILL; 64];
    check!(28, job_info_raw(a, buf.as_mut_ptr() as u64) == 0);
    check!(29, buf[56..].iter().all(|&b| b == FILL));
    let image: &[u8; 56] = buf[..56].try_into().map_err(|_| 30)?;
    check!(
        31,
        JobLimits::from_bytes(image)
            == JobLimits {
                kernel_bytes: KERNEL_BYTES,
                frames: FRAMES,
                ..given
            }
    );
    close(&[a]);

    // Apps (hardening §4.6): the test's `job` handle has no `APP`, so it cannot start one.
    let plain = JobLimits::UNLIMITED;
    check!(
        32,
        job_create(job, &plain, JOB_NEW_APP).map(close_one) == Err(Error::AccessDenied)
    );
    // Without the flag it makes a job (in the test's app), whose handle has no `APP` either:
    // a holder without it never gets it back by nesting jobs.
    let inner = job_create(job, &plain, 0).map_err(|_| 33)?;
    check!(
        34,
        handle_duplicate(inner, APP_JOB_RIGHTS).map(close_one) == Err(Error::AccessDenied)
    );
    check!(
        35,
        job_create(inner, &plain, JOB_NEW_APP).map(close_one) == Err(Error::AccessDenied)
    );
    close(&[inner]);
    // Unknown flag bits are Invalid, with or without `JOB_NEW_APP`.
    check!(
        36,
        job_create(job, &plain, 2).map(close_one) == Err(Error::Invalid)
    );
    check!(
        37,
        job_create(job, &plain, 2 | JOB_NEW_APP).map(close_one) == Err(Error::Invalid)
    );
    check!(
        38,
        job_create(job, &plain, 1 << 63).map(close_one) == Err(Error::Invalid)
    );
    Ok(())
}

/// No caps or reserves of its own.
fn plain_limits() -> JobLimits {
    JobLimits::UNLIMITED
}

/// Closes a handle `job_create` made by mistake, so a failed check leaves nothing behind.
fn close_one(h: Handle) {
    close(&[h]);
}

/// `Err(n)` unless `job_info` of `h` succeeds and `ok` accepts it.
fn check_info(h: Handle, n: i64, ok: impl FnOnce(JobLimits) -> bool) -> Result<(), i64> {
    match job_info(h) {
        Ok(info) if ok(info) => Ok(()),
        _ => Err(n),
    }
}
