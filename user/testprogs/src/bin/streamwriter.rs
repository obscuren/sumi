//! Writes 1000 bytes of one letter to a stream, then exits with 0 (plan 7a Task 7, Review
//! Focus 3: `stream_eof_after_every_writer`). Exiting closes its handle to the write end.
//!
//! Its bootstrap passes the stream's write end as `a` or `b`, the letter it writes. With a
//! channel end `go` as well, it first waits until a message is queued there (or its peer
//! closes). Exits with 1 for a bootstrap without one of `a` and `b`, 2 if `go` never came, 3
//! if the stream stayed full, 4 for any other error.
#![no_std]
#![no_main]

use sumi_rt::{
    Error, SIG_PEER_CLOSED, SIG_READABLE, SIG_WRITABLE, bootstrap, deadline_after, stream_write,
    wait_one,
};

/// How many bytes it writes.
const COUNT: usize = 1000;
/// The most bytes of one write: several writes, so two writers' calls can interleave.
const CHUNK: usize = 100;
/// How long it waits for anything: long, for TCG.
const WAIT_NS: u64 = 60_000_000_000;

#[unsafe(no_mangle)]
fn main() -> i64 {
    let mut boot = bootstrap();
    let (out, letter) = match (boot.take("a"), boot.take("b")) {
        (Some(h), None) => (h, b'a'),
        (None, Some(h)) => (h, b'b'),
        _ => return 1,
    };
    if let Some(go) = boot.take("go")
        && wait_one(go, SIG_READABLE | SIG_PEER_CLOSED, deadline_after(WAIT_NS)).is_err()
    {
        return 2;
    }
    let chunk = [letter; CHUNK];
    let mut written = 0;
    while written < COUNT {
        match stream_write(out, &chunk[..(COUNT - written).min(CHUNK)]) {
            Ok(n) => written += n,
            Err(Error::ShouldWait) => {
                if wait_one(out, SIG_WRITABLE | SIG_PEER_CLOSED, deadline_after(WAIT_NS)).is_err() {
                    return 3;
                }
            }
            Err(_) => return 4,
        }
    }
    0
}
