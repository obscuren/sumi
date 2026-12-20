//! The stream ends a client hands `netd` for a TCP socket (phase 11 spec §5.3; invariant
//! NET6; the kernel's `stream_info`, invariant C7). Every end is checked before it is kept:
//! a client must not make `netd` write into a stream it reads itself, nor relay bytes in a loop
//! between two of its sockets.

use std::collections::BTreeSet;

use sumi_abi::{Error, STREAM_ONE_WAY, StreamInfo, rights};
use sumi_proto::{Status, from_error};

/// The rights a handle may carry beyond the one direction `netd` uses.
const SPARE: u32 = rights::DUPLICATE | rights::TRANSFER;

/// Whether `rx` (the end `netd` writes what arrived into) and `tx` (the end `netd` reads what
/// to send from) are fit for a TCP socket: both ends of one-way streams with no other flag,
/// of two different streams; `rx` the write end (end 0) with `WRITE | WAIT`, `tx` the read end
/// (end 1) with `READ | WAIT`, and neither with any right but those and `DUPLICATE |
/// TRANSFER`. `INVALID` otherwise.
pub fn check_tcp_ends(rx: &StreamInfo, tx: &StreamInfo) -> Result<(), Status> {
    let one_way = STREAM_ONE_WAY as u32;
    let fits = |info: &StreamInfo, end: u32, needed: u32| {
        info.flags == one_way
            && info.end == end
            && info.rights & needed == needed
            && info.rights & !(needed | SPARE) == 0
    };
    if rx.id != tx.id
        && fits(rx, 0, rights::WRITE | rights::WAIT)
        && fits(tx, 1, rights::READ | rights::WAIT)
    {
        Ok(())
    } else {
        Err(from_error(Error::Invalid))
    }
}

/// The ids of the streams `netd` holds an end of now, over every socket.
#[derive(Debug, Default)]
pub struct Held {
    ids: BTreeSet<u64>,
}

impl Held {
    pub fn new() -> Held {
        Held::default()
    }

    /// Keeps the ids of `ends` (one `Connect`'s or `Accept`'s), all or none: `INVALID` if any
    /// is held already, by any socket, or named twice in `ends`.
    pub fn admit(&mut self, ends: &[StreamInfo]) -> Result<(), Status> {
        let mut new = BTreeSet::new();
        for e in ends {
            if self.ids.contains(&e.id) || !new.insert(e.id) {
                return Err(from_error(Error::Invalid));
            }
        }
        self.ids.extend(new);
        Ok(())
    }

    /// Whether `netd` holds an end of the stream `id`.
    pub fn holds(&self, id: u64) -> bool {
        self.ids.contains(&id)
    }

    /// Forgets `id`: its end was closed.
    pub fn release(&mut self, id: u64) {
        self.ids.remove(&id);
    }
}
