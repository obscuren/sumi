//! Maintenance beside other background work: a snapshot removal that
//! drains over several commits, and every worker blocked at once.
use super::*;
use sumi_kurafs::{SnapshotId, SnapshotKind, SnapshotRequest};

const OLD: [u8; BLOCK] = [0x33; BLOCK];
/// A blocked scrub publication retries after one paced second
/// (`Schedule::defer`). These tests advance `CONVERT_NS` per turn, so the
/// result lands at most this many turns after the blocker clears.
const RETRY_TURNS: u64 = SECOND / CONVERT_NS + 1;
/// Turns in a hundred seconds: a generous bound for a drain that commits
/// once per second.
const DRAIN_TURNS: u64 = 100 * SECOND / CONVERT_NS;

/// A file volume with a manual snapshot that alone retains `blocks`
/// overwritten blocks, so removing it takes several drain steps.
fn saved(pool: &mut Pool<Shared>, blocks: u64) -> (VolId, ObjId, SnapshotId) {
    let (v, f) = add(pool, 3, VolumeKind::File);
    fill(pool, v, f, blocks, &OLD);
    let request = SnapshotRequest {
        principal: 7,
        set: [15; 16],
        members: &[v],
        label: b"",
        kind: SnapshotKind::Manual,
        utc_ns: None,
        bucket: 0,
    };
    let point = pool
        .create_snapshot_set(request, UTC, || Ok([16; 16]))
        .unwrap()
        .members[0];
    fill(pool, v, f, blocks, &DATA);
    (v, f, point)
}

fn fill(pool: &mut Pool<Shared>, v: VolId, f: ObjId, blocks: u64, data: &[u8; BLOCK]) {
    for n in 0..blocks {
        pool.write(v, f, n * BLOCK as u64, data, UTC).unwrap();
        if n % 8 == 7 {
            pool.commit(UTC).unwrap();
        }
    }
    pool.commit(UTC).unwrap();
}

#[test]
fn a_snapshot_removed_mid_pass_drains_and_the_pass_certifies_only_its_cut() {
    let (mut pool, _) = fresh();
    let (v, f, point) = saved(&mut pool, 64);
    let mut m = Maintenance::new(&pool, 0, UTC);
    let started = pool.start_scrub([8; 16], UTC).unwrap();
    let mut at = 0;
    for _ in 0..2 {
        at += CONVERT_NS;
        assert!(turn(&mut m, &mut pool, at, true));
    }
    assert_eq!(pool.scrub_status(), Some(started));
    // The administrator removes the snapshot while the walk is pinned.
    pool.remove_snapshot(point, 7, [17; 16], UTC).unwrap();
    pool.commit(UTC).unwrap();
    let removed = pool.last_commit();
    assert!(pool.has_background_work());
    // The service commits pending background work on its own cadence,
    // here every 40th turn, and reads stay correct throughout.
    let (mut drained, mut scanned, mut worked) = (None, None, 0);
    let mut buf = [0; BLOCK];
    for i in 1..2000u64 {
        at += CONVERT_NS;
        worked += u64::from(turn(&mut m, &mut pool, at, true));
        if i % 40 == 0 && pool.has_background_work() {
            pool.commit(UTC + at).unwrap();
        }
        assert_eq!(pool.read(v, f, 0, &mut buf), Ok(BLOCK));
        assert_eq!(buf, DATA);
        if drained.is_none() && !pool.has_background_work() {
            drained = Some(i);
        }
        if scanned.is_none() && state(pool.scrub_status()) != State::Active {
            scanned = Some(i);
        }
        if drained.is_some() && scanned.is_some() {
            break;
        }
    }
    let (Some(drained), Some(scanned)) = (drained, scanned) else {
        panic!("drain {drained:?}, scrub {:?}", pool.scrub_status());
    };
    // The walk ends long before the drain, but its result cannot publish
    // until the removal is done. It waits a paced second per retry.
    assert!(
        drained < scanned && scanned <= drained + RETRY_TURNS,
        "{drained} {scanned}"
    );
    assert!(worked < 200, "{worked} worker turns");
    let row = pool.scrub_status().unwrap();
    assert_eq!(row.phase, Phase::Clean);
    // Only the cut taken before the removal is certified. The removal and
    // everything after it are left to the next pass.
    assert!(row.successful.unwrap().commit < removed);
    assert!(pool.repair_status().needs_rescan);
    assert!(pool.check().unwrap().is_clean());
}

#[test]
fn a_pending_removal_defers_the_first_pass_without_a_spin() {
    let (mut pool, _) = fresh();
    let (_, _, point) = saved(&mut pool, 64);
    let mut m = Maintenance::new(&pool, 0, UTC);
    pool.remove_snapshot(point, 7, [17; 16], UTC).unwrap();
    pool.commit(UTC).unwrap();
    // The initial pass is due at once on an idle machine, but cannot
    // publish its start while the removal still has commits to make.
    let (mut at, mut worked, mut commits, mut turns) = (SECOND, 0, 0, 0);
    while pool.has_background_work() {
        turns += 1;
        assert!(turns <= DRAIN_TURNS, "the removal never drained");
        worked += u64::from(turn(&mut m, &mut pool, at, false));
        assert_eq!(pool.scrub_status(), None);
        if at % SECOND == 0 {
            pool.commit(UTC + at).unwrap();
            commits += 1;
        }
        at += CONVERT_NS;
    }
    assert!(commits < 100, "{commits} commits to drain");
    assert!(worked <= commits + 1, "{worked} worker turns");
    for _ in 0..200 {
        at += CONVERT_NS;
        turn(&mut m, &mut pool, at, false);
        if pool.scrub_status().is_some() {
            break;
        }
    }
    assert_eq!(state(pool.scrub_status()), State::Active);
}

#[test]
fn every_worker_blocked_at_once_sleeps_until_a_real_deadline() {
    const HOUR: u64 = 3600 * SECOND;
    for paused in [true, false] {
        let (mut pool, disk) = fresh();
        let (bad, file) = add(&mut pool, 3, VolumeKind::Service);
        let lost = locate(&disk, |b| *b == DATA);
        let (held, g) = add(&mut pool, 4, VolumeKind::File);
        pool.write(held, g, 0, &OLD, UTC).unwrap();
        pool.commit(UTC).unwrap();
        let only = locate(&disk, |b| *b == OLD);
        assert_eq!((lost.len(), only.len()), (2, 1));
        let mut m = Maintenance::new(&pool, 0, UTC);
        let done = finish(&mut m, &mut pool, 60 * SECOND);
        let prior = pool.scrub_status().unwrap();
        pool.set_copy_policy(held, pool.copy_policy(held).unwrap(), 2, false, UTC)
            .unwrap();
        let plan = pool.preview_conversion(held).unwrap();
        pool.start_conversion(held, &plan, [9; 16], false, UTC)
            .unwrap();
        // No copy of either file can be read. A repair has no source and
        // the conversion cannot copy its only extent.
        for at in lost.iter().chain(&only) {
            disk.0.borrow_mut().corrupt(*at, &[1]);
        }
        let mut buf = [0; BLOCK];
        assert!(pool.read(bad, file, 0, &mut buf).is_err());
        assert_ne!(pool.repair_status().pending, 0);
        let started = pool.start_scrub([8; 16], UTC + done).unwrap();
        if paused {
            pool.control_scrub(started, ScrubAction::Pause, UTC + done)
                .unwrap();
        }
        disk.2.set((only[0], 0));
        // Follow the service's own deadlines, counting every wake-up.
        // After the first pass ends, only doubling holds and the hourly
        // retry may wake the service.
        let (mut at, mut wakes, mut quiet) = (done, 0, 0);
        while let Some(next) = m.deadline(&pool, at, UTC + at) {
            at = next.max(at + 1);
            if at > done + 2 * HOUR {
                break;
            }
            turn(&mut m, &mut pool, at, false);
            wakes += 1;
            assert!(wakes < 10_000, "paused={paused}: tight loop");
            quiet += u64::from((done + 300 * SECOND..done + HOUR).contains(&at));
        }
        let reads = disk.2.get().1;
        assert!(
            quiet <= 12,
            "paused={paused}: {quiet} wake-ups in 55 quiet minutes"
        );
        assert!(
            wakes <= 1_000,
            "paused={paused}: {wakes} wake-ups in two hours"
        );
        assert!(
            reads <= 60,
            "paused={paused}: {reads} reads of the held extent"
        );
        let row = pool.scrub_status().unwrap();
        if paused {
            assert!(wakes <= 150, "{wakes} wake-ups beside a paused scrub");
            assert_eq!(row.phase, Phase::Paused);
        } else {
            assert_eq!(row.phase, Phase::Unresolved);
            assert_ne!(row.attempted, None);
        }
        assert_eq!(row.success_ns, prior.success_ns);
        assert_eq!(pool.conversion(held).unwrap().unwrap().extents, 0);
        assert!(!pool.is_failed());
    }
}
