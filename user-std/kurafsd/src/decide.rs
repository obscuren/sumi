//! Two decisions of the service with no system call in them, host-tested: whether a pool that
//! did not open on `/dev/blk0` sends `kurafsd` to the RAM pool ([`falls_back`], ruling R73),
//! and what the `SYNC`s of a drain are answered ([`sync_status`]).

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
}
