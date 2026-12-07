//! Takes hold of everything a process can hold, then blocks, for a kernel test to kill it and
//! check that all of it is released (Review Focus 2):
//! - a memory object, mapped and written;
//! - a channel whose two ends it holds, with three messages queued that carry handles (a debug
//!   log, the memory object, and an end of a second channel);
//! - more debug-log handles, for at least ten handles in all;
//! - a port, with an observation of a channel end aimed at it, in which it blocks with no
//!   deadline.
//!
//! Its bootstrap passes `debug_log` and `report`, a channel end whose peer the kernel test
//! holds; it writes `ready` there just before it blocks. Exits with the number of the step
//! that failed, or 99 if the wait ever returns.
#![no_std]
#![no_main]

use sumi_rt::{
    Handle, MAP_WRITE, SIG_READABLE, WAIT_FOREVER, bootstrap, channel_create, channel_write,
    handle_duplicate, port_create, port_wait, rights, vmo_create, vmo_map, wait_async,
};

/// Where the memory object is mapped.
const VMO_ADDR: u64 = 0x1000_0000;

#[unsafe(no_mangle)]
fn main() -> i64 {
    let mut boot = bootstrap();
    let (Some(log), Some(report)) = (boot.take("debug_log"), boot.take("report")) else {
        return 1;
    };
    let Ok(vmo) = vmo_create(4 * 4096) else {
        return 2;
    };
    if vmo_map(vmo, VMO_ADDR, MAP_WRITE) != Ok(VMO_ADDR) {
        return 3;
    }
    // SAFETY: the object is mapped writable at VMO_ADDR, four pages long.
    unsafe { (VMO_ADDR as *mut u64).write_volatile(0x5ec7e7) };
    let (Ok((a, _b)), Ok((c, d))) = (channel_create(), channel_create()) else {
        return 4;
    };
    let carried: [Result<Handle, _>; 3] = [
        handle_duplicate(log, rights::WRITE | rights::TRANSFER),
        handle_duplicate(vmo, rights::READ | rights::MAP | rights::TRANSFER),
        Ok(c),
    ];
    for (bytes, h) in [b"log", b"vmo", b"end"].iter().zip(carried) {
        let Ok(h) = h else {
            return 5;
        };
        if channel_write(a, *bytes, &[h]).is_err() {
            return 6;
        }
    }
    // Held now: log, report, vmo, a, b and d; four more make ten, and the port eleven.
    for _ in 0..4 {
        if handle_duplicate(log, rights::WRITE).is_err() {
            return 7;
        }
    }
    let Ok(port) = port_create() else {
        return 8;
    };
    if wait_async(d, SIG_READABLE, port, 1).is_err() {
        return 9;
    }
    if channel_write(report, b"ready", &[]).is_err() {
        return 10;
    }
    // Nothing ever makes `d` readable: its peer is in flight in `_b`'s queue.
    let _ = port_wait(port, WAIT_FOREVER);
    99
}
