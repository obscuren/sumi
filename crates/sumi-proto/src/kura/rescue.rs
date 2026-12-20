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
//!
//! **The recovery menu's requests (KuraFS 6J-7).** On a connection to `kurafsd rescue`'s
//! read-only tree (any of its tree nodes, published below `/pool` and kept in the console's
//! view only where the menu's access allows reads), the rescue service answers two more
//! requests, both read-only, with no approval and no handles ([`GetStatus`] stays the storage
//! connection's). What only administrators read online is answered only while the rescue
//! model's switch allows it (`sumi_rescue::ADMIN_READS`, off pending the owner), else
//! `ACCESS_DENIED`:
//!
//! - `kura::MANAGE` with `Op::Health` (the public state, always) or, with the switch,
//!   `Op::PoolStatus` or `Op::Check` (start and polls), as a `/home` connection and an
//!   approval answer them (`Fs::inspect_read_only`); every other operation is
//!   `ACCESS_DENIED`;
//! - with the switch, [`RewindAsk`] at [`REWIND`]: the retained roots a rewind could go back
//!   to, or the preview of one of them, answered [`RewindView`] under the same ordinal (the
//!   pool's identity, commits, homes and integrity findings; `ACCESS_DENIED` without the
//!   switch): the roots listed
//!   (each its commit, its slot digest and whether a rewind there is eligible) and the text
//!   the menu shows. A preview never carries the typed confirmation; the rewind itself is
//!   not served (KuraFS 6L-5).
//!
//! **The recovery export (KuraFS 6K-6a).** On the same tree connections, [`ExportAsk`] at
//! [`EXPORT`] looks at the export disk, takes the operator's confirmation of it and plans the
//! export of the connection's directory (module [`export`]); `kurafsd` answers it only in
//! rescue, with a pool mounted, and takes only what is open to everyone.

use super::{BAD_MESSAGE, Body, Header, Id, OK, Reader, Status, Writer, codec, id};
use crate::HEADER_LEN;
use crate::header::empty_message;
use crate::storage::{Mounted, REPORT_LEN, StorageReport};
use alloc::string::String;
use alloc::vec::Vec;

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

pub mod export;
pub use export::{
    ALIAS_MAX, CandidateView, EXPORT, EXPORT_MAX, ExportAccess, ExportAnswer, ExportAsk,
    ExportFormat, ExportRefusal, LINE_MAX, PlanView, REASON_MAX, TARGET_MAX, target_parts,
};

/// [`RewindAsk`] and its answer, [`RewindView`] (KuraFS 6J-7): the next ordinal after
/// [`STATUS`].
pub const REWIND: u32 = 0x112A;

/// The most roots a [`RewindView`] lists: more than a pool retains (64 recent and 10 timed
/// ring slots).
pub const ROOTS_MAX: usize = 80;
/// The most text a [`RewindView`] carries, in bytes.
pub const TEXT_MAX: usize = 16 * 1024;
/// A whole [`RewindView`] at its largest.
pub const REWIND_MAX: usize = HEADER_LEN + 1 + ROOTS_MAX * (8 + 32 + 1) + 2 + TEXT_MAX;

/// A retained root as the engine names it: its commit number and its slot digest (commit
/// numbers recur after a rewind, so the number alone names nothing).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RootRef {
    pub commit: u64,
    pub digest: [u8; 32],
}

/// The menu's question: the roots (`root` none), or the preview of `root`.
///
/// Body: a kind byte (0 the list, 1 a preview), the commit (little-endian) and the digest;
/// for the list both are zero. Anything else is [`BAD_MESSAGE`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RewindAsk {
    pub root: Option<RootRef>,
}

impl<'a> Body<'a> for RewindAsk {
    const ORDINAL: u32 = REWIND;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        let none = RootRef {
            commit: 0,
            digest: [0; 32],
        };
        let root = self.root.unwrap_or(none);
        w.u8(u8::from(self.root.is_some()))?;
        w.u64(root.commit)?;
        w.bytes(&root.digest)
    }

    fn read(h: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        if h.status != OK {
            return Err(BAD_MESSAGE);
        }
        let kind = r.u8()?;
        let root = RootRef {
            commit: r.u64()?,
            digest: r.take(32)?.try_into().map_err(|_| BAD_MESSAGE)?,
        };
        match kind {
            0 if root.commit == 0 && root.digest == [0; 32] => Ok(RewindAsk { root: None }),
            1 => Ok(RewindAsk { root: Some(root) }),
            _ => Err(BAD_MESSAGE),
        }
    }
}

codec!(RewindAsk);

/// The answer to a [`RewindAsk`]: the roots it lists, each with whether a rewind there is
/// eligible (the list's; a preview lists none), and the text the menu shows.
///
/// Body: the count (at most [`ROOTS_MAX`]), each root's commit, digest and eligible byte,
/// then the text (two-byte length, at most [`TEXT_MAX`] bytes): not empty, lines separated by
/// `\n`, no other control character. Two roots with one digest, or anything else, are
/// [`BAD_MESSAGE`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RewindView {
    pub roots: Vec<(RootRef, bool)>,
    pub text: String,
}

impl RewindView {
    fn valid(&self) -> bool {
        let digests = |i: usize| self.roots[i].0.digest;
        self.roots.len() <= ROOTS_MAX
            && (0..self.roots.len()).all(|i| (0..i).all(|j| digests(j) != digests(i)))
            && text_ok(&self.text)
    }
}

/// Text a [`RewindView`] may carry: see its docs.
fn text_ok(text: &str) -> bool {
    !text.is_empty() && text.len() <= TEXT_MAX && !text.chars().any(|c| c.is_control() && c != '\n')
}

impl<'a> Body<'a> for RewindView {
    const ORDINAL: u32 = REWIND;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        if !self.valid() {
            return Err(BAD_MESSAGE);
        }
        w.u8(u8::try_from(self.roots.len()).map_err(|_| BAD_MESSAGE)?)?;
        for (root, eligible) in &self.roots {
            w.u64(root.commit)?;
            w.bytes(&root.digest)?;
            w.bool(*eligible)?;
        }
        w.str16(&self.text, TEXT_MAX)
    }

    fn read(h: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        if h.status != OK {
            return Err(BAD_MESSAGE);
        }
        let n = usize::from(r.u8()?);
        if n > ROOTS_MAX {
            return Err(BAD_MESSAGE);
        }
        let mut roots = Vec::with_capacity(n);
        for _ in 0..n {
            let root = RootRef {
                commit: r.u64()?,
                digest: r.take(32)?.try_into().map_err(|_| BAD_MESSAGE)?,
            };
            roots.push((root, r.bool()?));
        }
        let view = RewindView {
            roots,
            text: r.str16(TEXT_MAX)?.into(),
        };
        if !view.valid() {
            return Err(BAD_MESSAGE);
        }
        Ok(view)
    }
}

codec!(RewindView);
