//! One process of a ring that passes messages around, for a kernel test of channels across
//! cores: its bootstrap passes `next` (a channel end to the next process in the ring, which it
//! writes) and `prev` (the end from the previous one, which it reads). It sends [`MESSAGES`]
//! numbered messages to `next` and receives as many from `prev`, alternately (one sent, then
//! one received, so the ring never fills a queue), and checks that they arrive in order, each
//! carrying the sender's own count.
//!
//! Exits with the number of messages it received ([`MESSAGES`]); negative on an error: -1 a
//! missing end, -2 a write failed, -3 a read failed or timed out, -4 a message out of order.
#![no_std]
#![no_main]

use sumi_rt::{
    Error, Handle, MsgInfo, SIG_PEER_CLOSED, SIG_READABLE, bootstrap, channel_read, channel_write,
    deadline_after, wait_one,
};

/// Messages each process sends (and receives).
const MESSAGES: u64 = 500;
/// How long it waits for its next message before it gives up.
const WAIT_NS: u64 = 30_000_000_000;

#[unsafe(no_mangle)]
fn main() -> i64 {
    let mut boot = bootstrap();
    let (Some(next), Some(prev)) = (boot.take("next"), boot.take("prev")) else {
        return -1;
    };
    for n in 0..MESSAGES {
        if channel_write(next, &n.to_le_bytes(), &[]).is_err() {
            return -2;
        }
        match receive(prev) {
            Ok(got) if got == n => {}
            Ok(_) => return -4,
            Err(_) => return -3,
        }
    }
    MESSAGES as i64
}

/// Waits (at most [`WAIT_NS`]) for the next message on `end` and returns its number.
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
