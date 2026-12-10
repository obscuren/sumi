//! Exercises timers through the system calls: deadlines turned into `SIG_SIGNALED`, waited for
//! directly and through a port. Exits with 0 if every rule held, otherwise with the number of
//! the first check that failed.
//!
//! Its bootstrap passes the debug log as `debug_log` (unused), a job it may spawn into as `job`,
//! and a memory object holding the `blocker` image as `blocker`.
#![no_std]
#![no_main]

use sumi_rt::{
    Error, Handle, PACKET_SIGNAL, SIG_EXITED, SIG_READABLE, SIG_SIGNALED, TIMERS_PER_PROCESS,
    WAIT_FOREVER, bootstrap, channel_create, clock_get, deadline_after, handle_close,
    handle_duplicate, port_create, port_wait, process_kill, rights, spawn, timer_cancel,
    timer_create, timer_set, wait_async, wait_one,
};

macro_rules! check {
    ($n:expr, $cond:expr) => {
        if !$cond {
            return $n;
        }
    };
}

const MS: u64 = 1_000_000;
/// How long a check waits for a signal that must come: long, for TCG.
const SECOND: u64 = 1_000_000_000;

/// How many timers post through one port.
const MANY: usize = 50;

/// Whether timer `t` asserts `SIG_SIGNALED` now.
fn signaled(t: Handle) -> bool {
    wait_one(t, SIG_SIGNALED, 0).is_ok_and(|s| s & SIG_SIGNALED != 0)
}

/// At most [`TIMERS_PER_PROCESS`] timers alive: past it `NoMemory`, and closing one makes
/// room for one. A timer moved into another process (through that process's bootstrap
/// channel) still counts for this one until it is destroyed. Returns 0, or the number of the
/// check that failed.
fn timers_per_process(job: Handle, blocker: Handle) -> i64 {
    // Run first: this program holds no timer yet, so all of them are free.
    let mut timers = [Handle(0); TIMERS_PER_PROCESS];
    for t in &mut timers {
        let Ok(h) = timer_create() else {
            return 101;
        };
        *t = h;
    }
    check!(102, timer_create() == Err(Error::NoMemory));
    check!(103, handle_close(timers[0]).is_ok());
    let Ok(t) = timer_create() else {
        return 104;
    };
    timers[0] = t;
    check!(105, timer_create() == Err(Error::NoMemory));
    // Moved into a child, which blocks holding it: it still counts here.
    let Ok((chan, peer)) = channel_create() else {
        return 106;
    };
    let Ok((_, child)) = spawn(
        job,
        blocker,
        None,
        &[chan, timers[0]],
        b"chan\0timer\0",
        "blocker",
        None,
        &[],
    ) else {
        return 107;
    };
    check!(108, timer_create() == Err(Error::NoMemory));
    // Destroyed with the child: room again.
    check!(109, process_kill(child).is_ok());
    check!(
        110,
        wait_one(child, SIG_EXITED, deadline_after(5 * SECOND)).is_ok()
    );
    let Ok(t) = timer_create() else {
        return 111;
    };
    timers[0] = t;
    for t in timers {
        check!(112, handle_close(t).is_ok());
    }
    check!(
        113,
        handle_close(child).is_ok() && handle_close(peer).is_ok()
    );
    0
}

#[unsafe(no_mangle)]
fn main() -> i64 {
    let mut boot = bootstrap();
    let (Some(job), Some(blocker)) = (boot.take("job"), boot.take("blocker")) else {
        return 100;
    };
    let limit = timers_per_process(job, blocker);
    if limit != 0 {
        return limit;
    }

    let Ok(t) = timer_create() else {
        return 1;
    };
    // A new timer is disarmed: no signal.
    check!(2, wait_one(t, SIG_SIGNALED, 0) == Err(Error::TimedOut));

    // It fires at its deadline, not before, and stays asserted.
    let deadline = deadline_after(20 * MS);
    check!(3, timer_set(t, deadline) == Ok(()));
    let woke = wait_one(t, SIG_SIGNALED, deadline_after(2 * SECOND));
    check!(4, woke.is_ok_and(|s| s & SIG_SIGNALED != 0));
    check!(5, clock_get() >= deadline);
    check!(6, signaled(t));
    check!(7, signaled(t));

    // Re-arming clears it.
    check!(8, timer_set(t, deadline_after(SECOND)) == Ok(()));
    check!(9, wait_one(t, SIG_SIGNALED, 0) == Err(Error::TimedOut));
    // Cancelled, it never fires: wait well past the deadline it had.
    let deadline = deadline_after(20 * MS);
    check!(10, timer_set(t, deadline) == Ok(()));
    check!(11, timer_cancel(t) == Ok(()));
    check!(
        12,
        wait_one(t, SIG_SIGNALED, deadline + 50 * MS) == Err(Error::TimedOut)
    );
    // Cancelling a disarmed timer is fine, and leaves it so.
    check!(13, timer_cancel(t) == Ok(()));
    check!(14, !signaled(t));

    // A deadline already past asserts at once: 0, and the clock now.
    check!(15, timer_set(t, 0) == Ok(()));
    check!(16, signaled(t));
    check!(17, timer_set(t, clock_get()) == Ok(()));
    check!(18, signaled(t));
    // Cancelling clears it.
    check!(19, timer_cancel(t) == Ok(()));
    check!(20, !signaled(t));
    // A deadline that never comes never fires.
    check!(21, timer_set(t, WAIT_FOREVER) == Ok(()));
    check!(
        22,
        wait_one(t, SIG_SIGNALED, deadline_after(30 * MS)) == Err(Error::TimedOut)
    );

    // Re-arming an armed timer, over and over, near its deadline and far from it: each set
    // replaces the last, and only the last one fires.
    for i in 0..500u64 {
        check!(23, timer_set(t, deadline_after((i % 5) * MS)) == Ok(()));
    }
    let deadline = deadline_after(10 * MS);
    check!(24, timer_set(t, deadline) == Ok(()));
    let woke = wait_one(t, SIG_SIGNALED, deadline_after(2 * SECOND));
    check!(25, woke.is_ok_and(|s| s & SIG_SIGNALED != 0));
    check!(26, clock_get() >= deadline);
    for _ in 0..100 {
        check!(27, timer_set(t, deadline_after(SECOND)) == Ok(()));
        check!(28, !signaled(t));
    }
    check!(29, timer_cancel(t) == Ok(()));

    // Through a port: every timer posts one packet, after its deadline.
    let Ok(p) = port_create() else {
        return 30;
    };
    let mut timers = [Handle(0); MANY];
    let mut deadlines = [0u64; MANY];
    let now = clock_get();
    for i in 0..MANY {
        let Ok(ti) = timer_create() else {
            return 31;
        };
        timers[i] = ti;
        deadlines[i] = now + (i as u64) * 2 * MS;
        check!(32, wait_async(ti, SIG_SIGNALED, p, i as u64) == Ok(()));
        check!(33, timer_set(ti, deadlines[i]) == Ok(()));
    }
    let within = deadline_after(2 * SECOND);
    let mut seen = 0u64;
    for _ in 0..MANY {
        let Ok(got) = port_wait(p, within) else {
            return 34;
        };
        check!(35, got.kind == PACKET_SIGNAL);
        check!(36, (got.key as usize) < MANY);
        check!(37, seen & (1 << got.key) == 0);
        seen |= 1 << got.key;
        check!(
            38,
            got.data[0] == u64::from(SIG_SIGNALED) && got.data[1] & u64::from(SIG_SIGNALED) != 0
        );
        check!(39, got.data[2] >= deadlines[got.key as usize]);
    }
    check!(40, seen == (1 << MANY) - 1);
    // One-shot: nothing more comes.
    check!(41, port_wait(p, 0) == Err(Error::TimedOut));
    for ti in timers {
        check!(42, handle_close(ti).is_ok());
    }

    // Rights and types.
    let Ok(waiter) = handle_duplicate(t, rights::WAIT) else {
        return 43;
    };
    check!(44, timer_set(waiter, 0) == Err(Error::AccessDenied));
    check!(45, timer_cancel(waiter) == Err(Error::AccessDenied));
    check!(46, timer_set(t, 0) == Ok(()));
    check!(47, signaled(waiter));
    check!(48, timer_set(p, 0) == Err(Error::WrongType));
    check!(49, timer_cancel(p) == Err(Error::WrongType));
    check!(50, timer_set(Handle(0xdead), 0) == Err(Error::BadHandle));
    // A timer has no other signal.
    check!(
        51,
        wait_one(t, SIG_READABLE, deadline_after(10 * MS)) == Err(Error::TimedOut)
    );
    // A timer cannot be duplicated with rights it does not have.
    check!(
        52,
        handle_duplicate(t, rights::READ) == Err(Error::AccessDenied)
    );
    check!(53, handle_close(waiter).is_ok());

    // Closing an armed timer is fine; its handle is gone.
    check!(54, timer_set(t, deadline_after(SECOND)) == Ok(()));
    check!(55, handle_close(t).is_ok());
    check!(56, timer_set(t, 0) == Err(Error::BadHandle));
    check!(57, handle_close(p).is_ok());
    0
}
