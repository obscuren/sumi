//! The storage report (KuraFS stage 6, 6J-4a; recovery spec "Storage report"): `init` asks
//! `kurafsd` on a storage connection how its start ended, [`StartupState`] (no body, no
//! handles), and `kurafsd` answers [`StorageReport`] under the same ordinal. Holding the
//! storage node is the authority (N10), as for [`OpenStorage`](super::OpenStorage).
//!
//! The answer is two bytes after the header, no text: the outcome, then its detail.
//!
//! - [`StorageReport::Pending`]: 1, then 0.
//! - [`StorageReport::Mounted`]: 2, then [`Mounted`]: 1 Healthy, 2 Degraded, 3 ReadOnly (the
//!   `kura::PoolState` bytes).
//! - [`StorageReport::NoPool`]: 3, then [`NoPoolClass`]: 1 NoDevice, 2 Blank, 3 NoPartition,
//!   4 NoLabel, 5 Unsupported.
//! - [`StorageReport::Stopped`]: 4, then [`StopCause`]: 1 Unreadable, 2 BadPartitionTable,
//!   3 Damaged, 4 ActiveGuard, 5 AmbiguousGuard, 6 NoSafeRoot, 7 Failed, 8 NoDefaultSystem
//!   (KuraFS 6L-2b).
//!
//! Every other byte, in either place, is [`BAD_MESSAGE`]: a client never reads an outcome it
//! does not know as one it does. So is an answer whose header status is not [`OK`] (a refusal
//! is a bare status) or that carries anything after the detail.
//!
//! The classes line up with `sumi-rescue`'s `Storage`: its `Healthy`, `Degraded` and `ReadOnly`
//! are [`Mounted`]'s, the five no-pool classes are R73's and R96's (no Kura disk to serve),
//! and the stop causes are the rest. `Failed` is also what a client concludes when `kurafsd`
//! does not answer at all.

use crate::header::{Body, Header, Reader, Writer, codec, empty_message};
use crate::{BAD_MESSAGE, OK, Status};

/// [`StartupState`] and its answer, [`StorageReport`].
pub const STARTUP_STATE: u32 = 0x1103;

empty_message!(
    /// Asks how `kurafsd`'s start ended (see the module docs). No handles.
    StartupState = STARTUP_STATE
);

/// What a pool `kurafsd` serves looks like now: the public pool state's first three values,
/// with the same bytes as `kura::PoolState`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Mounted {
    /// No known damage.
    Healthy = 1,
    /// Local damage, served around.
    Degraded = 2,
    /// A safe read view; writes refused.
    ReadOnly = 3,
}

/// Why there is no Kura disk to serve (rulings R73, R96: `kurafsd`'s no-pool state).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum NoPoolClass {
    /// No `/dev/blk0` within the wait.
    NoDevice = 1,
    /// Nothing on the disk looks like a partition table.
    Blank = 2,
    /// A partition table without a Kura partition.
    NoPartition = 3,
    /// A Kura partition with no pool label that reads.
    NoLabel = 4,
    /// A pool of a format or feature this build does not know.
    Unsupported = 5,
}

/// Why a disk that may hold a pool is not served (`kurafsd`'s stopped state).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum StopCause {
    /// The device is there but does not read, after the start's bounded retries.
    Unreadable = 1,
    /// The partition table is damaged, or the Kura partition does not fit the disk.
    BadPartitionTable = 2,
    /// The pool is damaged and does not open.
    Damaged = 3,
    /// A purge guard is active and its replay could not run to the end.
    ActiveGuard = 4,
    /// The purge guards disagree or do not read, or the replay evidence is invalid.
    AmbiguousGuard = 5,
    /// No commit slot names a root that can be safely read.
    NoSafeRoot = 6,
    /// The storage service failed.
    Failed = 7,
    /// The pool's installation record names no default system (KuraFS 6L-2b; owner ruling
    /// 2026-12-19: such a pool is not served and must be recreated). `kurafsd` reads the
    /// record before anything is written and serves nothing; the pool itself may be intact.
    NoDefaultSystem = 8,
}

/// How `kurafsd`'s start ended (see the module docs).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StorageReport {
    /// Not decided yet. `kurafsd` sends it from before it opens the pool until its start ends,
    /// on every start (KuraFS 6J-5b); a client asks again until it has another answer.
    Pending,
    /// A pool is served.
    Mounted(Mounted),
    /// No pool the start could find or read: no device, a blank disk, no Kura partition,
    /// labels that do not read, an unsupported format. Every request below the nodes answers
    /// `IO`. `NoLabel` and `Unsupported` may still front a pool, so a client never treats
    /// this as blank (sumi-rescue gives them uncertain access).
    NoPool(NoPoolClass),
    /// A disk that may hold a pool, not served: every request below the nodes answers `IO`.
    Stopped(StopCause),
}

const PENDING: u8 = 1;
const MOUNTED: u8 = 2;
const NO_POOL: u8 = 3;
const STOPPED: u8 = 4;

/// The body's length: outcome and detail.
pub const REPORT_LEN: usize = 2;

impl Mounted {
    fn from_byte(b: u8) -> Option<Self> {
        Some(match b {
            1 => Self::Healthy,
            2 => Self::Degraded,
            3 => Self::ReadOnly,
            _ => return None,
        })
    }

    /// The state word, as `PoolState::word`.
    pub fn word(self) -> &'static str {
        match self {
            Self::Healthy => "healthy",
            Self::Degraded => "degraded",
            Self::ReadOnly => "read-only",
        }
    }
}

impl NoPoolClass {
    fn from_byte(b: u8) -> Option<Self> {
        Some(match b {
            1 => Self::NoDevice,
            2 => Self::Blank,
            3 => Self::NoPartition,
            4 => Self::NoLabel,
            5 => Self::Unsupported,
            _ => return None,
        })
    }

    /// A few words for a log line.
    pub fn word(self) -> &'static str {
        match self {
            Self::NoDevice => "no device",
            Self::Blank => "blank disk",
            Self::NoPartition => "no Kura partition",
            Self::NoLabel => "no pool label",
            Self::Unsupported => "unsupported format",
        }
    }
}

impl StopCause {
    fn from_byte(b: u8) -> Option<Self> {
        Some(match b {
            1 => Self::Unreadable,
            2 => Self::BadPartitionTable,
            3 => Self::Damaged,
            4 => Self::ActiveGuard,
            5 => Self::AmbiguousGuard,
            6 => Self::NoSafeRoot,
            7 => Self::Failed,
            8 => Self::NoDefaultSystem,
            _ => return None,
        })
    }

    /// A few words for a log line.
    pub fn word(self) -> &'static str {
        match self {
            Self::Unreadable => "unreadable",
            Self::BadPartitionTable => "bad partition table",
            Self::Damaged => "damaged pool",
            Self::ActiveGuard => "active purge guard",
            Self::AmbiguousGuard => "ambiguous purge guard",
            Self::NoSafeRoot => "no safe root",
            Self::Failed => "storage failed",
            Self::NoDefaultSystem => "no default system",
        }
    }
}

impl StorageReport {
    /// The outcome and detail bytes (also `kura::rescue`'s, 6J-4b).
    pub(crate) fn bytes(self) -> [u8; REPORT_LEN] {
        match self {
            Self::Pending => [PENDING, 0],
            Self::Mounted(m) => [MOUNTED, m as u8],
            Self::NoPool(c) => [NO_POOL, c as u8],
            Self::Stopped(c) => [STOPPED, c as u8],
        }
    }

    /// The report of the outcome and detail bytes, `None` for any pair the table does not name.
    pub(crate) fn from_bytes([outcome, detail]: [u8; REPORT_LEN]) -> Option<Self> {
        match outcome {
            PENDING if detail == 0 => Some(Self::Pending),
            MOUNTED => Mounted::from_byte(detail).map(Self::Mounted),
            NO_POOL => NoPoolClass::from_byte(detail).map(Self::NoPool),
            STOPPED => StopCause::from_byte(detail).map(Self::Stopped),
            _ => None,
        }
    }
}

impl<'a> Body<'a> for StorageReport {
    const ORDINAL: u32 = STARTUP_STATE;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        let [outcome, detail] = self.bytes();
        w.u8(outcome)?;
        w.u8(detail)
    }

    fn read(h: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        if h.status != OK {
            return Err(BAD_MESSAGE);
        }
        let bytes = [r.u8()?, r.u8()?];
        Self::from_bytes(bytes).ok_or(BAD_MESSAGE)
    }
}

codec!(StorageReport);

#[cfg(test)]
mod tests;
