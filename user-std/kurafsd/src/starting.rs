//! The early storage answers (KuraFS 6J-5b; invariant K-R3), host-compiled: what `kurafsd`
//! serves while it opens the pool, resumes a guarded purge and makes the homes, so that
//! `init`'s storage ask hears `Pending` (and keeps waiting) instead of no answer (and a
//! teardown) on a slow start. Every start has the window: the first, and each restart
//! (`restart = always`; the Kura image restarts `kurafsd` on purpose, R62), after which the
//! supervisor publishes the nodes again.
//!
//! [`Starting`] is the handler state of that window. Only `StartupState` is answered early
//! (`Pending`); everything else waits, as it did before 6J-5b, when nothing was read until the
//! pool was open:
//! - The supervisor's publish opens are taken as in the no-pool state (`open::no_pool_open`; in
//!   rescue mode only the rescue nodes, `rescue::rescue_node`). A published node other than the
//!   storage node is **held** ([`Starting::holds`], `Server::holds`): its channel is not
//!   watched, so every open `nsd` forwards below it (a `std` open of a file in `/home`, a
//!   program `/sys` holds) waits there, in order, until the start ends.
//! - The open of `""` on the storage node makes a storage connection. On one, `StartupState`
//!   answers `Pending`; every other request (`OpenStorage`, `OpenLimited`, `OpenDesktop`) is
//!   **held** here, in order ([`Starting::request`] keeps the caller's payload: the message and
//!   its handles), and so is every later request on that connection, so that its order holds.
//!   At most [`HELD_MAX`] requests are held in all (only `init` keeps the storage node, C2,
//!   and it waits for each answer); one past that, or with the heap short, answers
//!   `UNAVAILABLE`, which a start's storage step asks again (`sumi_supervise::storage_again`).
//! - Every other open (below the storage node or a storage connection) and every other
//!   request (on the storage node) answers `UNAVAILABLE`: only `init` can send them (C2).
//!
//! Every open it accepted is recorded ([`Recorded`]), in order, and dropped when its
//! connection closes, with its held requests. When the start ends, the connections go to the
//! handler that serves from then on (the pool, the no-pool or stopped state, rescue): each
//! recorded open is offered to it again ([`replay`]), and a connection it refuses is closed (a
//! node it does not serve, such as `sys` on a pool that serves no system, answers as if it
//! had been refused at once: the opens waiting on it fail as on a dead mount). Then the held
//! requests of the connections it kept go to it in the order they came ([`to_serve`]), and
//! the held nodes are watched again (`Server::release`), so their waiting opens are served.

use std::collections::BTreeMap;

use sumi_abi::Stamp;
use sumi_proto::dir;
use sumi_proto::header::Header;
use sumi_proto::storage::{STARTUP_STATE, StorageReport};
use sumi_proto::{NOT_FOUND, Status, UNAVAILABLE, kind};
use sumi_ramfs::heap_room;

use crate::open::{OpenArgs, STORAGE_NODE, no_pool_open};
use crate::report::{Answer, startup_state};
use crate::rescue::rescue_node;

/// What a connection accepted while starting is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Place {
    /// The storage node (the supervisor's publish open).
    StorageNode,
    /// Another node the supervisor published.
    Node,
    /// A storage connection, opened on the storage node.
    Storage,
}

/// An open accepted while starting, kept to offer it again to the handler that serves next.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Recorded {
    pub from: Option<u64>,
    pub conn: u64,
    pub path: String,
    pub flags: u32,
    pub mode: u16,
    pub on_behalf_of: Option<Stamp>,
}

impl Recorded {
    /// The open again, for the next handler.
    pub fn args(&self) -> OpenArgs<'_> {
        OpenArgs {
            from: self.from,
            conn: self.conn,
            path: &self.path,
            flags: self.flags,
            mode: self.mode,
            on_behalf_of: self.on_behalf_of.as_ref(),
        }
    }
}

/// The most requests held on storage connections while starting, all together (module
/// docs).
pub const HELD_MAX: usize = 32;

/// The handler state while the start runs (module docs); `P` is what a held request keeps
/// (the guest's message and handles: `conn::HeldRequest`).
pub struct Starting<P> {
    /// Rescue mode: only the rescue nodes are published.
    rescue: bool,
    at: BTreeMap<u64, Place>,
    opens: Vec<Recorded>,
    /// The held requests, in the order they came, each with its connection.
    held: Vec<(u64, P)>,
}

impl<P> Starting<P> {
    /// The state of a start, in rescue mode or not.
    pub fn new(rescue: bool) -> Starting<P> {
        Starting {
            rescue,
            at: BTreeMap::new(),
            opens: Vec::new(),
            held: Vec::new(),
        }
    }

    /// Whether the accepted connection `conn` is held (module docs): a published node other
    /// than the storage node.
    pub fn holds(&self, conn: u64) -> bool {
        self.at.get(&conn) == Some(&Place::Node)
    }

    /// An open (module docs): the supervisor's publish opens and a storage connection on the
    /// storage node are accepted and recorded; every other open that reaches it (none comes
    /// below a held node) is `UNAVAILABLE`.
    pub fn open(&mut self, open: &OpenArgs<'_>) -> Result<u32, Status> {
        let (place, got) = match open.from {
            None => {
                if self.rescue && !rescue_node(open.path) {
                    return Err(NOT_FOUND);
                }
                let got = no_pool_open(open)?;
                if open.path == STORAGE_NODE {
                    (Place::StorageNode, got)
                } else {
                    (Place::Node, got)
                }
            }
            Some(from)
                if self.at.get(&from) == Some(&Place::StorageNode) && open.path.is_empty() =>
            {
                if let Some(status) = dir::open_refused(open.flags, 0) {
                    return Err(status);
                }
                (Place::Storage, kind::SERVICE)
            }
            Some(_) => return Err(UNAVAILABLE),
        };
        heap_room()?;
        self.at.insert(open.conn, place);
        self.opens.push(Recorded {
            from: open.from,
            conn: open.conn,
            path: open.path.to_string(),
            flags: open.flags,
            mode: open.mode,
            on_behalf_of: open.on_behalf_of.copied(),
        });
        Ok(got)
    }

    /// The answer to the request `msg` (whose `header` decoded) on `conn`, with `handles`
    /// handles, or `None` when it is held (module docs): then `keep()` is kept, to go to the
    /// next handler ([`Starting::into_parts`]); else the caller closes the handles. `Pending`
    /// for `StartupState` on a storage connection with nothing held; another request there
    /// held, while fewer than [`HELD_MAX`] are and the heap has room, else `UNAVAILABLE`; any
    /// request elsewhere `UNAVAILABLE`.
    pub fn request(
        &mut self,
        conn: u64,
        header: &Header,
        msg: &[u8],
        handles: usize,
        keep: impl FnOnce() -> P,
    ) -> Option<Answer> {
        if self.at.get(&conn) != Some(&Place::Storage) {
            return Some(Answer::Status(UNAVAILABLE));
        }
        let holding = self.held.iter().any(|(c, _)| *c == conn);
        if header.ordinal == STARTUP_STATE && !holding {
            return Some(match startup_state(msg, handles, StorageReport::Pending) {
                Ok(report) => Answer::Report(report),
                Err(status) => Answer::Status(status),
            });
        }
        if self.held.len() >= HELD_MAX || heap_room().is_err() {
            return Some(Answer::Status(UNAVAILABLE));
        }
        self.held.push((conn, keep()));
        None
    }

    /// The connection `conn` closed: its open is not offered again, and its held requests are
    /// dropped.
    pub fn closed(&mut self, conn: u64) {
        self.at.remove(&conn);
        self.opens.retain(|o| o.conn != conn);
        self.held.retain(|(c, _)| *c != conn);
    }

    /// The opens to offer the next handler and the held requests, each in the order they
    /// came.
    pub fn into_parts(self) -> (Vec<Recorded>, Vec<(u64, P)>) {
        (self.opens, self.held)
    }
}

/// The held requests (`held`, in the order they came) to hand the next handler, in that order:
/// those of the connections it refused (`refused`, closed) are dropped.
pub fn to_serve<P>(held: Vec<(u64, P)>, refused: &[u64]) -> Vec<(u64, P)> {
    held.into_iter()
        .filter(|(conn, _)| !refused.contains(conn))
        .collect()
}

/// Offers each of `opens` to the next handler's `open`, in order; the connections it refused,
/// for the caller to close.
pub fn replay(
    opens: &[Recorded],
    mut open: impl FnMut(&OpenArgs<'_>) -> Result<u32, Status>,
) -> Vec<u64> {
    opens
        .iter()
        .filter(|o| open(&o.args()).is_err())
        .map(|o| o.conn)
        .collect()
}

#[cfg(test)]
mod tests;
