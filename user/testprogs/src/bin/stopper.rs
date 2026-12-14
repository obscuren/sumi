//! A service for the polite stop (shutdown Task 5, the services boot's `stoptest` and
//! `stopgone`): it waits for a `STOP` on its `lifecycle` and answers it as a service should,
//! with one line, `stopper {label}: stop {reason}`, and exit 0.
//!
//! Its arguments: a label first (what its line names it by), then any of
//! - `deaf`: it never reads its `lifecycle` (its supervisor kills it at its `stop_wait`);
//! - `exit_after_ms N`: it exits with 0 on its own N ms after it starts, logging nothing.
//!
//! Bootstrap: `debug_log`, `lifecycle`.
//!
//! Exit codes: 1 a bootstrap handle is missing; 2 no port or timer; 3 the port failed.
#![no_std]
#![no_main]

use sumi_rt::{
    SIG_SIGNALED, WAIT_FOREVER, bootstrap, deadline_after, debug_format, lifecycle, port_create,
    port_wait, timer_create, timer_set, wait_async,
};

/// The port keys of its `lifecycle` and of the `exit_after_ms` timer.
const LIFECYCLE_KEY: u64 = 1;
const EXIT_KEY: u64 = 2;
const MS: u64 = 1_000_000;

#[unsafe(no_mangle)]
fn main() -> i64 {
    let mut boot = bootstrap();
    let (Some(log), Some(own)) = (boot.take("debug_log"), lifecycle::take()) else {
        return 1;
    };
    let startup = boot.startup();
    let label = startup
        .args
        .get(1)
        .and_then(|a| core::str::from_utf8(a).ok())
        .unwrap_or("?");
    let mut deaf = false;
    let mut exit_after = None;
    let mut words = startup.args.iter().skip(2);
    while let Some(word) = words.next() {
        match *word {
            b"deaf" => deaf = true,
            b"exit_after_ms" => {
                exit_after = words
                    .next()
                    .and_then(|n| core::str::from_utf8(n).ok()?.parse::<u64>().ok());
            }
            _ => {}
        }
    }
    let Ok(port) = port_create() else {
        return 2;
    };
    if !deaf && lifecycle::watch(own, port, LIFECYCLE_KEY).is_err() {
        return 2;
    }
    if let Some(ms) = exit_after {
        let Ok(timer) = timer_create() else {
            return 2;
        };
        if timer_set(timer, deadline_after(ms * MS)).is_err()
            || wait_async(timer, SIG_SIGNALED, port, EXIT_KEY).is_err()
        {
            return 2;
        }
    }
    loop {
        let Ok(packet) = port_wait(port, WAIT_FOREVER) else {
            return 3;
        };
        match packet.key {
            EXIT_KEY => return 0,
            LIFECYCLE_KEY => match lifecycle::read_stop(own) {
                Some(reason) => {
                    let _ = debug_format(log, format_args!("stopper {label}: stop {reason}"));
                    return 0;
                }
                None => {
                    if lifecycle::watch(own, port, LIFECYCLE_KEY).is_err() {
                        return 2;
                    }
                }
            },
            _ => {}
        }
    }
}
