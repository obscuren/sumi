//! `init`'s boot decision (KuraFS 6J-5; recovery contract "Entry and trust", "Storage report";
//! owner rulings 2026-12-19 Q4, Q5 and Q6): whether the system starts normally or goes to the
//! rescue stage, and how a late failure tears the normal start down. Host-tested here, with
//! the time passed in; `init` does the asking, starting and stopping.
//!
//! The order, with a rescue stage (`sumi_config::rescue_stage`):
//!
//! 1. The first stage's nodes the rescue stage does not replace start (`devd`, `dispd`, the
//!    log screen). The replaced ones (`kurafsd`) are held back.
//! 2. [`Boot::new`]: ask `dispd` whether Shift was held (`STARTUP_KEY`), when the first stage
//!    publishes the startup-key node; else Shift is not held. The answer comes when `dispd`'s
//!    latch decides: 1.5 s after the keyboard attached, or 3 s after `dispd` started with no
//!    keyboard (Q4), later if its devices open slowly ([`SHIFT_WAIT_NS`] bounds the wait; no
//!    answer counts as not held, as no keyboard does).
//! 3. [`Boot::shift`]: Held goes to rescue at once, before the normal `kurafsd` ever opens the
//!    disk for writing (nothing to tear down). Otherwise the held nodes start and `init` reads
//!    the storage report (`STARTUP_STATE`, [`STORAGE_WAIT_NS`]; `Pending` waits, no answer is
//!    `ServiceFailed`).
//! 4. [`Boot::storage`]: `sumi_rescue::decide` with the report. A report that cannot support a
//!    normal start falls back to rescue (Q5: no pool, a stopped pool, a failed service); the
//!    normal `kurafsd` runs, so the fallback tears it down. Degraded and read-only start
//!    normally, with [`Boot::warning`].
//! 5. [`Boot::second`]: the second stage's outcome, at its start (no system, a bad
//!    configuration: [`second_of`]) and while it runs (account storage given up:
//!    [`accounts_gave_up`]). A failure falls back to rescue with a teardown.
//! 6. [`Boot::rescue_report`]: once the rescue `kurafsd` reports, the cause and access the
//!    console shows. With Shift held, `decide` with the rescue report (a disk that cannot
//!    start normally keeps its own cause); after a fallback the fallback's cause, and the
//!    stricter access of the two reports ([`Access::stricter`]).
//!
//! Teardown (Q6, [`Teardown`]): the normal services are stopped in order (the desktop group,
//! the second stage, then the held nodes, each last started first). If the storage service
//! exited within its `stop_wait` and the block driver confirms it drained (an open of the raw
//! disk without `WRITE` is admitted: `sumi-blk` admits a reader only with no writer left, open
//! or closing with requests in flight), the rescue stage starts in place. Otherwise `init`
//! shows the "restart holding Shift" state and starts nothing more.

use sumi_abi::Error;
use sumi_config::{Node, ROOT, Storage as OwnStorage};
use sumi_proto::screen::startup::StartupShift;
use sumi_proto::storage::{Mounted, NoPoolClass, StopCause, StorageReport};
use sumi_proto::{BUSY, NOT_FOUND, OK, Status, UNAVAILABLE, from_error};
pub use sumi_rescue::{Access, Cause, SecondStage, Shift, Startup, Storage};

use crate::{ChildState, NS_PER_MS, NS_PER_S};

/// How long `init` waits for `dispd`'s Shift answer, from its first ask: `dispd`'s worst
/// start (5 s to claim the screen, then three device opens of 10 s each) and its 3 s keyboard
/// wait and 1.5 s window, with margin. Only a `dispd` that never answers costs this much.
pub const SHIFT_WAIT_NS: u64 = 40 * NS_PER_S;
/// How long `init` waits for the storage report, from its first ask: `kurafsd`'s bounded
/// retries (about 1.5 s) and its pool open, as long as the second stage's wait.
pub const STORAGE_WAIT_NS: u64 = 30 * NS_PER_S;
/// How often an ask that got no answer yet is tried again.
pub const ASK_AGAIN_NS: u64 = 50 * NS_PER_MS;
/// How long the block driver has to confirm it drained the stopped storage service.
pub const DRAIN_WAIT_NS: u64 = 2 * NS_PER_S;
/// How often the drain is probed again.
pub const DRAIN_AGAIN_NS: u64 = 50 * NS_PER_MS;
/// Where the account service publishes (`accountd`, consoles spec §16.2).
pub const ACCOUNTS: &str = "/svc/accounts";

/// What one ask came to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Try<T> {
    /// An answer.
    Answer(T),
    /// Nothing yet: the node is not bound, its server is (re)starting or the answer is
    /// `Pending`. Asked again until the deadline.
    NotYet,
    /// A refusal that asking again will not change (a status other than not bound or gone, a
    /// malformed answer): the ask ends now.
    Refused,
}

/// What to do after an ask ([`Asking::after`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Asked<T> {
    Got(T),
    /// Ask again at this time.
    Again(u64),
    /// No answer: the deadline passed, or the ask was refused.
    GaveUp,
}

/// A bounded ask: tried until a deadline, every [`ASK_AGAIN_NS`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Asking {
    deadline: u64,
}

impl Asking {
    /// An ask first made at `now`, answered within `wait`.
    pub fn new(now: u64, wait: u64) -> Asking {
        Asking {
            deadline: now.saturating_add(wait),
        }
    }

    /// The deadline each try's own waits end at.
    pub fn deadline(&self) -> u64 {
        self.deadline
    }

    /// A try that ended at `now` with `got`.
    pub fn after<T>(&self, now: u64, got: Try<T>) -> Asked<T> {
        match got {
            Try::Answer(t) => Asked::Got(t),
            Try::Refused => Asked::GaveUp,
            Try::NotYet => {
                let at = now.saturating_add(ASK_AGAIN_NS);
                if at >= self.deadline {
                    Asked::GaveUp
                } else {
                    Asked::Again(at)
                }
            }
        }
    }
}

/// Whether an ask that failed with `status` is asked again: the node is not bound yet
/// (`NOT_FOUND`), its server is gone or restarting (`UNAVAILABLE`, `PEER_CLOSED`), or it holds
/// too many asks (`BUSY`). Anything else (a refusal, a malformed answer, the deadline) ends
/// the ask.
pub fn asks_again(status: Status) -> bool {
    status == NOT_FOUND
        || status == UNAVAILABLE
        || status == BUSY
        || status == from_error(Error::PeerClosed)
}

/// What one ask that came back with `status` (and, for `OK`, the answer `decoded` from the
/// reply) is, for [`Asking::after`]. `decoded` is `None` for a reply that does not decode, or
/// for an answer that says "not yet" (`Pending`).
pub fn try_of<T>(status: Status, decoded: Option<Option<T>>) -> Try<T> {
    if status != OK {
        return if asks_again(status) {
            Try::NotYet
        } else {
            Try::Refused
        };
    }
    match decoded {
        Some(Some(t)) => Try::Answer(t),
        Some(None) => Try::NotYet,
        None => Try::Refused,
    }
}

/// The Shift answer on the `STARTUP_KEY` wire (6J-3), or `None` for no answer: Held is held;
/// NotHeld, NoKeyboard and no answer are not (owner ruling Q4: no keyboard, no intentional
/// entry; the automatic fallback still applies).
pub fn shift_of(answer: Option<StartupShift>) -> Shift {
    match answer {
        Some(StartupShift::Held) => Shift::Held,
        Some(StartupShift::NotHeld | StartupShift::NoKeyboard) | None => Shift::NotHeld,
    }
}

/// The storage report on the `STARTUP_STATE` wire (6J-4a) as the rescue model's [`Storage`],
/// variant by variant (`sumi_rescue`'s startup docs): `None` for `Pending` (ask again);
/// `Stopped(Failed)` is [`Storage::ServiceFailed`].
pub fn storage_of(report: StorageReport) -> Option<Storage> {
    Some(match report {
        StorageReport::Pending => return None,
        StorageReport::Mounted(Mounted::Healthy) => Storage::Healthy,
        StorageReport::Mounted(Mounted::Degraded) => Storage::Degraded,
        StorageReport::Mounted(Mounted::ReadOnly) => Storage::ReadOnly,
        StorageReport::NoPool(NoPoolClass::NoDevice) => Storage::NoDevice,
        StorageReport::NoPool(NoPoolClass::Blank) => Storage::Blank,
        StorageReport::NoPool(NoPoolClass::NoPartition) => Storage::NoPartition,
        StorageReport::NoPool(NoPoolClass::NoLabel) => Storage::NoLabel,
        StorageReport::NoPool(NoPoolClass::Unsupported) => Storage::Unsupported,
        StorageReport::Stopped(StopCause::Unreadable) => Storage::Unreadable,
        StorageReport::Stopped(StopCause::BadPartitionTable) => Storage::BadPartitionTable,
        StorageReport::Stopped(StopCause::Damaged) => Storage::Damaged,
        StorageReport::Stopped(StopCause::ActiveGuard) => Storage::ActiveGuard,
        StorageReport::Stopped(StopCause::AmbiguousGuard) => Storage::AmbiguousGuard,
        StorageReport::Stopped(StopCause::NoSafeRoot) => Storage::NoSafeRoot,
        StorageReport::Stopped(StopCause::Failed) => Storage::ServiceFailed,
    })
}

/// The storage after a bounded ask: the report's, or [`Storage::ServiceFailed`] when none
/// came (a timeout, a refusal, `Pending` to the end).
pub fn storage_after(asked: Option<Storage>) -> Storage {
    asked.unwrap_or(Storage::ServiceFailed)
}

/// Why the second stage did not start (`init`'s `system::second_stage`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SecondFailure {
    /// `/sys/etc/services.conf` could not be opened: no system on the pool.
    NoFile,
    /// It opened but could not be read, is not UTF-8 or does not load with the first stage.
    Unusable,
    /// Its children could not be supervised (no timer).
    CannotSupervise,
}

/// The second stage's outcome for [`Boot::second`]: a missing file is no system; anything
/// else that stops it is an unusable system configuration.
pub fn second_of(failure: SecondFailure) -> SecondStage {
    match failure {
        SecondFailure::NoFile => SecondStage::NoSystem,
        SecondFailure::Unusable | SecondFailure::CannotSupervise => SecondStage::BadSystemConfig,
    }
}

/// The index, among the second stage's direct children of `init` (`nodes`, in order), of the
/// account service: a node with `storage = own` that publishes [`ACCOUNTS`].
pub fn accounts_node(nodes: &[Node]) -> Option<usize> {
    nodes.iter().position(|n| {
        n.parent.as_deref() == Some(ROOT)
            && n.storage == Some(OwnStorage::Own)
            && n.publish.iter().any(|(_, p)| p == ACCOUNTS)
    })
}

/// Whether the account storage was given up: its supervisor gave up on the account service
/// (it exits while its storage cannot be read, and its restarts ran out). A service that
/// ended on its own policy, or is waiting for a restart, is not given up.
pub fn accounts_gave_up(state: ChildState) -> bool {
    state == ChildState::GaveUp
}

/// Where the decision stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Shift,
    Storage,
    Second,
    Running,
    Rescue,
}

/// What `init` does next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Next {
    /// Ask `dispd` for the Shift answer, then call [`Boot::shift`].
    AskShift,
    /// Start the held nodes and ask the storage report, then call [`Boot::storage`].
    StartStorage,
    /// Start the second stage, then call [`Boot::second`] with its outcome.
    StartSecond,
    /// The normal start goes on: nothing more to decide unless the second stage fails.
    Run,
    /// Start the rescue stage for `cause`. `teardown`: the normal start's services run and
    /// must be stopped first ([`Teardown`]).
    Rescue { cause: Cause, teardown: bool },
    /// The input came out of turn (after the decision, or twice): nothing to do.
    Stay,
}

/// `init`'s boot decision (see the module docs).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Boot {
    phase: Phase,
    shift: Shift,
    storage: Option<Storage>,
    cause: Option<Cause>,
}

impl Boot {
    /// A boot whose first stage publishes the startup-key node (`asks_key`) or not, and what
    /// to do first.
    pub fn new(asks_key: bool) -> (Boot, Next) {
        let mut boot = Boot {
            phase: Phase::Shift,
            shift: Shift::NotHeld,
            storage: None,
            cause: None,
        };
        if asks_key {
            (boot, Next::AskShift)
        } else {
            let next = boot.shift(Shift::NotHeld);
            (boot, next)
        }
    }

    /// The Shift answer ([`shift_of`]).
    pub fn shift(&mut self, shift: Shift) -> Next {
        if self.phase != Phase::Shift {
            return Next::Stay;
        }
        self.shift = shift;
        if shift == Shift::Held {
            return self.rescue(Cause::Asked, false);
        }
        self.phase = Phase::Storage;
        Next::StartStorage
    }

    /// The normal storage service's report ([`storage_of`], [`storage_after`]).
    pub fn storage(&mut self, storage: Storage) -> Next {
        if self.phase != Phase::Storage {
            return Next::Stay;
        }
        self.storage = Some(storage);
        match sumi_rescue::decide(self.shift, storage, SecondStage::Pending) {
            Startup::Normal => {
                self.phase = Phase::Second;
                Next::StartSecond
            }
            Startup::Rescue(cause) => self.rescue(cause, true),
        }
    }

    /// The second stage's outcome: [`SecondStage::Started`] at its start, or a failure at its
    /// start ([`second_of`]) or later ([`SecondStage::AccountsMissing`]).
    pub fn second(&mut self, second: SecondStage) -> Next {
        if !matches!(self.phase, Phase::Second | Phase::Running) {
            return Next::Stay;
        }
        let Some(storage) = self.storage else {
            return Next::Stay;
        };
        match sumi_rescue::decide(self.shift, storage, second) {
            Startup::Normal => {
                self.phase = Phase::Running;
                Next::Run
            }
            Startup::Rescue(cause) => self.rescue(cause, true),
        }
    }

    fn rescue(&mut self, cause: Cause, teardown: bool) -> Next {
        self.phase = Phase::Rescue;
        self.cause = Some(cause);
        Next::Rescue { cause, teardown }
    }

    /// The normal start's storage report, once there is one.
    pub fn normal_storage(&self) -> Option<Storage> {
        self.storage
    }

    /// The warning a normal start shows (owner ruling Q5): a read-only pool starts normally,
    /// read-only; a degraded one with a damage notice. `None` otherwise.
    pub fn warning(&self) -> Option<&'static str> {
        if self.phase == Phase::Rescue {
            return None;
        }
        match self.storage {
            Some(Storage::ReadOnly) => Some("the pool is read-only: nothing can be saved"),
            Some(Storage::Degraded) => Some("the pool is degraded: some data is damaged"),
            _ => None,
        }
    }

    /// The cause and access the console shows, once the rescue storage service reported
    /// `rescue` (`None` before the decision went to rescue). With Shift held and no normal
    /// report, [`sumi_rescue::decide`] with the rescue report, so a disk that cannot start
    /// normally keeps its own cause, and its access. After a fallback, the fallback's cause and
    /// the stricter access of the two reports ([`Access::stricter`]).
    pub fn rescue_report(&self, rescue: Storage) -> Option<(Cause, Access)> {
        let cause = self.cause?;
        Some(match self.storage {
            None => {
                let cause = match sumi_rescue::decide(self.shift, rescue, SecondStage::Pending) {
                    Startup::Rescue(c) => c,
                    Startup::Normal => cause,
                };
                (cause, Access::of(rescue))
            }
            Some(normal) => (cause, Access::of(normal).stricter(Access::of(rescue))),
        })
    }
}

/// How the probe of the raw disk ended (an open without `WRITE`, closed at once).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Probe {
    /// Admitted: the driver holds no writer, open or closing with requests in flight.
    Admitted,
    /// `BUSY`: a writer is still there (or the driver has every client slot in use).
    Busy,
    /// No device (`NOT_FOUND` or `UNAVAILABLE`): no driver, so no writer and nothing in flight.
    NoDevice,
    /// Any other refusal: the drain cannot be confirmed.
    Refused,
}

/// The probe's open of the raw disk refused with `status`.
pub fn probe_of(status: Status) -> Probe {
    if status == BUSY {
        Probe::Busy
    } else if status == NOT_FOUND || status == UNAVAILABLE {
        Probe::NoDevice
    } else {
        Probe::Refused
    }
}

/// Why the teardown ends on the "restart holding Shift" screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unsafe {
    /// The storage service did not exit within its `stop_wait` and was killed.
    Killed,
    /// The driver did not confirm the drain within [`DRAIN_WAIT_NS`].
    NotDrained,
    /// The probe was refused.
    Refused,
}

impl Unsafe {
    /// A few words for the log line.
    pub fn word(self) -> &'static str {
        match self {
            Unsafe::Killed => "the storage service did not stop in time",
            Unsafe::NotDrained => "the disk driver did not confirm the disk is free",
            Unsafe::Refused => "the disk could not be checked",
        }
    }
}

/// What the teardown does next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// Probe the raw disk at this time, then call [`Teardown::probed`].
    Probe(u64),
    /// Exclusivity is confirmed: start the rescue stage in place.
    InPlace,
    /// Exclusivity is uncertain: show the "restart holding Shift" screen, start nothing more.
    Screen(Unsafe),
}

/// The teardown after a late failure (owner ruling Q6; see the module docs).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Teardown {
    deadline: u64,
}

impl Teardown {
    /// The normal services were stopped at `now`: the storage service exited within its
    /// `stop_wait` (`storage_exited`; one that was not running had exited already) or was
    /// killed. A killed one goes to the screen: its connections may still be draining.
    pub fn stopped(storage_exited: bool, now: u64) -> (Teardown, Step) {
        let t = Teardown {
            deadline: now.saturating_add(DRAIN_WAIT_NS),
        };
        if storage_exited {
            (t, Step::Probe(now))
        } else {
            (t, Step::Screen(Unsafe::Killed))
        }
    }

    /// The probe at `now` came to `probe`.
    pub fn probed(&self, probe: Probe, now: u64) -> Step {
        match probe {
            Probe::Admitted | Probe::NoDevice => Step::InPlace,
            Probe::Refused => Step::Screen(Unsafe::Refused),
            Probe::Busy => {
                let at = now.saturating_add(DRAIN_AGAIN_NS);
                if at >= self.deadline {
                    Step::Screen(Unsafe::NotDrained)
                } else {
                    Step::Probe(at)
                }
            }
        }
    }
}

/// Whether the storage service exited within its `stop_wait`: it is not among the children a
/// stop killed (`killed`, their names).
pub fn storage_exited<'a>(killed: impl IntoIterator<Item = &'a str>) -> bool {
    !killed
        .into_iter()
        .any(|name| name == sumi_config::DISK_HOLDER)
}

#[cfg(test)]
mod tests;
