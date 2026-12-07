//! Takes all the memory its job lets it (the services boot's `hogs` supervisor, hardening spec
//! §4.5: "one app takes its supervisor down"), frames and kernel bytes both:
//! 1. 64 KiB memory objects until `NoMemory`, then single pages (frames);
//! 2. channels until `NoMemory` (kernel bytes, or most likely its handle table full);
//! 3. messages written into its own channels until `NoMemory` (kernel bytes: a message is
//!    charged to the job that created its channel, and takes no handle slot): 64 KiB ones,
//!    then 4 KiB, 256 and 0 bytes, each size until `NoMemory`, moving to the next channel end
//!    when a queue is full. A few large messages keep its teardown short.
//!
//! It keeps everything, logs `full at <N> frames, <M> channels and <K> messages (<B> bytes)`
//! and waits forever.
//!
//! Bootstrap: `debug_log`.
//!
//! Exit codes: 1 `debug_log` is missing; 2 no port; 3 an error other than `NoMemory`; 4 the
//! port failed.
#![no_std]
#![no_main]

use sumi_abi::MSG_MAX_BYTES;
use sumi_rt::{
    Error, Handle, WAIT_FOREVER, bootstrap, channel_create, channel_write, debug_format,
    port_create, port_wait, vmo_create,
};

const PAGE: u64 = 4096;
/// The sizes of the memory objects it fills its job with, largest first.
const SIZES: [u64; 2] = [64 << 10, PAGE];
/// The sizes of the messages it fills its job's kernel bytes with, largest first.
const MESSAGE_SIZES: [usize; 4] = [MSG_MAX_BYTES, 4096, 256, 0];
/// The channel ends it writes messages on (the first channels' both ends): far more queue room
/// than its kernel bytes fill.
const ENDS: usize = 16;
/// The bytes of its messages.
static PAYLOAD: [u8; MSG_MAX_BYTES] = [0; MSG_MAX_BYTES];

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
    let mut ends = [Handle(0); ENDS];
    loop {
        match channel_create() {
            Ok((a, b)) => {
                if let Some(pair) = ends.get_mut(2 * channels..2 * channels + 2) {
                    pair.copy_from_slice(&[a, b]);
                }
                channels += 1;
            }
            Err(Error::NoMemory) => break,
            Err(e) => {
                let _ = debug_format(log, format_args!("channel_create: {e:?}"));
                return 3;
            }
        }
    }
    let (mut messages, mut bytes) = (0u64, 0u64);
    let mut end = 0;
    'sizes: for size in MESSAGE_SIZES {
        loop {
            let Some(&h) = ends.get(end).filter(|h| h.0 != 0) else {
                break 'sizes;
            };
            match channel_write(h, &PAYLOAD[..size], &[]) {
                Ok(()) => {
                    messages += 1;
                    bytes += size as u64;
                }
                Err(Error::NoMemory) => break,
                Err(Error::ShouldWait) => end += 1,
                Err(e) => {
                    let _ = debug_format(log, format_args!("channel_write: {e:?}"));
                    return 3;
                }
            }
        }
    }
    let _ = debug_format(
        log,
        format_args!(
            "full at {frames} frames, {channels} channels and {messages} messages ({bytes} bytes)"
        ),
    );
    loop {
        if port_wait(port, WAIT_FOREVER).is_err() {
            return 4;
        }
    }
}
