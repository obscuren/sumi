//! Admitting an `Open` in a service (spec §10.2, §11.2; review fix round 1): the decision
//! `sumi-rt`'s serving helper makes before its handler sees an open, here so that it is
//! host-tested.
//!
//! - **The message:** a well-formed `Open` with exactly one handle (the server end), else
//!   `BAD_MESSAGE`; a relative path that [`sumi_proto::path::check`] accepts, else its status.
//! - **`on_behalf_of`** is passed on only for an open that arrived on `outgoing`, the mount
//!   connection whose other end only the namespace service holds; anywhere else any client
//!   could have written it, so it is dropped.
//! - **`NODE`** (review fix round 1) is admitted only on `outgoing`: a node connection is for
//!   binding (spec §10.4, §11), asked for by the supervisor that holds the service's
//!   `outgoing`. On an accepted connection it is `ACCESS_DENIED`, before the handler is asked.
//! - **Who counts:** that trusted `on_behalf_of`'s pid, else the message's stamp. At most
//!   [`CONNECTIONS_PER_PID`] connections per pid; beyond that `NoMemory`, before the handler is
//!   asked. A refusal by the handler counts for nothing; a connection that closes later (or
//!   whose `OnOpen` could not be written) is given back with [`Admission::closed`].
//! - **Failures** ([`serve_failure`], carried item 6): what a failed read, reply or watch
//!   means for `outgoing` or a connection. Only `PEER_CLOSED` ends `outgoing`.

use sumi_abi::{Error, Stamp};
use sumi_proto::dir::{self, Open};
use sumi_proto::{BAD_MESSAGE, Status, from_error, path};

use crate::server::{Next, Op};
use crate::{CONNECTIONS_PER_PID, PerPid};

/// What a failed `op` with `error` means for the serving helper's `outgoing` (`on_outgoing`)
/// or one of its connections (Task 10's carried item 6, as `ma` decides for its own):
/// - `PeerClosed`: the other side is gone; close it (`Shed`). This is the only end of
///   `outgoing`, the mount connection the namespace service forwards every open into: a
///   service that closed it for anything else would vanish from the namespace while it runs.
/// - A read that found nothing (`ShouldWait`) is spurious: `Carry` on.
/// - A reply that cannot be written (the client's queue is full, its job cannot pay, …) sheds
///   the client's connection (spec §10.2, §7.4). Nothing is ever written on `outgoing`.
/// - Anything else (`NoMemory` for a read whose handles do not fit the service's table, or a
///   watch the service cannot pay for) is the service's own trouble: `Stall`, its message left
///   queued and the channel watched again only once the service has let go of something, so
///   this is no busy loop.
pub fn serve_failure(op: Op, on_outgoing: bool, error: Error) -> Next {
    match (op, error) {
        (_, Error::PeerClosed) => Next::Shed,
        (Op::Read, Error::ShouldWait) => Next::Carry,
        (Op::Write, _) if !on_outgoing => Next::Shed,
        _ => Next::Stall,
    }
}

/// An open that passed admission.
#[derive(Clone, Copy, Debug)]
pub struct Admitted<'a> {
    /// The path, checked: relative, no `.`/`..`/empty components.
    pub path: &'a str,
    /// `dir::NODE` or 0.
    pub flags: u32,
    /// The client pid it counts for.
    pub pid: u64,
    /// The client the namespace service forwarded it for; only for opens on `outgoing`.
    pub on_behalf_of: Option<Stamp>,
}

/// A service's open admission (see the module docs).
#[derive(Debug)]
pub struct Admission {
    per_pid: PerPid,
}

impl Default for Admission {
    fn default() -> Admission {
        Admission::new()
    }
}

impl Admission {
    /// No connections yet.
    pub const fn new() -> Admission {
        Admission {
            per_pid: PerPid::new(CONNECTIONS_PER_PID),
        }
    }

    /// Decides the open `msg`, which brought `handles` handles and arrived on `outgoing`
    /// (`on_outgoing`) or on an accepted connection, stamped `stamp`. If it passes, `decide`
    /// (the handler) answers it: `Ok(kind)` counts the connection for its pid; `Err(status)`
    /// counts nothing. `Err` with the status to answer `OnOpen` with otherwise.
    pub fn open<'a>(
        &mut self,
        msg: &'a [u8],
        handles: usize,
        on_outgoing: bool,
        stamp: &Stamp,
        decide: impl FnOnce(&Admitted<'a>) -> Result<u32, Status>,
    ) -> Result<(Admitted<'a>, u32), Status> {
        let open = match Open::decode(msg) {
            Ok(open) if handles == 1 => open,
            _ => return Err(BAD_MESSAGE),
        };
        path::check(open.path, false)?;
        if open.flags & dir::NODE != 0 && !on_outgoing {
            return Err(from_error(Error::AccessDenied));
        }
        let on_behalf_of = if on_outgoing { open.on_behalf_of } else { None };
        let admitted = Admitted {
            path: open.path,
            flags: open.flags,
            pid: on_behalf_of.as_ref().map_or(stamp.pid, |s| s.pid),
            on_behalf_of,
        };
        if !self.per_pid.try_add(admitted.pid) {
            return Err(from_error(Error::NoMemory));
        }
        match decide(&admitted) {
            Ok(kind) => Ok((admitted, kind)),
            Err(status) => {
                self.per_pid.remove(admitted.pid);
                Err(status)
            }
        }
    }

    /// A connection admitted for `pid` is gone (closed, shed, or its `OnOpen` not written).
    pub fn closed(&mut self, pid: u64) {
        self.per_pid.remove(pid);
    }

    /// How many connections `pid` holds.
    pub fn count(&self, pid: u64) -> usize {
        self.per_pid.count(pid)
    }
}
