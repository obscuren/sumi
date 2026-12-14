//! The decisions of the service with no system call in them, host-tested: whether a pool that
//! did not open on `/dev/blk0` sends `kurafsd` to the RAM pool ([`falls_back`], ruling R73),
//! what the `SYNC`s of a drain are answered ([`sync_status`]), and its test arguments
//! ([`test_args`]).

use sumi_kurafs::OpenError;
use sumi_kurafs::gpt::GptError;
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
    /// The pool on the Kura partition did not open.
    Open(OpenError),
}

/// Whether `why` means there is no Kura disk to serve, so a pool in RAM is served instead
/// (ruling R73): no `/dev/blk0` at all (`NOT_FOUND` after the wait), a blank disk (no
/// partition table), no Kura partition, no Kura pool on it, or one of another version. Anything
/// else may hide a pool that is there (a busy driver, a refused open, a damaged table whose
/// pool is whole, a disk error): `kurafsd` stops, and its restart tries again.
pub fn falls_back(why: NoPool) -> bool {
    matches!(
        why,
        NoPool::Device(s) if s == NOT_FOUND
    ) || matches!(
        why,
        NoPool::Gpt(GptError::NoGpt)
            | NoPool::NoPartition
            | NoPool::Open(OpenError::NotKura | OpenError::Unsupported)
    )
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
    /// `exit_after_commit N` (ruling R62; the `kura` boot): exit 0 right after its own N-th
    /// commit (N at least 1).
    pub exit_after_commit: Option<u64>,
    /// `commit_interval_s N` (shutdown Task 7; the shutdown boots): commit changes N seconds
    /// old instead of 5 (N at least 1), here in nanoseconds.
    pub commit_interval_ns: Option<u64>,
}

/// `kurafsd`'s arguments: the test arguments, or why they are refused (it then logs that and
/// exits with 2).
pub fn test_args(args: &[String]) -> Result<TestArgs, String> {
    let mut out = TestArgs::default();
    for pair in args.chunks(2) {
        let [key, n] = pair else {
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
mod tests {
    use sumi_kurafs::{Damage, DamageKind, DiskError};
    use sumi_proto::{BUSY, UNAVAILABLE, from_error};

    use super::*;

    /// Ruling R73: the RAM pool only without a Kura disk.
    #[test]
    fn fallback_only_without_a_kura_disk() {
        // No disk, a blank disk, no Kura partition, no Kura pool, another version.
        assert!(falls_back(NoPool::Device(NOT_FOUND)));
        assert!(falls_back(NoPool::Gpt(GptError::NoGpt)));
        assert!(falls_back(NoPool::NoPartition));
        assert!(falls_back(NoPool::Open(OpenError::NotKura)));
        assert!(falls_back(NoPool::Open(OpenError::Unsupported)));
        // A disk that is there, or may be.
        assert!(!falls_back(NoPool::Device(BUSY)));
        assert!(!falls_back(NoPool::Device(UNAVAILABLE)));
        let denied = from_error(sumi_abi::Error::AccessDenied);
        assert!(!falls_back(NoPool::Device(denied)));
        assert!(!falls_back(NoPool::Disk));
        assert!(!falls_back(NoPool::Gpt(GptError::Damaged)));
        assert!(!falls_back(NoPool::Gpt(GptError::Disk(DiskError::Io))));
        assert!(!falls_back(NoPool::Gpt(GptError::Disk(DiskError::Gone))));
        assert!(!falls_back(NoPool::Partition));
        assert!(!falls_back(NoPool::Open(OpenError::NoSuchRoot)));
        assert!(!falls_back(NoPool::Open(OpenError::Disk(DiskError::Io))));
        let damaged = OpenError::Damaged(Damage {
            addr: 0,
            what: DamageKind::Checksum,
            vol: None,
            obj: None,
        });
        assert!(!falls_back(NoPool::Open(damaged)));
    }

    /// A `SYNC` on a pool that failed answers `IO`, whether the failure came before the
    /// drain's commit (which is then not tried) or in it; else the commit's result.
    #[test]
    fn a_sync_on_a_failed_pool_answers_io() {
        assert_eq!(sync_status(Ok(()), true), IO);
        assert_eq!(sync_status(Err(IO), true), IO);
        assert_eq!(sync_status(Ok(()), false), OK);
        assert_eq!(sync_status(Err(IO), false), IO);
    }

    fn args(words: &[&str]) -> Result<TestArgs, String> {
        let words: Vec<String> = words.iter().map(|w| w.to_string()).collect();
        test_args(&words)
    }

    /// `commit_interval_s N` (shutdown Task 7): N seconds, at least 1; alone or with
    /// `exit_after_commit`, in either order; anything else is a bad argument (exit 2).
    #[test]
    fn commit_interval_arg() {
        const S: u64 = 1_000_000_000;
        assert_eq!(args(&[]), Ok(TestArgs::default()));
        assert_eq!(
            args(&["commit_interval_s", "3600"]),
            Ok(TestArgs {
                exit_after_commit: None,
                commit_interval_ns: Some(3600 * S),
            })
        );
        assert_eq!(
            args(&["commit_interval_s", "1"]).map(|a| a.commit_interval_ns),
            Ok(Some(S))
        );
        let both = TestArgs {
            exit_after_commit: Some(2),
            commit_interval_ns: Some(3600 * S),
        };
        assert_eq!(
            args(&["exit_after_commit", "2", "commit_interval_s", "3600"]),
            Ok(both)
        );
        assert_eq!(
            args(&["commit_interval_s", "3600", "exit_after_commit", "2"]),
            Ok(both)
        );
        assert_eq!(
            args(&["exit_after_commit", "3"]).map(|a| a.exit_after_commit),
            Ok(Some(3))
        );
        for bad in [
            &["commit_interval_s", "0"][..],
            &["commit_interval_s"],
            &["commit_interval_s", "soon"],
            &["commit_interval_s", "-5"],
            &["commit_interval_s", "1.5"],
            // Seconds past what nanoseconds hold.
            &["commit_interval_s", "18446744073709551615"],
            &["commit_interval_s", "3600", "commit_interval_s", "60"],
            &["commit_interval_s", "3600", "exit_after_commit"],
            &["exit_after_commit", "0"],
            &["exit_after_commit"],
            &["exit_after_commit", "2", "exit_after_commit", "2"],
            &["exit_after_commit", "2", "commit_interval_s", "0"],
            &["sometimes", "1"],
        ] {
            assert!(args(bad).is_err(), "{bad:?}");
        }
    }
}
