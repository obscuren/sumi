//! Suspends a job and holds the token until it is killed (plan 7a Task 8): the test of "if the
//! shell dies, its stopped jobs resume" (spec §12.7).
//!
//! Its bootstrap passes `debug_log` and a job (with `MANAGE`) as `job`. It calls `job_suspend`
//! on the job, logs `holding the token`, and waits forever on a port nothing posts to. Exits
//! with 99 without its handles, 1 if `job_suspend` fails, 2 if the port cannot be made, 3 if
//! the wait ever returns.
#![no_std]
#![no_main]

use sumi_rt::{WAIT_FOREVER, bootstrap, debug_write, job_suspend, port_create, port_wait};

#[unsafe(no_mangle)]
fn main() -> i64 {
    let mut boot = bootstrap();
    let (Some(log), Some(job)) = (boot.take("debug_log"), boot.take("job")) else {
        return 99;
    };
    let Ok(_token) = job_suspend(job) else {
        return 1;
    };
    let _ = debug_write(log, "holding the token");
    let Ok(port) = port_create() else {
        return 2;
    };
    let _ = port_wait(port, WAIT_FOREVER);
    3
}
