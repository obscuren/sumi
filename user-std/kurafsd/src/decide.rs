//! Two decisions of the service with no system call in them, host-tested: whether a pool that
//! did not open on `/dev/blk0` means there is none ([`no_pool`], rulings R73 and R96), and what
//! the `SYNC`s of a drain are answered ([`sync_status`]).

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

/// Whether `why` means there is no Kura disk to serve (ruling R73's classes), so `kurafsd`
/// stays up with no pool and answers every request `IO` (R96: no pool in RAM): no `/dev/blk0`
/// at all (`NOT_FOUND` after the wait), a blank disk (no partition table), no Kura partition,
/// no Kura pool on it, or one of another version. Anything else may hide a pool that is there
/// (a busy driver, a refused open, a damaged table whose pool is whole, a disk error):
/// `kurafsd` stops, and its restart tries again.
pub fn no_pool(why: NoPool) -> bool {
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

/// `kurafsd`'s arguments: the test arguments, or why they are refused (it then logs that and
/// exits with 2).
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
mod tests {
    use sumi_kurafs::{Damage, DamageKind, DiskError};
    use sumi_proto::{BUSY, UNAVAILABLE, from_error};

    use super::*;

    /// Rulings R73 and R96: the no-pool state only without a Kura disk; anything else stops
    /// (exit 5) and the restart tries again.
    #[test]
    fn no_pool_classes() {
        // No disk, a blank disk, no Kura partition, no Kura pool, another version.
        assert!(no_pool(NoPool::Device(NOT_FOUND)));
        assert!(no_pool(NoPool::Gpt(GptError::NoGpt)));
        assert!(no_pool(NoPool::NoPartition));
        assert!(no_pool(NoPool::Open(OpenError::NotKura)));
        assert!(no_pool(NoPool::Open(OpenError::Unsupported)));
        // A disk that is there, or may be.
        assert!(!no_pool(NoPool::Device(BUSY)));
        assert!(!no_pool(NoPool::Device(UNAVAILABLE)));
        let denied = from_error(sumi_abi::Error::AccessDenied);
        assert!(!no_pool(NoPool::Device(denied)));
        assert!(!no_pool(NoPool::Disk));
        assert!(!no_pool(NoPool::Gpt(GptError::Damaged)));
        assert!(!no_pool(NoPool::Gpt(GptError::Disk(DiskError::Io))));
        assert!(!no_pool(NoPool::Gpt(GptError::Disk(DiskError::Gone))));
        assert!(!no_pool(NoPool::Partition));
        assert!(!no_pool(NoPool::Open(OpenError::NoSuchRoot)));
        assert!(!no_pool(NoPool::Open(OpenError::Disk(DiskError::Io))));
        let damaged = OpenError::Damaged(Damage {
            addr: 0,
            what: DamageKind::Checksum,
            vol: None,
            obj: None,
        });
        assert!(!no_pool(NoPool::Open(damaged)));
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
                mount_read_only: false,
            })
        );
        assert_eq!(
            args(&["commit_interval_s", "1"]).map(|a| a.commit_interval_ns),
            Ok(Some(S))
        );
        let both = TestArgs {
            exit_after_commit: Some(2),
            commit_interval_ns: Some(3600 * S),
            mount_read_only: false,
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

    /// `mount_read_only` (6I-10): a word alone, at most once, anywhere among the others.
    #[test]
    fn mount_read_only_arg() {
        const S: u64 = 1_000_000_000;
        assert_eq!(args(&[]).map(|a| a.mount_read_only), Ok(false));
        assert_eq!(
            args(&["mount_read_only"]),
            Ok(TestArgs {
                mount_read_only: true,
                ..TestArgs::default()
            })
        );
        let all = TestArgs {
            exit_after_commit: Some(2),
            commit_interval_ns: Some(60 * S),
            mount_read_only: true,
        };
        for order in [
            &[
                "mount_read_only",
                "exit_after_commit",
                "2",
                "commit_interval_s",
                "60",
            ][..],
            &[
                "exit_after_commit",
                "2",
                "mount_read_only",
                "commit_interval_s",
                "60",
            ],
            &[
                "exit_after_commit",
                "2",
                "commit_interval_s",
                "60",
                "mount_read_only",
            ],
        ] {
            assert_eq!(args(order), Ok(all), "{order:?}");
        }
        for bad in [
            &["mount_read_only", "mount_read_only"][..],
            &["mount_read_only", "1"],
            &["mount_read_only", "yes"],
            &["exit_after_commit", "mount_read_only"],
            &["mount_read_only", "exit_after_commit"],
            &["mount_read_only", "commit_interval_s", "0"],
            &["read_only"],
        ] {
            assert!(args(bad).is_err(), "{bad:?}");
        }
    }
}
