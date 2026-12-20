use super::*;
use crate::{
    BLOCK, FormatOptions, MIN_POOL_BYTES, Mode, OpenError,
    ring::{recent_pos, slot_block},
    sim::{Attempt, Rng, SimDisk, Step},
};
use ScrubAction::{Cancel, Pause, Resume};
type P = Pool<SimDisk>;
const NOW: u64 = 1_800_000_000_000_000_000;
const PAGE: u64 = BLOCK as u64;
const OP: Guid = [3; 16];

fn fresh() -> P {
    Pool::format(
        SimDisk::new(MIN_POOL_BYTES),
        &FormatOptions {
            pool_uuid: [1; 16],
            device_uuid: [2; 16],
            install_uuid: [0x49; 16],
            now_ns: NOW,
        },
    )
    .unwrap()
}

fn cut(p: &P) -> ScrubCut {
    // The control layer takes a digest already verified by the worker.
    ScrubCut {
        commit: p.last_commit(),
        digest: [5; 32],
    }
}

fn reopen(p: P, expected: ScrubRecord) -> P {
    let mut p = Pool::open(p.into_disk(), Mode::ReadWrite).unwrap();
    p.disk_mut().start_attempts();
    assert_eq!(p.scrub_status(), Some(expected));
    assert!(p.disk_mut().take_attempts().is_empty());
    assert!(p.check().unwrap().is_clean());
    p
}

fn unchanged(p: &mut P, actions: impl FnOnce(&mut P)) {
    let state = |p: &P| {
        (
            p.scrub_status(),
            p.last_commit(),
            p.store.space().reserved(),
        )
    };
    let before = state(p);
    p.disk_mut().start_attempts();
    actions(p);
    assert_eq!(state(p), before);
    assert!(
        p.disk_mut()
            .take_attempts()
            .iter()
            .all(|op| matches!(op, Attempt::Read(..)))
    );
    assert!(!p.is_failed());
}

#[test]
fn resume_fences_stale_controls_and_results_across_restart() {
    let mut p = fresh();
    assert_eq!(p.scrub_status(), None);
    let active = p.start_scrub(OP, NOW).unwrap();
    let first = cut(&p);
    let mut p = reopen(p, active);
    let paused = p.control_scrub(active, Pause, NOW).unwrap();
    let mut p = reopen(p, paused);
    unchanged(&mut p, |p| {
        assert_eq!(p.start_scrub([4; 16], NOW), Err(Error::Busy));
        assert_eq!(p.control_scrub(active, Cancel, NOW), Err(Error::Busy));
        assert_eq!(p.control_scrub(paused, Pause, NOW), Err(Error::Invalid));
        assert_eq!(
            p.finish_scrub(paused, Phase::Clean, Some(first), 3, 0, NOW),
            Err(Error::Invalid)
        );
    });
    let resumed = p.control_scrub(paused, Resume, NOW).unwrap();
    assert_eq!(resumed.operation, OP);
    assert_eq!(resumed.started, p.last_commit());
    assert!(resumed.started > active.started);
    let mut p = reopen(p, resumed);
    unchanged(&mut p, |p| {
        assert_eq!(
            p.finish_scrub(active, Phase::Clean, Some(first), 3, 0, NOW),
            Err(Error::Busy)
        );
        assert_eq!(
            p.finish_scrub(resumed, Phase::Clean, Some(first), 3, 0, NOW),
            Err(Error::Invalid)
        );
        assert_eq!(p.control_scrub(active, Cancel, NOW), Err(Error::Busy));
    });
    let cancelled = p.control_scrub(resumed, Cancel, NOW).unwrap();
    assert_eq!(cancelled.phase, Phase::Cancelled);
    assert_eq!(cancelled.attempt_ns, Some(NOW));
    assert_eq!(cancelled.successful, None);
    let mut p = reopen(p, cancelled);
    unchanged(&mut p, |p| {
        assert_eq!(p.control_scrub(cancelled, Resume, NOW), Err(Error::Invalid));
        assert_eq!(p.start_scrub(OP, NOW), Err(Error::Invalid));
        assert_eq!(p.start_scrub([0; 16], NOW), Err(Error::Invalid));
    });
}

#[test]
fn unresolved_failed_and_cancelled_runs_keep_the_previous_success_only() {
    let mut p = fresh();
    let active = p.start_scrub(OP, NOW).unwrap();
    assert_eq!(active.ledger, 0);
    let verified = cut(&p);
    p.commit(NOW).unwrap();
    let done = p
        .finish_scrub(active, Phase::Clean, Some(verified), 7, 0, NOW)
        .unwrap();
    assert_eq!(done.successful, Some(verified));
    // A clean pass records the device ledger it confirmed.
    let ledger = p.store.chunks().ledger().generation;
    assert_ne!(ledger, 0);
    assert_eq!(done.ledger, ledger);
    assert!(verified.commit < p.last_commit() - 1);
    let mut p = reopen(p, done);
    for (n, phase) in [
        (4, Phase::Unresolved),
        (5, Phase::Failed),
        (6, Phase::Cancelled),
    ] {
        let active = p.start_scrub([n; 16], NOW).unwrap();
        assert_eq!(active.ledger, ledger);
        let latest = cut(&p);
        let done = match phase {
            Phase::Unresolved => p
                .finish_scrub(active, phase, Some(latest), 5, 1, NOW + 1)
                .unwrap(),
            Phase::Failed => p.finish_scrub(active, phase, None, 0, 0, NOW - 1).unwrap(),
            _ => {
                let paused = p.control_scrub(active, Pause, NOW).unwrap();
                p.control_scrub(paused, Cancel, 0).unwrap()
            }
        };
        assert_eq!(done.phase, phase);
        assert_eq!(done.success_ns, Some(NOW));
        assert_eq!(done.successful, Some(verified));
        assert_eq!(done.ledger, ledger);
        if phase == Phase::Unresolved {
            assert_eq!(done.attempted, Some(latest));
            assert_eq!(done.attempt_ns, Some(NOW + 1));
            assert_eq!((done.blocks_verified, done.findings), (5, 1));
        } else {
            assert_eq!((done.attempted, done.attempt_ns), (None, None));
            assert_eq!((done.blocks_verified, done.findings), (0, 0));
        }
        p = reopen(p, done);
    }
    let active = p.start_scrub([7; 16], 0).unwrap();
    let latest = cut(&p);
    let done = p
        .finish_scrub(active, Phase::Clean, Some(latest), 8, 0, 0)
        .unwrap();
    assert_eq!(done.success_ns, None);
    assert_eq!(done.successful, Some(latest));
    reopen(p, done);
}

#[test]
fn invalid_evidence_and_reserve_refusal_never_publish() {
    let mut p = fresh();
    let active = p.start_scrub(OP, NOW).unwrap();
    let c = cut(&p);
    unchanged(&mut p, |p| {
        let future = ScrubCut {
            commit: c.commit + 1,
            ..c
        };
        for (phase, evidence, blocks, findings) in [
            (Phase::Clean, None, 2, 0),
            (Phase::Clean, Some(future), 2, 0),
            (Phase::Clean, Some(c), 0, 0),
            (Phase::Clean, Some(c), 2, 1),
            (Phase::Unresolved, Some(c), 2, 0),
            (Phase::Failed, Some(c), 2, 0),
            (Phase::Active, None, 0, 0),
            (Phase::Paused, None, 0, 0),
            (Phase::Cancelled, None, 0, 0),
        ] {
            assert_eq!(
                p.finish_scrub(active, phase, evidence, blocks, findings, NOW),
                Err(Error::Invalid)
            );
        }
    });
    p.store.space_mut().protect(u64::MAX);
    unchanged(&mut p, |p| {
        assert_eq!(
            p.finish_scrub(active, Phase::Clean, Some(c), 2, 0, NOW),
            Err(Error::NoSpace)
        );
    });
    let mut p = Pool::open(p.into_disk(), Mode::ReadOnly).unwrap();
    unchanged(&mut p, |p| {
        assert_eq!(p.control_scrub(active, Pause, NOW), Err(Error::ReadOnly));
    });
}

fn replace(p: &mut P, row: ScrubRecord) {
    p.pool_tree
        .insert(
            &mut p.cache,
            &mut p.store,
            ScrubRecord::KEY,
            &row.encode().unwrap(),
        )
        .unwrap();
    p.commit(NOW).unwrap();
}

#[test]
fn reject_foreign_future_and_unadvertised_records_in_any_kept_root() {
    for case in 0..4 {
        let mut p = fresh();
        let job = p.start_scrub(OP, NOW).unwrap();
        let mut bad = job;
        match case {
            0 => bad.device = [7; 16],
            1 => bad.pool = [7; 16],
            2 => bad.started = p.last_commit() + 2,
            _ => p.ro_compat &= !POLICY_RO,
        }
        replace(&mut p, bad);
        assert!(!p.check().unwrap().is_clean());
        let mut disk = p.into_disk();
        assert!(matches!(
            Pool::open(&mut disk, Mode::ReadOnly),
            Err(OpenError::Damaged(_))
        ));

        let mut p = fresh();
        p.start_scrub(OP, NOW).unwrap();
        if case == 3 {
            p.ro_compat &= !POLICY_RO;
        }
        replace(&mut p, bad);
        p.ro_compat |= POLICY_RO;
        replace(&mut p, job);
        let mut disk = p.into_disk();
        let mut view = Pool::open(&mut disk, Mode::ReadOnly).unwrap();
        assert_eq!(view.scrub_status(), Some(job));
        assert!(!view.check().unwrap().is_clean());
        drop(view);
        disk.start_attempts();
        assert!(matches!(
            Pool::open(&mut disk, Mode::ReadWrite),
            Err(OpenError::Damaged(_))
        ));
        assert!(
            disk.take_attempts()
                .iter()
                .all(|op| matches!(op, Attempt::Read(..)))
        );
    }
}

#[test]
fn lost_metadata_or_slot_never_acknowledges_a_success() {
    let mut p = fresh();
    let active = p.start_scrub(OP, NOW).unwrap();
    let c = cut(&p);
    let finish = |p: &mut P| p.finish_scrub(active, Phase::Clean, Some(c), 3, 0, NOW);
    let mut replay = SimDisk::from_image(p.disk_mut().image().to_vec());
    p.disk_mut().start_trace();
    let done = finish(&mut p).unwrap();
    let trace = p.disk_mut().take_trace();
    let check = |disk, expected| {
        let mut p = Pool::open(disk, Mode::ReadWrite).unwrap();
        assert_eq!(p.scrub_status(), Some(expected));
        assert!(p.check().unwrap().is_clean());
    };
    let slot = slot_block(MIN_POOL_BYTES / PAGE, 0, recent_pos(p.last_commit())) * PAGE;
    let publish = trace
        .iter()
        .position(|op| matches!(op,Step::Write{off,..} if *off==slot))
        .unwrap();
    let Step::Write { off, .. } = &trace[0] else {
        panic!("missing metadata write");
    };
    for at in [*off, slot] {
        let mut trial = Pool::open(
            SimDisk::from_image(replay.image().to_vec()),
            Mode::ReadWrite,
        )
        .unwrap();
        trial.disk_mut().lose_next_write_at = Some(at);
        assert!(finish(&mut trial).is_err());
        assert!(trial.is_failed());
        assert_eq!(trial.scrub_status(), None);
        // The other slot may already have published the complete result.
        check(
            trial.into_disk().power_cut(&mut Rng::new(1)),
            if at == slot { done } else { active },
        );
    }
    for op in &trace[..publish] {
        replay.replay(op);
    }
    check(replay.power_cut(&mut Rng::new(7)), active);
    replay.replay(&trace[publish]);
    check(replay.cut_single_write(0x55), active);
    check(replay.cut_single_write(0xff), done);
}

#[test]
fn out_of_range_clocks_allow_controls_without_dating_them() {
    let mut pool = fresh();
    for (n, now) in [0, record::FIRST - 1, u64::MAX].into_iter().enumerate() {
        let active = pool.start_scrub([n as u8 + 1; 16], now).unwrap();
        let cancelled = pool.control_scrub(active, Cancel, now).unwrap();
        assert_eq!(cancelled.attempt_ns, None);
        pool = reopen(pool, cancelled);
    }
}

#[test]
fn removal_at_either_publication_guard_cannot_publish_or_mask_an_unavailable_disk() {
    use crate::DiskError;
    struct Removable(SimDisk, Option<usize>);
    impl Disk for Removable {
        fn size(&self) -> u64 {
            self.0.size()
        }
        fn read(&mut self, off: u64, buf: &mut [u8]) -> Result<(), DiskError> {
            if off == 0
                && let Some(n) = &mut self.1
            {
                if *n == 0 {
                    return Err(DiskError::Gone);
                }
                *n -= 1;
            }
            self.0.read(off, buf)
        }
        fn write(&mut self, off: u64, buf: &[u8]) -> Result<(), DiskError> {
            self.0.write(off, buf)
        }
        fn flush(&mut self) -> Result<(), DiskError> {
            self.0.flush()
        }
    }
    for allowed in [0, 1] {
        let disk = Removable(fresh().into_disk(), None);
        let mut p = Pool::open(disk, Mode::ReadWrite).unwrap();
        let initial = p.last_commit();
        p.disk_mut().1 = Some(allowed);
        p.disk_mut().0.start_attempts();
        assert_eq!(p.start_scrub(OP, NOW), Err(Error::Disk(DiskError::Gone)));
        assert!(p.is_failed());
        let mut disk = p.into_disk().0;
        let ops = disk.take_attempts();
        assert_eq!(
            ops.iter().any(|op| matches!(op, Attempt::Write(..))),
            allowed == 1
        );
        let reopened = Pool::open(disk, Mode::ReadWrite).unwrap();
        assert_eq!(reopened.last_commit(), initial);
        assert!(reopened.scrub_status().is_none());
    }
}
