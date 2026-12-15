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
}
