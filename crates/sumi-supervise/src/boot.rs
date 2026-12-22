//! `init`'s boot decision (KuraFS 6J-5; recovery contract "Entry and trust", "Storage report";
//! owner rulings 2026-12-19 Q4, Q5 and Q6): whether the system starts normally or goes to the
//! rescue stage, and how a late failure tears the normal start down. Host-tested here, with
//! the time passed in; `init` does the asking, starting and stopping.
//!
//! The order, with a rescue stage (`sumi_config::rescue_stage`):
//!
//! 1. The first stage's nodes the rescue stage does not replace start (`devd`, `clockd`,
//!    `dispd`, the log screen). The replaced ones (`kurafsd`) are held back on ordinary
//!    images and excluded entirely on explicit recovery images.
//! 2. [`Decision::start`]: an explicit recovery image selects rescue immediately.
//!    Otherwise ask `dispd` whether Shift was held (`STARTUP_KEY`), when the first
//!    stage publishes the startup-key node; else Shift is not held. The answer comes when
//!    `dispd`'s latch decides: 1.5 s after the keyboard attached, or 3 s after `dispd` started
//!    with no keyboard (Q4), later if its devices open slowly ([`SHIFT_WAIT_NS`] bounds the
//!    wait; no answer counts as not held, as no keyboard does). A `dispd` that is not running
//!    (it crashed, or its start failed) ends the ask at once ([`Asking::after`]'s `alive`):
//!    not held, without the 40 s.
//! 3. [`Decision::shift`]: Held goes to rescue at once, before the normal `kurafsd` ever opens
//!    the disk for writing (nothing to tear down). Otherwise the held nodes start and `init`
//!    reads the storage report (`STARTUP_STATE`, [`Asking::renewing`]): [`STORAGE_WAIT_NS`]
//!    for the first answer; each `Pending` (`kurafsd` serves the storage node while it opens
//!    the pool, resumes a guarded purge and makes the homes) renews the wait by
//!    [`PENDING_RENEW_NS`], for as long as `kurafsd` keeps answering and stays alive; no
//!    answer in time, a refusal or a `kurafsd` that is gone (crashed: its restart waits for
//!    `init`'s loop) is `ServiceFailed`.
//! 4. [`Decision::storage`]: `sumi_rescue::decide` with the report. A report that cannot
//!    support a normal start falls back to rescue (Q5: no pool, a stopped pool, a failed
//!    service); the normal `kurafsd` runs, so the fallback tears it down. Degraded and
//!    read-only start normally, with [`Decision::warning`].
//! 5. [`Decision::second`]: the second stage's outcome, at its start (no system, a bad
//!    configuration, a storage service that failed to serve it: [`Decision::second_failed`],
//!    [`open_failure`], [`read_failure`]) and while it runs (account storage given up:
//!    [`accounts_gave_up`]). A failure falls back to rescue with a teardown. A first stage
//!    that publishes no `/sys` has no second stage: [`Decision::without_second`].
//! 6. [`Decision::rescue_report`]: once the rescue `kurafsd` reports, the cause and access the
//!    console shows. On a requested start, `decide` with the rescue report (a disk that cannot
//!    start normally keeps its own cause); after a fallback the fallback's cause, and the
//!    stricter access of the two reports ([`Access::stricter`]).
//!
//! Teardown (Q6, [`Teardown`]): the normal services are stopped in order (the desktop group,
//! the second stage, then the held nodes, each last started first). If the storage service
//! exited within its `stop_wait` and the block driver confirms it drained
//! (`CheckIdle` on a fresh reader, or no disk node at all, `NOT_FOUND`), the
//! rescue stage starts in place. `BUSY` and `UNAVAILABLE` (the driver restarting) are probed
//! again until [`DRAIN_WAIT_NS`]. Otherwise `init` shows the "restart holding Shift" state
//! ([`NotInPlace`]) and starts nothing more.

use sumi_abi::Error;
use sumi_config::boot::Entry;
use sumi_config::{Node, ROOT, Storage as OwnStorage};
use sumi_proto::screen::startup::StartupShift;
use sumi_proto::storage::{Mounted, NoPoolClass, StopCause, StorageReport};
use sumi_proto::{BUSY, IO, NOT_FOUND, OK, Status, UNAVAILABLE, from_error};
pub use sumi_rescue::{Access, Cause, SecondStage, Shift, Startup, Storage};

use crate::{ChildState, NS_PER_MS, NS_PER_S};

/// How long `init` waits for `dispd`'s Shift answer, from its first ask: `dispd`'s worst
/// start (5 s to claim the screen, then three device opens of 10 s each) and its 3 s keyboard
/// wait and 1.5 s window, with margin. Only a `dispd` that never answers costs this much.
pub const SHIFT_WAIT_NS: u64 = 40 * NS_PER_S;
/// How long `init` waits for the first answer to the storage report, from its first ask:
/// `kurafsd` serves the storage node before it opens the pool, so this covers its start alone
/// (as long as the second stage's wait).
pub const STORAGE_WAIT_NS: u64 = 30 * NS_PER_S;
/// How long each `Pending` storage report keeps the wait alive ([`Asking::renewing`]):
/// `kurafsd`'s early thread answers `Pending` at once while the main thread opens the pool, so
/// a `kurafsd` that is alive but gives no answer for this long is given up. `Pending` shows
/// only that the early thread is alive, not that the start is moving: a main thread stuck for
/// ever (a disk read that never completes, a loop) holds the boot for ever, with the splash
/// up. No total bound all the same: a long guarded purge resume on a slow machine must finish,
/// or every boot would stop it at the same point. Rebooting with Shift held still reaches
/// rescue: the Shift ask comes before the storage ask, and Held never starts the normal
/// `kurafsd`.
pub const PENDING_RENEW_NS: u64 = 30 * NS_PER_S;
/// How often an ask that got no answer yet is tried again.
pub const ASK_AGAIN_NS: u64 = 50 * NS_PER_MS;
/// How long the block driver has to confirm it drained the stopped storage service.
pub const DRAIN_WAIT_NS: u64 = 2 * NS_PER_S;
/// How often the drain is probed again.
pub const DRAIN_AGAIN_NS: u64 = 50 * NS_PER_MS;
/// Where the account service publishes (`accountd`, consoles spec §16.2).
pub const ACCOUNTS: &str = sumi_config::ACCOUNTS_NODE;

/// What one ask came to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Try<T> {
    /// An answer.
    Answer(T),
    /// The server answered "not yet" (`Pending`): it is alive and working. Asked again; a
    /// renewing ask ([`Asking::renewing`]) also moves its deadline.
    Pending,
    /// Nothing yet: the node is not bound, or its server is (re)starting or busy. Asked again
    /// until the deadline.
    NotYet,
    /// A refusal that asking again will not change (a status other than not bound or gone, a
    /// malformed answer, a try that ran into the deadline): the ask ends now.
    Refused,
}

/// Why an ask ended without an answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GaveUp {
    /// The deadline passed.
    Deadline,
    /// The server refused, or answered something that does not decode.
    Refused,
    /// The server is not running (it crashed, or its start failed): nothing will answer.
    Gone,
}

impl GaveUp {
    /// A few words for the log line.
    pub fn word(self) -> &'static str {
        match self {
            GaveUp::Deadline => "no answer in time",
            GaveUp::Refused => "refused",
            GaveUp::Gone => "the service is not running",
        }
    }
}

/// What to do after an ask ([`Asking::after`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Asked<T> {
    Got(T),
    /// Ask again at this time.
    Again(u64),
    /// No answer, and why.
    GaveUp(GaveUp),
}

/// A bounded ask: tried until a deadline, every [`ASK_AGAIN_NS`], while its server is alive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Asking {
    deadline: u64,
    /// How far each `Pending` pushes the deadline (a renewing ask), if at all.
    renew: Option<u64>,
    /// Whether a `Pending` came.
    pending: bool,
}

impl Asking {
    /// An ask first made at `now`, answered within `wait`.
    pub fn new(now: u64, wait: u64) -> Asking {
        Asking {
            deadline: now.saturating_add(wait),
            renew: None,
            pending: false,
        }
    }

    /// An ask first made at `now` whose first answer comes within `wait`, and where each
    /// `Pending` keeps it going for `renew` more from when it came (the storage report).
    pub fn renewing(now: u64, wait: u64, renew: u64) -> Asking {
        Asking {
            renew: Some(renew),
            ..Asking::new(now, wait)
        }
    }

    /// The deadline each try's own waits end at.
    pub fn deadline(&self) -> u64 {
        self.deadline
    }

    /// Whether a `Pending` came (the server is working on it).
    pub fn pending(&self) -> bool {
        self.pending
    }

    /// A try that ended at `now` with `got`, its server `alive` then (still running: a
    /// server that is gone will not answer, so the ask ends at once rather than at the
    /// deadline). An answer is taken whatever `alive` says.
    pub fn after<T>(&mut self, now: u64, got: Try<T>, alive: bool) -> Asked<T> {
        match got {
            Try::Answer(t) => return Asked::Got(t),
            Try::Refused => return Asked::GaveUp(GaveUp::Refused),
            _ if !alive => return Asked::GaveUp(GaveUp::Gone),
            Try::Pending => {
                self.pending = true;
                if let Some(renew) = self.renew {
                    self.deadline = self.deadline.max(now.saturating_add(renew));
                }
            }
            Try::NotYet => {}
        }
        let at = now.saturating_add(ASK_AGAIN_NS);
        if at >= self.deadline {
            Asked::GaveUp(GaveUp::Deadline)
        } else {
            Asked::Again(at)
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
/// reply) is, for [`Asking::after`]. `decoded` is `None` for a reply that does not decode, and
/// `Some(None)` for an answer that says "not yet" (`Pending`).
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
        Some(None) => Try::Pending,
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
        StorageReport::Stopped(StopCause::NoDefaultSystem) => Storage::NoDefaultSystem,
    })
}

/// The storage after a bounded ask: the report's, or [`Storage::ServiceFailed`] when none
/// came (a timeout, a refusal, a `kurafsd` that is gone, `Pending` that stopped coming).
pub fn storage_after(asked: Option<Storage>) -> Storage {
    asked.unwrap_or(Storage::ServiceFailed)
}

/// Why the second stage did not start (`init`'s `system::second_stage`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SecondFailure {
    /// `/sys/etc/services.conf` is not there (`NOT_FOUND`), or `/sys` is not served while the
    /// storage service runs (`UNAVAILABLE`: a pool that serves no system, KuraFS 6L-2b: the
    /// system its record selects is missing or unusable; a record with no default never gets
    /// here, its pool reports `Stopped(NoDefaultSystem)`): no system on the pool.
    NoFile,
    /// The storage service did not serve it (`UNAVAILABLE`, `IO`, `TIMED_OUT`, `PEER_CLOSED`
    /// at its open or read): the storage service failed after its report.
    StorageFailed,
    /// It could not be opened for another reason (`ACCESS_DENIED`, ...), or opened but could
    /// not be read whole (too large), is not UTF-8 or does not load with the first stage.
    Unusable,
    /// Its children could not be supervised (no timer).
    CannotSupervise,
}

/// Whether `status` says the storage service failed to serve a file, rather than that the
/// file is missing or unusable.
fn storage_failed(status: Status) -> bool {
    status == UNAVAILABLE
        || status == IO
        || status == from_error(Error::TimedOut)
        || status == from_error(Error::PeerClosed)
}

/// Why `/sys/etc/services.conf` could not be opened, its last try's `status`, with whether the
/// storage service was still running then (`storage_alive`, `Children::alive`): `NOT_FOUND` is
/// no system. `UNAVAILABLE` from a running storage service is no system too (6J-5b): a pool
/// that serves no system (since 6L-2b: a selected system that is missing or unusable; a
/// record with no default is stopped at the report instead), whose `/sys` publish `kurafsd`
/// refused at the end of its start, so
/// the mount is dead while `kurafsd` serves the rest. From a storage service that is gone, and
/// for the other statuses of one that does not serve, it is a failed one; anything else (such
/// as `ACCESS_DENIED`) is an unusable system configuration.
pub fn open_failure(status: Status, storage_alive: bool) -> SecondFailure {
    if status == NOT_FOUND || (status == UNAVAILABLE && storage_alive) {
        SecondFailure::NoFile
    } else if storage_failed(status) {
        SecondFailure::StorageFailed
    } else {
        SecondFailure::Unusable
    }
}

/// Why `/sys/etc/services.conf`, opened, could not be read whole (`status`): a storage service
/// that does not serve is a failed one; anything else (too large) is unusable.
pub fn read_failure(status: Status) -> SecondFailure {
    if storage_failed(status) {
        SecondFailure::StorageFailed
    } else {
        SecondFailure::Unusable
    }
}

/// The second stage's outcome for [`Decision::second`]: a missing file is no system; a
/// configuration that cannot be used or supervised is a bad one. A storage service that failed
/// to serve it is no second-stage outcome: `Err(Cause::ServiceFailed)`
/// ([`Decision::second_failed`]).
pub fn second_of(failure: SecondFailure) -> Result<SecondStage, Cause> {
    match failure {
        SecondFailure::NoFile => Ok(SecondStage::NoSystem),
        SecondFailure::Unusable | SecondFailure::CannotSupervise => {
            Ok(SecondStage::BadSystemConfig)
        }
        SecondFailure::StorageFailed => Err(Cause::ServiceFailed),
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
    /// Ask `dispd` for the Shift answer, then call [`Decision::shift`].
    AskShift,
    /// Start the held nodes and ask the storage report, then call [`Decision::storage`].
    StartStorage,
    /// Start the second stage, then call [`Decision::second`] with its outcome
    /// ([`Decision::second_failed`] for a failure, [`Decision::without_second`] for none).
    StartSecond,
    /// The normal start goes on: nothing more to decide unless the second stage fails.
    Run,
    /// Start the rescue stage for `cause`. `teardown`: the normal start's services run and
    /// must be stopped first ([`Teardown`]).
    Rescue { cause: Cause, teardown: bool },
    /// The input came out of turn (after the decision, or twice): nothing to do. `init`
    /// logs it (a bug in its wiring) and goes on as decided.
    Stay,
}

/// `init`'s boot decision (see the module docs).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Decision {
    phase: Phase,
    shift: Shift,
    storage: Option<Storage>,
    /// False for explicit recovery and after [`Decision::without_second`].
    second: bool,
    cause: Option<Cause>,
}

impl Decision {
    /// A boot whose first stage publishes the startup-key node (`asks_key`) or not, and what
    /// to do first.
    pub fn new(asks_key: bool) -> (Decision, Next) {
        Self::start(Entry::Ordinary, asks_key)
    }

    /// Decide before consulting any service. An explicit recovery image has no
    /// ordinary writer to start or tear down. Do not invent a keyboard answer:
    /// the request stands even on a machine without a startup-key node.
    pub fn start(entry: Entry, asks_key: bool) -> (Decision, Next) {
        let mut boot = Decision {
            phase: Phase::Shift,
            shift: Shift::NotHeld,
            storage: None,
            second: entry == Entry::Ordinary,
            cause: None,
        };
        if entry == Entry::ExplicitRecovery {
            let next = boot.rescue(Cause::Asked, false);
            (boot, next)
        } else if asks_key {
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
        if !matches!(self.phase, Phase::Second | Phase::Running) || !self.second {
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

    /// The second stage did not start, for `failure` ([`second_of`]): rescue with a teardown,
    /// as a bad or missing system, or as a failed storage service when it did not serve the
    /// file.
    pub fn second_failed(&mut self, failure: SecondFailure) -> Next {
        match second_of(failure) {
            Ok(second) => self.second(second),
            Err(cause) if self.phase == Phase::Second => self.rescue(cause, true),
            Err(_) => Next::Stay,
        }
    }

    /// The first stage publishes no `/sys`: there is no second stage, so the normal start
    /// goes on with the first stage alone, and no later second-stage failure is judged.
    pub fn without_second(&mut self) -> Next {
        if self.phase != Phase::Second {
            return Next::Stay;
        }
        self.second = false;
        self.phase = Phase::Running;
        Next::Run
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

    /// Whether the decision can have a second stage to watch. Explicit
    /// recovery never has one; ordinary boots can report [`Decision::without_second`].
    pub fn has_second(&self) -> bool {
        self.second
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
    /// `rescue` (`None` before the decision went to rescue). On request with no normal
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

/// How the read-only open and idle query on the raw disk ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Probe {
    /// The driver confirmed that only init's idle reader remains.
    Admitted,
    /// `BUSY` (the driver still holds another client or outstanding work) or
    /// `UNAVAILABLE` (the driver is restarting): probed again until the deadline.
    Busy,
    /// No device (`NOT_FOUND`): no disk node, so no driver, no writer and nothing in flight.
    NoDevice,
    /// Any other refusal: the drain cannot be confirmed.
    Refused,
}

impl Probe {
    /// A few words for the log line.
    pub fn word(self) -> &'static str {
        match self {
            Probe::Admitted => "drained",
            Probe::Busy => "busy",
            Probe::NoDevice => "no device",
            Probe::Refused => "refused",
        }
    }
}

/// The probe's open of the raw disk refused with `status`.
pub fn probe_of(status: Status) -> Probe {
    if status == BUSY || status == UNAVAILABLE {
        Probe::Busy
    } else if status == NOT_FOUND {
        Probe::NoDevice
    } else {
        Probe::Refused
    }
}

/// Interpret the bare reply on an already-open reader. The call layer
/// checks the transaction id and rejects handles. Only a missing node
/// at open can mean no disk. A driver refusal cannot establish absence.
pub fn idle_reply(reply: &[u8]) -> Probe {
    use sumi_proto::header::{HEADER_LEN, Header};
    let Ok(h) = Header::decode(reply) else {
        return Probe::Refused;
    };
    if reply.len() != HEADER_LEN
        || h.txid == 0
        || h.flags != 0
        || h.ordinal != sumi_proto::block::CHECK_IDLE
    {
        return Probe::Refused;
    }
    match h.status {
        OK => Probe::Admitted,
        BUSY | UNAVAILABLE => Probe::Busy,
        _ => Probe::Refused,
    }
}

/// Why the teardown ends on the "restart holding Shift" screen, not in place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotInPlace {
    /// The storage service did not exit within its `stop_wait` and was killed.
    Killed,
    /// The driver did not confirm the drain within [`DRAIN_WAIT_NS`].
    NotDrained,
    /// The probe was refused.
    Refused,
}

impl NotInPlace {
    /// A few words for the log line.
    pub fn word(self) -> &'static str {
        match self {
            NotInPlace::Killed => "the storage service did not stop in time",
            NotInPlace::NotDrained => "the disk driver did not confirm the disk is free",
            NotInPlace::Refused => "the disk could not be checked",
        }
    }
}

/// What the teardown does next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// Probe the raw disk at this time, then call [`Teardown::probed`].
    Probe(u64),
    /// Exclusivity is confirmed by this probe ([`Probe::Admitted`] or [`Probe::NoDevice`]):
    /// start the rescue stage in place.
    InPlace(Probe),
    /// Exclusivity is uncertain: show the "restart holding Shift" screen, start nothing more.
    Screen(NotInPlace),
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
            (t, Step::Screen(NotInPlace::Killed))
        }
    }

    /// The open and driver response share one deadline, including retries.
    pub fn deadline(&self) -> u64 {
        self.deadline
    }

    /// A delayed reply cannot renew the time allowed for teardown.
    pub fn probed(&self, probe: Probe, now: u64) -> Step {
        if now >= self.deadline {
            return Step::Screen(NotInPlace::NotDrained);
        }
        match probe {
            Probe::Admitted | Probe::NoDevice => Step::InPlace(probe),
            Probe::Refused => Step::Screen(NotInPlace::Refused),
            Probe::Busy => {
                let at = now.saturating_add(DRAIN_AGAIN_NS);
                if at >= self.deadline {
                    Step::Screen(NotInPlace::NotDrained)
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
