//! Writes 1000 bytes of one letter to a stream, then exits with 0 (plan 7a Task 7, Review
//! Focus 3: `stream_eof_after_every_writer`). Exiting closes its handle to the write end.
//!
//! The bytes are ten records of 100, each written by one call: the letter, the record's number
//! as an ASCII digit (`0` to `9`), then the letter 98 times. So a reader can tell whether one
//! writer's records arrive in order and whether another writer's call ever lands inside one.
//! (A partial write would continue the record with the next call; with 1000 bytes in flight
//! per writer against a 64 KiB ring, none happens.)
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

/// How many records it writes.
const RECORDS: u8 = 10;
/// The bytes of one record, written by one call: several calls, so two writers' calls can
/// interleave.
const RECORD: usize = 100;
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
    let deadline = deadline_after(WAIT_NS);
    for number in 0..RECORDS {
        let mut record = [letter; RECORD];
        record[1] = b'0' + number;
        let mut written = 0;
        while written < RECORD {
            match stream_write(out, &record[written..]) {
                Ok(n) => written += n,
                Err(Error::ShouldWait) => {
                    if wait_one(out, SIG_WRITABLE | SIG_PEER_CLOSED, deadline).is_err() {
                        return 3;
                    }
                }
                Err(_) => return 4,
            }
        }
    }
    0
}
