//! The rescue status (KuraFS stage 6, 6J-4b; recovery spec "Storage report" and "Entry and
//! trust"): what `kurafsd` started in rescue mode (`kurafsd rescue`) found on `/dev/blk0`, for
//! the rescue menu. It is asked on a storage connection, as `storage::StartupState` is, with
//! [`GetStatus`] (no body, no handles), and answered [`RescueStatus`] under the same ordinal.
//! Holding the storage node is the authority (N10); only `init`'s view keeps it (K9).
//!
//! The answer is [`STATUS_LEN`] fixed bytes after the header, no text:
//!
//! - the storage class, the two bytes of `storage::StorageReport` (outcome, then detail), as
//!   `StartupState` answers them. For a pool rescue mounted, `Mounted`'s detail is the pool's
//!   health from its recorded evidence (`Fs::recorded_state`), not the mount mode, so
//!   `kurafsd` sends only Healthy or Degraded (a failed pool is `Stopped(Failed)`, with no
//!   pool). The wire still accepts `Mounted(ReadOnly)`, as `StartupState` does;
//! - `mounted: u8`, 1 if a pool is mounted, else 0;
//! - the pool's UUID (16 bytes), from its label;
//! - `commit: u64`, little-endian: the commit of the root it was opened at (commit numbers
//!   can recur after a rewind, so this names the root for display, never a confirmation);
//! - `read_only: u8`, 1 if the pool is mounted read-only (rescue mode always mounts it so).
//!
//! A pool is mounted exactly when the class is `Mounted`; without one the last 26 bytes are
//! all zero. `Pending` is never sent (rescue answers only once its start has decided). Every
//! other byte string is [`BAD_MESSAGE`], and so is an answer whose header status is not
//! [`OK`] (a refusal is a bare status) or that carries anything more.

use super::{BAD_MESSAGE, Body, Header, Id, OK, Reader, Status, Writer, codec, id};
use crate::HEADER_LEN;
use crate::header::empty_message;
use crate::storage::{Mounted, REPORT_LEN, StorageReport};

/// [`GetStatus`] and its answer, [`RescueStatus`]: the `kura` range's next ordinal (after
/// `ALERT`, 0x1128; 0x1124 is `dir::watch::WATCH`).
pub const STATUS: u32 = 0x1129;

empty_message!(
    /// Asks what rescue mode found (see the module docs). No handles.
    GetStatus = STATUS
);

/// The pool rescue mode mounted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mount {
    /// The pool's UUID, from its label.
    pub uuid: Id,
    /// The commit of the root it was opened at.
    pub commit: u64,
    /// Mounted read-only: every change is refused.
    pub read_only: bool,
}

/// What rescue mode found (see the module docs).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RescueStatus {
    /// The storage class, as `StartupState` answers it (never `Pending`).
    pub storage: StorageReport,
    /// The pool mounted, exactly when `storage` is `Mounted`.
    pub pool: Option<Mount>,
}

/// The body's length: the class, the mounted byte, the UUID, the commit and the read-only
/// byte.
pub const STATUS_LEN: usize = REPORT_LEN + 1 + 16 + 8 + 1;
/// The whole answer.
pub const MAX: usize = HEADER_LEN + STATUS_LEN;

impl RescueStatus {
    /// The pool's health when one is mounted (the class's `Mounted` detail).
    pub fn health(&self) -> Option<Mounted> {
        match self.storage {
            StorageReport::Mounted(m) => Some(m),
            _ => None,
        }
    }

    /// A pool exactly when the class is `Mounted`, and never `Pending`.
    fn valid(&self) -> bool {
        self.storage != StorageReport::Pending && self.health().is_some() == self.pool.is_some()
    }
}

impl<'a> Body<'a> for RescueStatus {
    const ORDINAL: u32 = STATUS;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        if !self.valid() {
            return Err(BAD_MESSAGE);
        }
        let [outcome, detail] = self.storage.bytes();
        w.u8(outcome)?;
        w.u8(detail)?;
        let none = Mount {
            uuid: [0; 16],
            commit: 0,
            read_only: false,
        };
        let pool = self.pool.unwrap_or(none);
        w.bool(self.pool.is_some())?;
        w.bytes(&pool.uuid)?;
        w.u64(pool.commit)?;
        w.bool(pool.read_only)
    }

    fn read(h: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        if h.status != OK {
            return Err(BAD_MESSAGE);
        }
        let storage = StorageReport::from_bytes([r.u8()?, r.u8()?]).ok_or(BAD_MESSAGE)?;
        let mounted = r.bool()?;
        let pool = Mount {
            uuid: id(r)?,
            commit: r.u64()?,
            read_only: r.bool()?,
        };
        let empty = pool.uuid == [0; 16] && pool.commit == 0 && !pool.read_only;
        if !mounted && !empty {
            return Err(BAD_MESSAGE);
        }
        let status = RescueStatus {
            storage,
            pool: mounted.then_some(pool),
        };
        if !status.valid() {
            return Err(BAD_MESSAGE);
        }
        Ok(status)
    }
}

codec!(RescueStatus);
