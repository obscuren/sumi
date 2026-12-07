//! One side of a ping-pong over a channel, for a kernel stress test of switching between
//! cores (spec §6.3): two of these bounce [`MESSAGES`] numbered messages between them, each
//! blocking until the other's arrives.
//!
//! Its bootstrap passes the channel end as `first` (the side that sends message 0 and every
//! even one) or `second` (the side that answers with the odd ones). Each message carries its
//! number (a `u64`, little-endian); a side checks that every message it gets is the one after
//! the one it sent. Exits with the number of messages it received (`MESSAGES / 2` each);
//! negative on an error: -1 no end, -2 a write failed, -3 a read failed or timed out, -4 a
//! message out of order.
#![no_std]
#![no_main]

use sumi_rt::{
    Error, Handle, MsgInfo, SIG_PEER_CLOSED, SIG_READABLE, bootstrap, channel_read, channel_write,
    deadline_after, wait_one,
};

/// Messages bounced in all, both directions together.
const MESSAGES: u64 = 2000;
/// How long a side waits for the other's next message before it gives up.
const WAIT_NS: u64 = 30_000_000_000;

#[unsafe(no_mangle)]
fn main() -> i64 {
    let mut boot = bootstrap();
    let (end, first) = match (boot.take("first"), boot.take("second")) {
        (Some(end), _) => (end, true),
        (None, Some(end)) => (end, false),
        (None, None) => return -1,
    };
    // The number this side sends next: even for the first side, odd for the second.
    let mut next = if first { 0 } else { 1 };
    let mut received = 0;
    if first && send(end, next).is_err() {
        return -2;
    }
    loop {
        let Ok(got) = receive(end) else {
            return -3;
        };
        // The other side answered the message this side sent last (or, for the second side,
        // sent the first one).
        let expected = if first { next + 1 } else { next - 1 };
        if got != expected {
            return -4;
        }
        received += 1;
        if first {
            next += 2;
            if next >= MESSAGES {
                return received;
            }
        }
        if send(end, if first { next } else { got + 1 }).is_err() {
            return -2;
        }
        if !first {
            next += 2;
            if next >= MESSAGES {
                return received;
            }
        }
    }
}

fn send(end: Handle, n: u64) -> Result<(), Error> {
    channel_write(end, &n.to_le_bytes(), &[])
}

/// Waits (at most [`WAIT_NS`]) for the next message and returns its number.
fn receive(end: Handle) -> Result<u64, Error> {
    let deadline = deadline_after(WAIT_NS);
    let mut buf = [0u8; 8];
    let mut info = MsgInfo::default();
    loop {
        match channel_read(end, &mut buf, &mut [], &mut info) {
            Ok(()) => return Ok(u64::from_le_bytes(buf)),
            Err(Error::ShouldWait) => {
                wait_one(end, SIG_READABLE | SIG_PEER_CLOSED, deadline)?;
            }
            Err(e) => return Err(e),
        }
    }
}
