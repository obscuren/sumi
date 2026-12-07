//! Takes all the memory its job lets it (the services boot's `hogs` supervisor, hardening spec
//! §4.5: "one app takes its supervisor down"): makes 64 KiB memory objects until `NoMemory`,
//! then single pages, then channels until `NoMemory` (its kernel bytes or its handle table
//! full), keeps them all, logs `full at <N> frames and <M> channels` and waits forever.
//!
//! Bootstrap: `debug_log`.
//!
//! Exit codes: 1 `debug_log` is missing; 2 no port; 3 an error other than `NoMemory`; 4 the
//! port failed.
#![no_std]
#![no_main]

use sumi_rt::{
    Error, WAIT_FOREVER, bootstrap, channel_create, debug_format, port_create, port_wait,
    vmo_create,
};

const PAGE: u64 = 4096;
/// The sizes of the memory objects it fills its job with, largest first.
const SIZES: [u64; 2] = [64 << 10, PAGE];

#[unsafe(no_mangle)]
fn main() -> i64 {
    let mut boot = bootstrap();
    let Some(log) = boot.take("debug_log") else {
        return 1;
    };
    // Made first: once the job is full, nothing more can be.
    let Ok(port) = port_create() else {
        return 2;
    };
    // Every handle is kept by never closing it: nothing here allocates on the heap.
    let mut frames = 0;
    for size in SIZES {
        loop {
            match vmo_create(size) {
                Ok(_) => frames += size / PAGE,
                Err(Error::NoMemory) => break,
                Err(e) => {
                    let _ = debug_format(log, format_args!("vmo_create: {e:?}"));
                    return 3;
                }
            }
        }
    }
    let mut channels = 0;
    loop {
        match channel_create() {
            Ok(_) => channels += 1,
            Err(Error::NoMemory) => break,
            Err(e) => {
                let _ = debug_format(log, format_args!("channel_create: {e:?}"));
                return 3;
            }
        }
    }
    let _ = debug_format(
        log,
        format_args!("full at {frames} frames and {channels} channels"),
    );
    loop {
        if port_wait(port, WAIT_FOREVER).is_err() {
            return 4;
        }
    }
}
