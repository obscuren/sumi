//! The storage report (6J-4a; recovery spec "Storage report"), host-compiled: what `kurafsd`
//! answers `init`'s `StartupState` on a storage connection, with a pool ([`mounted`], from the
//! shown public state) and without one ([`Unmounted`]: the no-pool state of R96 and the
//! stopped state, served alike). `conn.rs` turns the answers into replies.
//!
//! Without a pool every open below a node answers `IO` (`open::no_pool_open`), but for one:
//! the open of `""` on the storage node, which makes a storage connection as with a pool, so
//! `init` can ask. On it `StartupState` answers the report and every other request `IO`;
//! every request on any other connection answers `IO`, as before 6J-4a.
//!
//! Rescue mode without a pool (6J-4b, [`Unmounted::rescue`]) is the same, but its supervisor
//! may publish only the rescue nodes (`rescue::rescue_node`; any other publish open is
//! `NOT_FOUND`), and on a storage connection `kura::rescue::GetStatus` answers the rescue
//! status: the report's class and no pool. Only the Blank report can
//! also expose the menu's installation service. This never opens a file.

use std::collections::BTreeMap;

use sumi_proto::dir;
use sumi_proto::header::Header;
use sumi_proto::kura::PoolState;
use sumi_proto::kura::rescue::{RescueStatus, STATUS};
use sumi_proto::storage::{Mounted, STARTUP_STATE, StartupState, StopCause, StorageReport};
use sumi_proto::{BAD_MESSAGE, IO, NOT_FOUND, Status, kind};
use sumi_ramfs::heap_room;

use crate::open::{OpenArgs, STORAGE_NODE, no_pool_open};
use crate::rescue::{get_status, rescue_node, unmounted_status};

/// The report of a served pool whose shown public state (`Fs::state`, with the read-only
/// warning) is `state`. A state that refuses everything (a pool that failed while serving,
/// just before its exit 5) is the stopped state, `Failed`.
pub fn mounted(state: PoolState) -> StorageReport {
    match state {
        PoolState::Healthy => StorageReport::Mounted(Mounted::Healthy),
        PoolState::Degraded => StorageReport::Mounted(Mounted::Degraded),
        PoolState::ReadOnly => StorageReport::Mounted(Mounted::ReadOnly),
        PoolState::Stopped | PoolState::Unavailable => StorageReport::Stopped(StopCause::Failed),
    }
}

/// The answer to the `StartupState` request `msg`, which carried `handles` handles: `report`,
/// or `BAD_MESSAGE` for a malformed request or one with handles (the caller closes them).
pub fn startup_state(
    msg: &[u8],
    handles: usize,
    report: StorageReport,
) -> Result<StorageReport, Status> {
    StartupState::decode(msg)?;
    if handles != 0 {
        return Err(BAD_MESSAGE);
    }
    Ok(report)
}

/// What a request is answered without a pool.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    /// The report, under the request's header.
    Report(StorageReport),
    /// A bare status.
    Status(Status),
    /// The rescue status, under the request's header (rescue mode only).
    Rescue(RescueStatus),
}

/// What a connection kept here is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Place {
    /// The published sys node with no mounted pool. Holds no tree.
    EmptySystem,
    /// Only the dedicated blank installation protocol is accepted here.
    Installer,
    /// The storage node (the supervisor's publish open).
    Node,
    /// A storage connection, opened on the node.
    Storage,
}

/// The handler state without a pool. Track storage connections and,
/// only for a recovery start with no GPT, the installation endpoint.
/// No connection can open a directory or file on the primary disk.
pub struct Unmounted {
    report: StorageReport,
    at: BTreeMap<u64, Place>,
    /// Rescue mode (6J-4b): only the rescue nodes, and `GetStatus` answered.
    rescue: bool,
}

impl Unmounted {
    /// The state that answers `report` (the no-pool or the stopped state's).
    pub fn new(report: StorageReport) -> Unmounted {
        Unmounted {
            report,
            at: BTreeMap::new(),
            rescue: false,
        }
    }

    /// Rescue mode's state without a pool, answering `report` (module docs).
    pub fn rescue(report: StorageReport) -> Unmounted {
        Unmounted {
            rescue: true,
            ..Unmounted::new(report)
        }
    }

    pub(crate) fn installer(&self, conn: u64) -> bool {
        self.at.get(&conn) == Some(&Place::Installer)
    }

    /// An open (the module docs): `no_pool_open`'s answer, but a storage connection for an
    /// open of `""` on the storage node, refused for the write flags as with a pool.
    pub fn open(&mut self, open: &OpenArgs<'_>) -> Result<u32, Status> {
        if self.rescue && open.from.is_none() && !rescue_node(open.path) {
            return Err(NOT_FOUND);
        }
        let place = match open.from {
            // NoGpt is only a reason to offer inspection. It never
            // establishes a blank disk. Only rescued can reach this
            // node without a tree. It passes one service handle to the
            // foreground menu and withholds it from the shell.
            None if self.rescue
                && open.path == "sys"
                && self.report
                    == StorageReport::NoPool(sumi_proto::storage::NoPoolClass::Blank) =>
            {
                Place::EmptySystem
            }
            Some(from)
                if self.at.get(&from) == Some(&Place::EmptySystem)
                    && open.path == sumi_proto::kura::rescue::blank::NODE
                    && open.flags == 0
                    && open.mode == 0
                    && open.on_behalf_of.is_some_and(crate::rescue::blank::console) =>
            {
                Place::Installer
            }
            None if open.path == STORAGE_NODE => Place::Node,
            Some(from) if self.at.get(&from) == Some(&Place::Node) && open.path.is_empty() => {
                if let Some(status) = dir::open_refused(open.flags, 0) {
                    return Err(status);
                }
                Place::Storage
            }
            _ => return no_pool_open(open),
        };
        let got = match place {
            Place::Node | Place::EmptySystem => no_pool_open(open)?,
            Place::Storage | Place::Installer => kind::SERVICE,
        };
        heap_room()?;
        self.at.insert(open.conn, place);
        Ok(got)
    }

    /// The answer to the request `msg` (whose `header` decoded) on `conn`, with `handles`
    /// handles (closed by the caller): the report for `StartupState` on a storage connection,
    /// in rescue mode the rescue status for `GetStatus` there, else `IO`.
    pub fn request(&self, conn: u64, header: &Header, msg: &[u8], handles: usize) -> Answer {
        match self.at.get(&conn) {
            Some(Place::Storage) if header.ordinal == STARTUP_STATE => {
                match startup_state(msg, handles, self.report) {
                    Ok(report) => Answer::Report(report),
                    Err(status) => Answer::Status(status),
                }
            }
            Some(Place::Storage) if self.rescue && header.ordinal == STATUS => {
                match get_status(msg, handles, unmounted_status(self.report)) {
                    Ok(status) => Answer::Rescue(status),
                    Err(status) => Answer::Status(status),
                }
            }
            _ => Answer::Status(IO),
        }
    }

    /// The connection `conn` closed.
    pub fn closed(&mut self, conn: u64) {
        self.at.remove(&conn);
    }
}

#[cfg(test)]
mod tests;
