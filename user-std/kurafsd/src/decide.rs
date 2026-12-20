//! Decisions of the service with no system call in them, host-tested: how a start that did not
//! open a pool on `/dev/blk0` ends (rulings R73 and R96; 6J-4a): what it reports
//! ([`classify`]: the no-pool state, or the stopped state with its cause), whether it tries
//! again ([`next_step`]) and whether the open refused at a purge guard ([`opened`]); what the
//! `SYNC`s of a drain are answered ([`sync_status`]); how it starts ([`start_args`]: normally
//! with the test arguments, [`test_args`], or in rescue mode).

use sumi_kurafs::gpt::GptError;
use sumi_kurafs::{Error, InstallRecord, OpenError};
use sumi_proto::storage::{NoPoolClass, StopCause, StorageReport};
use sumi_proto::{IO, NOT_FOUND, OK, Status};

/// Why the pool on `/dev/blk0` did not open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoPool {
    /// `/dev/blk0` did not open within the wait: the last status seen.
    Device(Status),
    /// The disk opened, but its geometry or memory object did not.
    Disk,
    /// The partition table did not read.
    Gpt(GptError),
    /// A partition table without a Kura partition.
    NoPartition,
    /// The Kura partition's range does not fit the disk.
    Partition,
    /// The pool on the Kura partition did not open (not at a purge guard: [`NoPool::Guard`]).
    Open(OpenError),
    /// The pool's open refused at one of its two purge guard blocks, a guard that is not clear
    /// ([`opened`]), after the guard replay came to [`Replay`].
    Guard(Replay),
    /// The guard replay refused, though the pool's guards read clear to a read-only open.
    Replay(Error),
    /// The pool's installation record, read before anything was written ([`before_open`]),
    /// names no default system (KuraFS 6L-2b; owner ruling 2026-12-19: such a pool is not
    /// served and must be recreated).
    NoSystem,
}

/// What the start's purge guard replay (`purge::resume`, only on a read-write start: the
/// authorized maintenance owner's resume) came to before the pool's open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Replay {
    /// It did not run: a read-only mount resumes nothing.
    NotRun,
    /// It ran to its end: it finished an interrupted purge, or found none to finish.
    Ran,
    /// It refused.
    Refused(Error),
}

/// How many times a start opens the pool before a transient failure ([`transient`]) counts
/// as definite: the supervisor's default restarts (`sumi_config::DEFAULT_MAX_RESTARTS`), so
/// the bound is what `exit 5` and `restart = always` gave before 6J-4a, now in one process.
pub const OPEN_TRIES: u32 = 5;
/// The wait after the first failed try; it doubles after each (the supervisor's default
/// backoff starts at 100 ms): 100, 200, 400 and 800 ms, besides each try's own wait for
/// `/dev/blk0`.
pub const RETRY_FIRST_NS: u64 = 100_000_000;

/// What a start that did not open a pool does next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// Waits this many nanoseconds, then opens again from the start (the device's open first).
    Retry(u64),
    /// Stays up without a pool and reports this (`NoPool` or `Stopped`).
    Give(StorageReport),
    /// Opens again from the start, read-only, once: the pool is sound but refuses writable
    /// admission (`OpenError::ReadOnly`, KuraFS Stage 6 quarantine), so it is served
    /// `Mounted(ReadOnly)` rather than reported damaged (owner's choice, 2026-12-20).
    ReadOnly,
}

/// What a start that did not open a pool reports (6J-4a; the classes line up with
/// `sumi-rescue`'s `Storage`). No Kura disk (R73, R96) is the no-pool state: no
/// `/dev/blk0` at all (`NOT_FOUND` after the wait), a blank disk (no partition table), no
/// Kura partition, no pool label on it, or a pool of another version (one from before the
/// installation record, 6L-1, included). Anything else may hide
/// a pool that is there, so it is the stopped state with its cause: a device that does not
/// open or read (`Unreadable`; after the bounded retries, [`next_step`]), a damaged table or a
/// partition that does not fit (`BadPartitionTable`), a damaged pool (`Damaged`), no root
/// that reads (`NoSafeRoot`), the purge guards ([`guard_cause`]), and a record that names no
/// default system (`NoDefaultSystem`, KuraFS 6L-2b: the pool may be intact, but it is not
/// served).
pub fn classify(why: NoPool) -> StorageReport {
    use StorageReport::{NoPool as Absent, Stopped};
    match why {
        NoPool::Device(s) if s == NOT_FOUND => Absent(NoPoolClass::NoDevice),
        NoPool::Device(_)
        | NoPool::Disk
        | NoPool::Gpt(GptError::Disk(_))
        | NoPool::Open(OpenError::Disk(_)) => Stopped(StopCause::Unreadable),
        NoPool::Gpt(GptError::NoGpt) => Absent(NoPoolClass::Blank),
        NoPool::Gpt(GptError::Damaged) | NoPool::Partition => Stopped(StopCause::BadPartitionTable),
        NoPool::NoPartition => Absent(NoPoolClass::NoPartition),
        NoPool::Open(OpenError::NotKura) => Absent(NoPoolClass::NoLabel),
        // A pool from before the installation record (6L-1) is another version: served as
        // no pool and never written; owner ruling Q10 has the owner recreate it.
        NoPool::Open(OpenError::Unsupported | OpenError::PredatesInstallRecord) => {
            Absent(NoPoolClass::Unsupported)
        }
        NoPool::Open(OpenError::Damaged(_)) => Stopped(StopCause::Damaged),
        // `Ineligible` comes only from a writable open (`open_at`) of an older kept root: one
        // below the provisioning boundary, one that does not hold the record's default system
        // (6L-2), or, since KuraFS 6M-3a, any root but the newest of a fresh installation;
        // a start makes none of them. Were it given, no root this start may write is safe.
        NoPool::Open(OpenError::NoSuchRoot | OpenError::Ineligible) => {
            Stopped(StopCause::NoSafeRoot)
        }
        // Only a read-write open gives it, and [`next_step`] opens read-only instead; a
        // read-only open never gives it. Were it classified anyway, the service failed.
        NoPool::Open(OpenError::ReadOnly) => Stopped(StopCause::Failed),
        NoPool::Guard(replay) => Stopped(guard_cause(replay)),
        NoPool::Replay(Error::Disk(_)) => Stopped(StopCause::Unreadable),
        NoPool::Replay(_) => Stopped(StopCause::AmbiguousGuard),
        NoPool::NoSystem => Stopped(StopCause::NoDefaultSystem),
    }
}

/// Whether a start stops at the installation record it reads before anything is written
/// (KuraFS 6L-2b, `sumi_kurafs::read_install_record`; owner ruling 2026-12-19): a record that
/// names no default system is [`NoPool::NoSystem`], so the pool is never written (no purge
/// guard replay, no record repair, no open) and serves nothing. A record that does not read
/// is no answer: the open that follows reads it again and refuses for its own reason (a pool
/// from before the record is `PredatesInstallRecord`, two damaged copies `Damaged`, no pool
/// `NotKura`, a disk error `Disk`).
pub fn before_open(record: Result<InstallRecord, OpenError>) -> Option<NoPool> {
    match record {
        Ok(r) if r.default_system.is_none() => Some(NoPool::NoSystem),
        _ => None,
    }
}

/// The cause of a guard that held the open (recovery spec, "Admission before root
/// selection"): a guard the replay did not finish because it did not run (a read-only mount)
/// or could not read is active; a guard still there after a replay that ran, or one whose
/// replay refused its evidence (guards that disagree or do not parse, a ledger that does not
/// match), is ambiguous.
fn guard_cause(replay: Replay) -> StopCause {
    match replay {
        Replay::NotRun | Replay::Refused(Error::Disk(_)) => StopCause::ActiveGuard,
        Replay::Ran | Replay::Refused(_) => StopCause::AmbiguousGuard,
    }
}

/// Whether `why` may pass by itself, so the start tries again (6J-4a; before, its exit 5 and
/// restart did): `/dev/blk0` there but not opened (`BUSY`, `UNAVAILABLE`, refused), a disk
/// that did not open or read (a lost device included: the next try's open then waits for it),
/// and a guard replay that could not read. Nothing definite is retried: no device after the
/// wait, a blank disk, a damaged table or pool, no safe root, a guard whose evidence is bad.
pub fn transient(why: NoPool) -> bool {
    match why {
        NoPool::Device(s) => s != NOT_FOUND,
        NoPool::Disk
        | NoPool::Gpt(GptError::Disk(_))
        | NoPool::Open(OpenError::Disk(_))
        | NoPool::Guard(Replay::Refused(Error::Disk(_)))
        | NoPool::Replay(Error::Disk(_)) => true,
        _ => false,
    }
}

/// What the start does after its `tries`-th failed open (from 1), which failed with `why`:
/// opens read-only ([`Step::ReadOnly`]) a pool that refuses only writable admission; tries
/// again after [`RETRY_FIRST_NS`], doubled after each try, while `why` is [`transient`] and
/// fewer than [`OPEN_TRIES`] were made; else stays up and reports [`classify`]'s answer.
pub fn next_step(why: NoPool, tries: u32) -> Step {
    if why == NoPool::Open(OpenError::ReadOnly) {
        Step::ReadOnly
    } else if transient(why) && tries < OPEN_TRIES {
        Step::Retry(RETRY_FIRST_NS << tries.saturating_sub(1))
    } else {
        Step::Give(classify(why))
    }
}

/// The [`NoPool`] of a pool's open that failed with `e` after the guard replay came to
/// `replay`, on a pool whose purge guards are the blocks `guards`
/// (`format::history::fence_blocks`): a damaged block at a guard is the guard
/// ([`NoPool::Guard`]: the open refuses any guard that is not clear), anything else the open's
/// own error.
pub fn opened(e: OpenError, guards: [u64; 2], replay: Replay) -> NoPool {
    match e {
        OpenError::Damaged(d) if guards.contains(&d.addr) => NoPool::Guard(replay),
        e => NoPool::Open(e),
    }
}

/// What every `SYNC` drained is answered: `commit`, the result of the drain's commit (`Ok`
/// when none was needed), unless the pool has failed (before the commit, or in it), when
/// what was written may be lost: `IO`.
pub fn sync_status(commit: Result<(), Status>, pool_failed: bool) -> Status {
    match commit {
        _ if pool_failed => IO,
        Ok(()) => OK,
        Err(s) => s,
    }
}

/// A second in nanoseconds.
const SECOND_NS: u64 = 1_000_000_000;

/// The test arguments, each given at most once, in any order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TestArgs {
    /// `exit_after_commit N` (ruling R62; the `kura` boot): exit 0 right after its N-th
    /// client sync commit (N at least 1). Exclude background recovery.
    pub exit_after_commit: Option<u64>,
    /// `commit_interval_s N` (shutdown Task 7; the shutdown boots): commit changes N seconds
    /// old instead of 5 (N at least 1), here in nanoseconds.
    pub commit_interval_ns: Option<u64>,
    /// `mount_read_only` (6I-10; the guest evidence of row I07), a word alone: open the pool
    /// `ReadOnly` and keep its health findings in memory only.
    pub mount_read_only: bool,
}

/// The argument that starts rescue mode (6J-4b; `rescue.rs`): a word alone.
pub const RESCUE_ARG: &str = "rescue";

/// How `kurafsd` starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Start {
    /// The normal start, with its test arguments.
    Normal(TestArgs),
    /// Rescue mode (6J-4b): the pool read-only, nothing replayed or written, a read-only view
    /// and the rescue status. `init` starts it with `args = rescue` in a service entry of its
    /// own (6J-5); no test argument goes with it.
    Rescue,
}

/// How `kurafsd` starts from its arguments: [`RESCUE_ARG`] alone is rescue mode; anything
/// else is the normal start's [`test_args`]. `rescue` with any other word, in any place, is
/// refused (it then logs that and exits with 2): a rescue start never takes a test argument,
/// and a test argument never turns into a rescue start.
pub fn start_args(args: &[String]) -> Result<Start, String> {
    if args.iter().any(|a| a == RESCUE_ARG) {
        return match args {
            [_] => Ok(Start::Rescue),
            _ => Err(format!("{RESCUE_ARG} takes no other argument: {args:?}")),
        };
    }
    test_args(args).map(Start::Normal)
}

/// The normal start's arguments: the test arguments, or why they are refused (it then logs
/// that and exits with 2).
pub fn test_args(args: &[String]) -> Result<TestArgs, String> {
    let mut out = TestArgs::default();
    let mut words = args.iter();
    while let Some(key) = words.next() {
        if key == "mount_read_only" {
            if std::mem::replace(&mut out.mount_read_only, true) {
                return Err(format!("{key} given twice"));
            }
            continue;
        }
        let Some(n) = words.next() else {
            return Err(format!("unknown arguments {args:?}"));
        };
        let count = n.parse::<u64>().ok().filter(|&n| n > 0);
        let (slot, value) = match key.as_str() {
            "exit_after_commit" => (
                &mut out.exit_after_commit,
                count.ok_or_else(|| format!("exit_after_commit {n}: not a count"))?,
            ),
            "commit_interval_s" => (
                &mut out.commit_interval_ns,
                count
                    .and_then(|s| s.checked_mul(SECOND_NS))
                    .ok_or_else(|| format!("commit_interval_s {n}: not a count of seconds"))?,
            ),
            _ => return Err(format!("unknown arguments {args:?}")),
        };
        if slot.replace(value).is_some() {
            return Err(format!("{key} given twice"));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests;
