//! Why the recovery console started, with a plain explanation for the person at the console.

/// Why the start went to rescue. One per row of the contract's startup distinctions and
/// admission table that stops a normal start, plus the second-stage failures and the fresh
/// installation. A read-only pool starts normally (owner ruling Q5, 2026-12-19), so it has no
/// cause of its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cause {
    /// The operator requested recovery through the boot image or the Shift key.
    Asked,
    /// Missing device: no block device, or it was lost.
    NoDevice,
    /// Unreadable media.
    Unreadable,
    /// Blank disk: nothing on it looks like a partition table.
    Blank,
    /// Invalid partition table.
    BadPartitionTable,
    /// A partition table without a Kura partition.
    NoPartition,
    /// A Kura partition with no pool label that reads: never set up, or its labels damaged.
    NoLabel,
    /// Incompatible format.
    Unsupported,
    /// Damaged pool that does not open.
    Damaged,
    /// Active purge guard.
    ActiveGuard,
    /// Ambiguous guard or invalid replay evidence.
    AmbiguousGuard,
    /// No safe root.
    NoSafeRoot,
    /// Failed storage service.
    ServiceFailed,
    /// No usable installed system.
    NoSystem,
    /// The pool names no default system (KuraFS 6L-2b; owner ruling 2026-12-19): it is not
    /// served and must be recreated. Its files may still be read.
    NoDefaultSystem,
    /// Unusable second-stage configuration.
    BadSystemConfig,
    /// The account service cannot start from the account storage: broken or missing storage on
    /// an existing installation, a fresh installation booted read-only (no record, or its first
    /// administrator saved but not yet marked provisioned, which a writable start completes:
    /// KuraFS 6M-3b), or a provisioning mark that cannot be made (a writable fresh
    /// installation whose `accountd` keeps exiting 5 ends here too).
    AccountsMissing,
    /// An explicitly initialized fresh installation, waiting for its first administrator. Not
    /// routed: the first administrator is made at the normal start, in `accountd`'s setup mode
    /// (KuraFS 6M-3 choice 7), so no rescue starts for it.
    FreshInstall,
}

impl Cause {
    /// Every cause, in the order above.
    pub const ALL: [Cause; 18] = [
        Cause::Asked,
        Cause::NoDevice,
        Cause::Unreadable,
        Cause::Blank,
        Cause::BadPartitionTable,
        Cause::NoPartition,
        Cause::NoLabel,
        Cause::Unsupported,
        Cause::Damaged,
        Cause::ActiveGuard,
        Cause::AmbiguousGuard,
        Cause::NoSafeRoot,
        Cause::ServiceFailed,
        Cause::NoSystem,
        Cause::NoDefaultSystem,
        Cause::BadSystemConfig,
        Cause::AccountsMissing,
        Cause::FreshInstall,
    ];

    /// A short plain explanation for the console.
    pub fn explain(self) -> &'static str {
        match self {
            Cause::Asked => "You requested recovery when Sumi started.",
            Cause::NoDevice => "No storage disk was found.",
            Cause::Unreadable => "A storage disk was found, but it cannot be read.",
            Cause::Blank => "Sumi found no partition table. The disk may still contain data.",
            Cause::BadPartitionTable => "The disk's partition table is damaged.",
            Cause::NoPartition => "The disk has no Sumi storage partition.",
            Cause::NoLabel => {
                "The Sumi partition has no readable label. It was never set up, or the label is damaged."
            }
            Cause::Unsupported => {
                "The disk uses a storage format this version of Sumi cannot read."
            }
            Cause::Damaged => "The storage on this disk is damaged and cannot be opened.",
            Cause::ActiveGuard => {
                "Removing old history was interrupted. The disk is stopped until that work is finished."
            }
            Cause::AmbiguousGuard => {
                "The records of an interrupted cleanup disagree. The disk is stopped and kept as it is."
            }
            Cause::NoSafeRoot => {
                "No saved state of the storage can be read safely. The disk is stopped and kept as it is."
            }
            Cause::ServiceFailed => "The storage service stopped working, so Sumi could not start.",
            Cause::NoSystem => "No usable Sumi system was found on the disk.",
            Cause::NoDefaultSystem => {
                "The disk names no default Sumi system, so Sumi cannot start from it. It must be recreated."
            }
            Cause::BadSystemConfig => "The system's startup settings cannot be used.",
            // KuraFS 6M-3b-2: also a fresh installation booted read-only (no record, or its
            // administrator saved and not yet marked) and a `PROVISION` that never succeeds, so
            // the text names no single reason, and says when a new system's administrator is
            // set up at all (made, or its saved one completed).
            Cause::AccountsMissing => {
                "The accounts cannot be used. A new system sets up its administrator only when started writable."
            }
            Cause::FreshInstall => "Sumi is newly installed and needs its first administrator.",
        }
    }

    /// The cause's byte on the wire from `init` to the recovery console (`sumi_proto::rescue`,
    /// KuraFS 6J-6): fixed per cause, from 1, a new cause taking the next free byte whatever
    /// its place in [`Cause::ALL`] (`NoDefaultSystem`, 6L-2b, is 18). Zero is no cause.
    pub fn byte(self) -> u8 {
        match self {
            Cause::Asked => 1,
            Cause::NoDevice => 2,
            Cause::Unreadable => 3,
            Cause::Blank => 4,
            Cause::BadPartitionTable => 5,
            Cause::NoPartition => 6,
            Cause::NoLabel => 7,
            Cause::Unsupported => 8,
            Cause::Damaged => 9,
            Cause::ActiveGuard => 10,
            Cause::AmbiguousGuard => 11,
            Cause::NoSafeRoot => 12,
            Cause::ServiceFailed => 13,
            Cause::NoSystem => 14,
            Cause::BadSystemConfig => 15,
            Cause::AccountsMissing => 16,
            Cause::FreshInstall => 17,
            Cause::NoDefaultSystem => 18,
        }
    }

    /// The cause of a wire byte ([`Cause::byte`]), or `None` for a byte that names none.
    pub fn from_byte(byte: u8) -> Option<Cause> {
        Cause::ALL.iter().copied().find(|c| c.byte() == byte)
    }

    /// The cause's name, as `init` logs it (`boot: rescue for <name>, …`) and as the recovery
    /// console passes it to the menu program (KuraFS 6J-6): the variant's name.
    pub fn name(self) -> &'static str {
        match self {
            Cause::Asked => "Asked",
            Cause::NoDevice => "NoDevice",
            Cause::Unreadable => "Unreadable",
            Cause::Blank => "Blank",
            Cause::BadPartitionTable => "BadPartitionTable",
            Cause::NoPartition => "NoPartition",
            Cause::NoLabel => "NoLabel",
            Cause::Unsupported => "Unsupported",
            Cause::Damaged => "Damaged",
            Cause::ActiveGuard => "ActiveGuard",
            Cause::AmbiguousGuard => "AmbiguousGuard",
            Cause::NoSafeRoot => "NoSafeRoot",
            Cause::ServiceFailed => "ServiceFailed",
            Cause::NoSystem => "NoSystem",
            Cause::NoDefaultSystem => "NoDefaultSystem",
            Cause::BadSystemConfig => "BadSystemConfig",
            Cause::AccountsMissing => "AccountsMissing",
            Cause::FreshInstall => "FreshInstall",
        }
    }

    /// The cause named `name` ([`Cause::name`], exactly), or `None`.
    pub fn from_name(name: &str) -> Option<Cause> {
        Cause::ALL.iter().copied().find(|c| c.name() == name)
    }

    /// Whether this cause stops the disk: only device diagnostics, the shell and power, whatever
    /// access a report claims (contract admission table, "Stopped").
    pub fn stops(self) -> bool {
        matches!(
            self,
            Cause::ActiveGuard | Cause::AmbiguousGuard | Cause::NoSafeRoot | Cause::Damaged
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::format;

    /// Both an explicit recovery launch and a physical Shift request use the same
    /// hand-off. A user who made the first request may have no keyboard attached.
    #[test]
    fn requested_recovery_does_not_claim_a_key_was_held() {
        let explanation = Cause::Asked.explain();
        assert!(explanation.contains("recovery"));
        assert!(!explanation.contains("held Shift"), "{explanation}");
    }

    /// 6J-6: every cause has one byte, 1 to the number of causes, each its own (the bytes of
    /// the first 17 as they were before 6L-2b, `NoDefaultSystem` the next), and one name, the
    /// variant's, and back; every other byte and name is none.
    #[test]
    fn bytes_and_names_round_trip() {
        // The whole table, pinned: a byte never changes meaning.
        let table = [
            (Cause::Asked, 1),
            (Cause::NoDevice, 2),
            (Cause::Unreadable, 3),
            (Cause::Blank, 4),
            (Cause::BadPartitionTable, 5),
            (Cause::NoPartition, 6),
            (Cause::NoLabel, 7),
            (Cause::Unsupported, 8),
            (Cause::Damaged, 9),
            (Cause::ActiveGuard, 10),
            (Cause::AmbiguousGuard, 11),
            (Cause::NoSafeRoot, 12),
            (Cause::ServiceFailed, 13),
            (Cause::NoSystem, 14),
            (Cause::BadSystemConfig, 15),
            (Cause::AccountsMissing, 16),
            (Cause::FreshInstall, 17),
            (Cause::NoDefaultSystem, 18),
        ];
        assert_eq!(table.len(), Cause::ALL.len());
        for (c, b) in table {
            assert_eq!(c.byte(), b, "{c:?}");
        }
        for c in Cause::ALL {
            assert_eq!(Cause::from_byte(c.byte()), Some(c));
            assert_eq!(c.name(), format!("{c:?}"));
            assert_eq!(Cause::from_name(c.name()), Some(c));
        }
        for b in 0..=u8::MAX {
            let known = (1..=18).contains(&b);
            assert_eq!(Cause::from_byte(b).is_some(), known, "{b}");
        }
        for bad in ["", "asked", "ASKED", "Asked ", "Unknown", "-"] {
            assert_eq!(Cause::from_name(bad), None, "{bad:?}");
        }
    }
}
