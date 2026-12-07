//! Admitting an `Open` in a service (spec §10.2, §11.2; review fix round 1): the decision
//! `sumi-rt`'s serving helper makes before its handler sees an open, here so that it is
//! host-tested.
//!
//! - **The message:** a well-formed `Open` with exactly one handle (the server end), else
//!   `BAD_MESSAGE`; a relative path that [`sumi_proto::path::check`] accepts, else its status.
//! - **`on_behalf_of`** is passed on only for an open that arrived on `outgoing`, the mount
//!   connection whose other end only the namespace service holds; anywhere else any client
//!   could have written it, so it is dropped.
//! - **Who counts:** that trusted `on_behalf_of`'s pid, else the message's stamp. At most
//!   [`CONNECTIONS_PER_PID`] connections per pid; beyond that `NoMemory`, before the handler is
//!   asked. A refusal by the handler counts for nothing; a connection that closes later (or
//!   whose `OnOpen` could not be written) is given back with [`Admission::closed`].

use sumi_abi::{Error, Stamp};
use sumi_proto::dir::Open;
use sumi_proto::{BAD_MESSAGE, Status, from_error, path};

use crate::{CONNECTIONS_PER_PID, PerPid};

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
