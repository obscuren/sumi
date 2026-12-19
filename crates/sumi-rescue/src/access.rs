//! What rescue may do to the disk (contract admission table). Rescue always opens read-only;
//! an access mode says what can be read and which confirmed operations may later ask for
//! narrowly scoped write authority.

use crate::startup::Storage;

const NO_DISK: &str = "There is no disk to read.";
const STOPPED: &str = "The disk is stopped. Only device checks are safe.";
const NOT_KNOWN: &str = "The disk's state is not known. Look for disks again first.";
const MAY_HOLD_DATA: &str =
    "The disk may hold data Sumi cannot read, so it is kept as it is. Look for disks again first.";
const NO_STORAGE: &str = "There is no storage to read on this disk.";
const INCOMPLETE: &str = "Not safe: the storage's records are incomplete.";

/// What rescue may do, from the storage report.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    /// No device: nothing to read or change. Report the device state and offer a rescan.
    Unavailable,
    /// Bounded device diagnostics only: no browsing, export, repair, rewind, image refresh,
    /// format or override.
    Stopped,
    /// The storage service failed, so the disk's state is not known until a rescan reports it.
    Unknown,
    /// The disk could not be looked at fully, or holds a format this build does not know:
    /// unreadable media, a damaged partition table, a Kura partition whose labels do not read
    /// or decode, an unsupported pool. A pool may be there (blankness is never inferred from
    /// an error, damaged labels may front intact pool data, and an unsupported pool may be a
    /// newer one), so nothing is browsed and nothing is formatted or erased.
    Uncertain,
    /// A readable disk that holds no pool: blank, or no Kura partition. Nothing to browse; disk
    /// utilities may be offered after their own eligibility check.
    NoPool,
    /// A safe read view with uncertain ownership or structure: only validated paths, and never
    /// repair, wipe, release or allocation. Rescue reaches it from a read-only pool with Shift
    /// held or after a failed second stage; without either, a read-only pool starts normally
    /// (owner ruling Q5, 2026-12-19).
    ReadOnly,
    /// Safe admission (healthy or degraded): opened read-only; a confirmed operation may ask
    /// for write authority.
    Admitted,
}

impl Access {
    /// The access mode for `storage`.
    pub fn of(storage: Storage) -> Access {
        match storage {
            Storage::NoDevice => Access::Unavailable,
            Storage::Damaged
            | Storage::ActiveGuard
            | Storage::AmbiguousGuard
            | Storage::NoSafeRoot => Access::Stopped,
            Storage::ServiceFailed => Access::Unknown,
            Storage::Unreadable
            | Storage::BadPartitionTable
            | Storage::NoLabel
            | Storage::Unsupported => Access::Uncertain,
            Storage::Blank | Storage::NoPartition => Access::NoPool,
            Storage::ReadOnly => Access::ReadOnly,
            Storage::Degraded | Storage::Healthy => Access::Admitted,
        }
    }

    /// A short plain explanation for the console.
    pub fn explain(self) -> &'static str {
        match self {
            Access::Unavailable => NO_DISK,
            Access::Stopped => {
                "Only device checks are allowed. Nothing on the disk is read or changed."
            }
            Access::Unknown => NOT_KNOWN,
            Access::Uncertain => "The disk may hold data Sumi cannot read. It is kept as it is.",
            Access::NoPool => NO_STORAGE,
            Access::ReadOnly => {
                "Files can be looked at, but nothing is changed. Repairs are not safe."
            }
            Access::Admitted => "Files can be looked at. Nothing is changed unless you confirm it.",
        }
    }

    /// Why nothing in the pool can be read, or `None` when it can.
    pub fn no_read(self) -> Option<&'static str> {
        match self {
            Access::Unavailable => Some(NO_DISK),
            Access::Stopped => Some(STOPPED),
            Access::Unknown => Some(NOT_KNOWN),
            Access::Uncertain => Some(MAY_HOLD_DATA),
            Access::NoPool => Some(NO_STORAGE),
            Access::ReadOnly | Access::Admitted => None,
        }
    }

    /// Why no confirmed operation may write to the pool, or `None` when one may.
    pub fn no_write(self) -> Option<&'static str> {
        match self {
            Access::ReadOnly => Some(INCOMPLETE),
            Access::Admitted => None,
            _ => self.no_read(),
        }
    }

    /// Why the disk may not be formatted or erased, or `None` when it may be offered (after its
    /// own eligibility check and a typed confirmation).
    pub fn no_format(self) -> Option<&'static str> {
        match self {
            Access::Unavailable => Some("There is no disk."),
            Access::Stopped => Some("The disk is stopped and must be kept as it is."),
            Access::Unknown => Some(NOT_KNOWN),
            Access::Uncertain => Some(MAY_HOLD_DATA),
            Access::ReadOnly => Some(INCOMPLETE),
            Access::NoPool | Access::Admitted => None,
        }
    }
}
