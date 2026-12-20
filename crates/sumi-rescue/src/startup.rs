//! Normal start or rescue: [`decide`], a truth table over the held Shift key, the storage
//! report and the second stage's outcome (contract, "Entry and trust" and "Admission before
//! root selection").
//!
//! How the existing errors line up with [`Storage`] (the caller maps them; this crate has no
//! dependency on the engine):
//!
//! | Observed (`kurafsd` `NoPool`, engine `OpenError`, Q3 `health::State`) | [`Storage`] |
//! |---|---|
//! | `NoPool::Device(NOT_FOUND)`: no device at the probe | [`Storage::NoDevice`] |
//! | `NoPool::Device(_)` other, `NoPool::Disk`, `Gpt(Disk(_))`, `Open(Disk(_))` | [`Storage::Unreadable`] |
//! | `Gpt(NoGpt)` | [`Storage::Blank`] |
//! | `Gpt(Damaged)`, `NoPool::Partition` | [`Storage::BadPartitionTable`] |
//! | `NoPool::NoPartition` | [`Storage::NoPartition`] |
//! | `Open(NotKura)` | [`Storage::NoLabel`] |
//! | `Open(Unsupported)`, `Open(PredatesInstallRecord)` (6L-1: owner ruling Q10) | [`Storage::Unsupported`] |
//! | `Open(Damaged(_))` | [`Storage::Damaged`] |
//! | a purge guard active (purge interlock) | [`Storage::ActiveGuard`] |
//! | guards that disagree or do not read, invalid replay evidence | [`Storage::AmbiguousGuard`] |
//! | `Open(NoSuchRoot)`, `Open(Ineligible)` | [`Storage::NoSafeRoot`] |
//! | an installation record that names no default system (KuraFS 6L-2b, `NoPool::NoSystem`: read before any write, owner ruling 2026-12-19) | [`Storage::NoDefaultSystem`] |
//! | the storage service did not start, crashed or timed out; a serving `kurafsd` that reports Q3 `Stopped` or `Unavailable` (`kurafsd`'s `report::mounted` sends both as `Stopped(Failed)`: the pool or its device failed while serving) | [`Storage::ServiceFailed`] |
//! | Q3 `ReadOnly`, `Degraded`, `Healthy` | the variant of that name |
//!
//! A pool that fails while serving is not evidence of a missing device or of no safe root: it
//! maps to [`Storage::ServiceFailed`] (access `Unknown`, rescan first), not to
//! [`Storage::NoSafeRoot`], whose cause stops and holds the disk. The contract names no state
//! for this case; its admission rows describe what a probe found.
//!
//! Known engine gap: `Open(NotKura)` also covers two label reads that both failed with `Io`
//! or both failed to decode, so today it is always reported as [`Storage::NoLabel`], never
//! [`Storage::Unreadable`], until the engine tells the cases apart. Either way the disk may
//! hold a pool, so [`Storage::NoLabel`] is uncertain access: never browsed, formatted or
//! erased.
//!
//! The `STARTUP_STATE` wire (sumi-proto `storage::report`, 6J-4a) carries the
//! `StorageReport` that `kurafsd`'s `decide::classify` (user-std/kurafsd/src/decide.rs)
//! builds from the rows above, so the classification has one home. The caller maps it
//! variant by variant, never by the wire's outcome group: `NoPool(NoLabel)` and
//! `NoPool(Unsupported)` may still front a pool (uncertain access here), and a wire `Stopped`
//! is not always [`crate::Access::Stopped`].
//!
//! - `Pending`: the caller waits and does not call [`decide`]; a wait that runs out is
//!   [`Storage::ServiceFailed`].
//! - `Mounted(state)`: the Q3 variant of that name.
//! - `NoPool(class)`: the [`Storage`] variant of the same name.
//! - `Stopped(Failed)`: [`Storage::ServiceFailed`]; any other `Stopped(cause)`: the
//!   [`Storage`] variant of the same name.
//!
//! The `STARTUP_KEY` wire (sumi-proto `screen::startup`, 6J-3) answers `StartupShift`: `Held`,
//! `NotHeld` or `NoKeyboard`. `Held` is [`Shift::Held`]; `NotHeld` and `NoKeyboard` are
//! [`Shift::NotHeld`] (owner ruling Q4): no keyboard, no intentional entry; the automatic
//! fallback still applies.

use crate::cause::Cause;

/// Shift during the detection window at startup (contract, "Entry and trust").
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shift {
    Held,
    NotHeld,
}

/// What the storage probe found, before any writable open. Every probe is bounded; a probe
/// that gives up reports what it saw, never a guess (blankness is never inferred from an error).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Storage {
    /// No block device at the probe: none, or it was lost before a rescan.
    NoDevice,
    /// A device is there but cannot be read.
    Unreadable,
    /// Nothing on the disk looks like a partition table.
    Blank,
    /// A partition table is there but damaged, or the Kura partition does not fit the disk.
    BadPartitionTable,
    /// A partition table without a Kura partition.
    NoPartition,
    /// A Kura partition with no pool label that reads.
    NoLabel,
    /// A pool of a format or feature this build does not know.
    Unsupported,
    /// The pool is damaged and does not open.
    Damaged,
    /// A purge guard is active.
    ActiveGuard,
    /// The purge guards disagree or do not read, or the replay evidence is invalid.
    AmbiguousGuard,
    /// No commit slot names a root that can be safely read.
    NoSafeRoot,
    /// The pool's installation record names no default system (KuraFS 6L-2b): it is not
    /// served and must be recreated. Nothing was written to it; rescue may read it.
    NoDefaultSystem,
    /// The storage service did not start, stopped or timed out.
    ServiceFailed,
    /// A safe read view, but ownership or structure is uncertain (Q3 read-only).
    ReadOnly,
    /// Local damage with proven containment (Q3 degraded).
    Degraded,
    /// No known damage, safe admission (Q3 healthy).
    Healthy,
}

/// What the second stage (the installed system started from the pool) came to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SecondStage {
    /// Not started yet: storage is decided first, and a start with Shift never starts it.
    Pending,
    /// Started and running.
    Started,
    /// No usable sealed system is selected.
    NoSystem,
    /// The second-stage configuration cannot be used.
    BadSystemConfig,
    /// The account service was given up: its storage is missing or broken on an existing
    /// installation, a fresh installation was booted read-only (no record yet, or its first
    /// administrator saved but not yet marked provisioned, which a writable start completes),
    /// or the provisioning mark cannot be made (KuraFS 6M-3b).
    AccountsMissing,
    /// An explicitly initialized fresh installation, waiting for its first administrator. Not
    /// reached: the first administrator is made at the normal start, in `accountd`'s setup
    /// mode, so no rescue starts for it (KuraFS 6M-3 choice 7).
    FreshInstall,
}

/// How the system starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Startup {
    /// Go on with the normal start (or keep running).
    Normal,
    /// Start the independent recovery console, for this reason.
    Rescue(Cause),
}

/// The start, from the Shift key, the storage report and the second stage's outcome.
///
/// 1. A storage report that cannot support a normal start goes to rescue with its own cause,
///    Shift or not, so the console names the real problem. Degraded starts normally, and so
///    does read-only, with the system-wide read-only warning (owner ruling Q5, 2026-12-19).
///    Shift on a read-only pool gives [`Cause::Asked`] with read-only access.
/// 2. Otherwise Shift goes to rescue as [`Cause::Asked`]. Rescue still opens read-only.
/// 3. Otherwise a failed second stage goes to rescue with its cause; pending or started is
///    normal.
pub fn decide(shift: Shift, storage: Storage, second: SecondStage) -> Startup {
    if let Some(cause) = storage_cause(storage) {
        return Startup::Rescue(cause);
    }
    if shift == Shift::Held {
        return Startup::Rescue(Cause::Asked);
    }
    match second {
        SecondStage::Pending | SecondStage::Started => Startup::Normal,
        SecondStage::NoSystem => Startup::Rescue(Cause::NoSystem),
        SecondStage::BadSystemConfig => Startup::Rescue(Cause::BadSystemConfig),
        SecondStage::AccountsMissing => Startup::Rescue(Cause::AccountsMissing),
        SecondStage::FreshInstall => Startup::Rescue(Cause::FreshInstall),
    }
}

/// The cause when `storage` alone cannot support a normal start.
fn storage_cause(storage: Storage) -> Option<Cause> {
    Some(match storage {
        Storage::NoDevice => Cause::NoDevice,
        Storage::Unreadable => Cause::Unreadable,
        Storage::Blank => Cause::Blank,
        Storage::BadPartitionTable => Cause::BadPartitionTable,
        Storage::NoPartition => Cause::NoPartition,
        Storage::NoLabel => Cause::NoLabel,
        Storage::Unsupported => Cause::Unsupported,
        Storage::Damaged => Cause::Damaged,
        Storage::ActiveGuard => Cause::ActiveGuard,
        Storage::AmbiguousGuard => Cause::AmbiguousGuard,
        Storage::NoSafeRoot => Cause::NoSafeRoot,
        Storage::NoDefaultSystem => Cause::NoDefaultSystem,
        Storage::ServiceFailed => Cause::ServiceFailed,
        Storage::ReadOnly | Storage::Degraded | Storage::Healthy => return None,
    })
}

#[cfg(test)]
mod tests;
