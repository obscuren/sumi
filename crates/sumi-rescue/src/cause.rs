//! Why the recovery console started, with a plain explanation for the person at the console.

/// Why the start went to rescue. One per row of the contract's startup distinctions and
/// admission table that stops a normal start, plus the second-stage failures and the fresh
/// installation. A read-only pool starts normally (owner ruling Q5, 2026-12-19), so it has no
/// cause of its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cause {
    /// Shift was held at startup.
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
    /// Broken or missing account storage on an existing installation.
    AccountsMissing,
    /// An explicitly initialized fresh installation, waiting for its first administrator.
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
            Cause::Asked => "You held Shift while Sumi started, so the recovery menu opened.",
            Cause::NoDevice => "No storage disk was found.",
            Cause::Unreadable => "A storage disk was found, but it cannot be read.",
            Cause::Blank => "The storage disk is empty: it has no partitions.",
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
            Cause::AccountsMissing => {
                "The account records cannot be read. Sumi does not create new ones on an existing system."
            }
            Cause::FreshInstall => "Sumi is newly installed and needs its first administrator.",
        }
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
