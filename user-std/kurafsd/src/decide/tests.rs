use sumi_kurafs::{Damage, DamageKind, DiskError};
use sumi_proto::{BUSY, UNAVAILABLE, from_error};

use super::*;

mod start;

/// Whether `why` is the no-pool state (R73's classes): `kurafsd` logs `no Kura pool on blk0`.
fn no_pool(why: NoPool) -> bool {
    matches!(classify(why), StorageReport::NoPool(_))
}

/// Rulings R73 and R96: the no-pool state only without a Kura disk; anything else is the
/// stopped state (6J-4a; before, exit 5 and a restart).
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

fn start(words: &[&str]) -> Result<Start, String> {
    let words: Vec<String> = words.iter().map(|w| w.to_string()).collect();
    start_args(&words)
}

/// `rescue` alone is rescue mode (6J-4b); with any other word, in any place, it is refused;
/// without it the arguments are the normal start's test arguments, unchanged.
#[test]
fn rescue_is_a_word_alone() {
    assert_eq!(RESCUE_ARG, "rescue");
    assert_eq!(start(&["rescue"]), Ok(Start::Rescue));
    assert_eq!(start(&[]), Ok(Start::Normal(TestArgs::default())));
    assert_eq!(
        start(&["mount_read_only"]),
        Ok(Start::Normal(TestArgs {
            mount_read_only: true,
            ..TestArgs::default()
        }))
    );
    for words in [
        &["rescue", "rescue"][..],
        &["rescue", "mount_read_only"],
        &["mount_read_only", "rescue"],
        &["exit_after_commit", "rescue"],
        &["rescue", "commit_interval_s", "5"],
        &["commit_interval_s", "5", "rescue"],
    ] {
        assert!(start(words).is_err(), "{words:?}");
    }
    // Not the word: a test argument's error, never rescue mode.
    for words in [&["Rescue"][..], &["rescue "], &["--rescue"], &["rescued"]] {
        assert!(start(words).is_err(), "{words:?}");
    }
    assert_eq!(start(&["bogus"]), args(&["bogus"]).map(Start::Normal));
}
