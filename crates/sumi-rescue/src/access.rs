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
    /// Every mode, in the order above.
    pub const ALL: [Access; 7] = [
        Access::Unavailable,
        Access::Stopped,
        Access::Unknown,
        Access::Uncertain,
        Access::NoPool,
        Access::ReadOnly,
        Access::Admitted,
    ];

    /// The mode's byte on the wire from `init` to the recovery console (`sumi_proto::rescue`,
    /// KuraFS 6J-6): fixed per mode, from 1 (as `Cause::byte`), a new mode taking the next free
    /// byte. Zero is no mode.
    pub fn byte(self) -> u8 {
        match self {
            Access::Unavailable => 1,
            Access::Stopped => 2,
            Access::Unknown => 3,
            Access::Uncertain => 4,
            Access::NoPool => 5,
            Access::ReadOnly => 6,
            Access::Admitted => 7,
        }
    }

    /// The mode of a wire byte ([`Access::byte`]), or `None` for a byte that names none.
    pub fn from_byte(byte: u8) -> Option<Access> {
        Access::ALL.iter().copied().find(|a| a.byte() == byte)
    }

    /// The mode's name, as `init` logs it (`…, access <name>`) and as the recovery console
    /// passes it to the menu program (KuraFS 6J-6): the variant's name.
    pub fn name(self) -> &'static str {
        match self {
            Access::Unavailable => "Unavailable",
            Access::Stopped => "Stopped",
            Access::Unknown => "Unknown",
            Access::Uncertain => "Uncertain",
            Access::NoPool => "NoPool",
            Access::ReadOnly => "ReadOnly",
            Access::Admitted => "Admitted",
        }
    }

    /// The mode named `name` ([`Access::name`], exactly), or `None`.
    pub fn from_name(name: &str) -> Option<Access> {
        Access::ALL.iter().copied().find(|a| a.name() == name)
    }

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
            // An intact pool that is not served (KuraFS 6L-2b): its files may be looked at
            // and copied out before it is recreated, and nothing is changed.
            Storage::ReadOnly | Storage::NoDefaultSystem => Access::ReadOnly,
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

    /// The access when two reports of one boot disagree (6J-5): the normal start's report,
    /// which sent the boot to rescue, and the rescue storage service's own. The stricter wins
    /// (the 6J-4b review's recommendation; owner has not seen this ruling): equal modes stand;
    /// a mode that sees a pool ([`Access::ReadOnly`], [`Access::Admitted`]) against
    /// [`Access::NoPool`] is [`Access::Uncertain`], since a pool seen once may still be there
    /// and must never be formatted over; otherwise the higher of `Stopped`, `Unavailable`,
    /// `Unknown`, `Uncertain`, `ReadOnly`, `NoPool`, `Admitted`, in that order. Symmetric.
    pub fn stricter(self, other: Access) -> Access {
        let sees_pool = |a: Access| matches!(a, Access::ReadOnly | Access::Admitted);
        if self == other {
            return self;
        }
        if (sees_pool(self) && other == Access::NoPool)
            || (sees_pool(other) && self == Access::NoPool)
        {
            return Access::Uncertain;
        }
        if self.rank() >= other.rank() {
            self
        } else {
            other
        }
    }

    /// How strict a mode is, for [`Access::stricter`]: higher is stricter.
    fn rank(self) -> u8 {
        match self {
            Access::Admitted => 0,
            Access::NoPool => 1,
            Access::ReadOnly => 2,
            Access::Uncertain => 3,
            Access::Unknown => 4,
            Access::Unavailable => 5,
            Access::Stopped => 6,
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

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::format;

    const ALL: [Access; 7] = Access::ALL;

    /// 6J-6: every mode has one byte from 1 and one name, the variant's, and back; every other
    /// byte and name is none.
    #[test]
    fn bytes_and_names_round_trip() {
        // The whole table, pinned: a byte never changes meaning.
        let table = [
            (Access::Unavailable, 1),
            (Access::Stopped, 2),
            (Access::Unknown, 3),
            (Access::Uncertain, 4),
            (Access::NoPool, 5),
            (Access::ReadOnly, 6),
            (Access::Admitted, 7),
        ];
        assert_eq!(table.len(), ALL.len());
        for (a, b) in table {
            assert_eq!(a.byte(), b, "{a:?}");
        }
        for a in ALL {
            assert_eq!(Access::from_byte(a.byte()), Some(a));
            assert_eq!(a.name(), format!("{a:?}"));
            assert_eq!(Access::from_name(a.name()), Some(a));
        }
        for b in 0..=u8::MAX {
            assert_eq!(Access::from_byte(b).is_some(), (1..=7).contains(&b), "{b}");
        }
        for bad in ["", "admitted", "Admitted\n", "Asked"] {
            assert_eq!(Access::from_name(bad), None, "{bad:?}");
        }
    }

    /// What a mode lets rescue do: read, write after confirmation, format.
    fn allows(a: Access) -> (bool, bool, bool) {
        (
            a.no_read().is_none(),
            a.no_write().is_none(),
            a.no_format().is_none(),
        )
    }

    /// 6J-5: two disagreeing reports give the stricter mode, symmetric, never one that allows
    /// more than both, and a pool seen by one report is never formattable.
    #[test]
    fn the_stricter_of_two_reports_wins() {
        use Access::*;
        assert_eq!(Admitted.stricter(ReadOnly), ReadOnly);
        assert_eq!(Admitted.stricter(Stopped), Stopped);
        assert_eq!(Unknown.stricter(Admitted), Unknown);
        assert_eq!(Unavailable.stricter(Admitted), Unavailable);
        assert_eq!(Stopped.stricter(Unavailable), Stopped);
        assert_eq!(Uncertain.stricter(NoPool), Uncertain);
        assert_eq!(Unknown.stricter(Uncertain), Unknown);
        assert_eq!(NoPool.stricter(Admitted), Uncertain);
        assert_eq!(ReadOnly.stricter(NoPool), Uncertain);
        for a in ALL {
            assert_eq!(a.stricter(a), a);
            for b in ALL {
                let s = a.stricter(b);
                assert_eq!(s, b.stricter(a), "{a:?} {b:?}");
                let (sr, sw, sf) = allows(s);
                let (ar, aw, af) = allows(a);
                let (br, bw, bf) = allows(b);
                assert!(!sr || (ar && br), "{a:?} {b:?} reads");
                assert!(!sw || (aw && bw), "{a:?} {b:?} writes");
                assert!(!sf || (af && bf), "{a:?} {b:?} formats");
                let pool = |x: Access| matches!(x, ReadOnly | Admitted);
                if a != b && (pool(a) || pool(b)) {
                    assert!(!sf, "{a:?} {b:?}: a pool seen once is never formatted");
                }
            }
        }
    }
}
