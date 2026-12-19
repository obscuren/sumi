//! Unknown clocks, refused commits, pending repairs (K-M1) and the
//! in-memory read-only warning.
use super::super::super::START;
use super::super::{LiveHealth, ReadOnlyWarning, UNKNOWN_COMMITS};
use super::{ADMIN, P, T, fresh, owned, reopen};
use crate::{
    BLOCK, Error,
    HealthDisposition::*,
    MIN_POOL_BYTES, Mode, ObjKind, Pool, ROOT_OBJ, Reason, VolumeKind,
    sim::{Attempt, Rng},
};

fn writes(p: &mut P) -> usize {
    let ops = p.disk_mut().take_attempts();
    ops.iter()
        .filter(|a| !matches!(a, Attempt::Read(..)))
        .count()
}

#[test]
fn an_unknown_clock_coalesces_by_commits_never_by_hour() {
    let mut p = fresh(MIN_POOL_BYTES);
    let reason = ADMIN[1];
    // Zero, before 2000, the maximum and behind the high water are unknown.
    for (i, t) in [0, START - 1, u64::MAX, 1].into_iter().enumerate() {
        let got = p.record_health(ADMIN[i], None, t);
        assert_eq!(got, Ok(Recorded));
        assert_eq!(p.events_since(0).last().unwrap().utc, 0);
    }
    assert_eq!(p.record_health(reason, None, T), Ok(Recorded));
    p.history.records.ledger.water.high = T;
    assert_eq!(p.record_health(reason, None, T - 1), Ok(Recorded));
    assert_eq!(p.events_since(0).last().unwrap().utc, 0);
    // A run of unknown-clock calls writes one entry per UNKNOWN_COMMITS.
    let mut coalesced = 0;
    while p.record_health(reason, None, 0) == Ok(Coalesced) {
        coalesced += 1;
        assert!(coalesced < UNKNOWN_COMMITS);
    }
    assert_eq!(coalesced, UNKNOWN_COMMITS - 1);
    let a = *p.events_since(0).last().unwrap();
    assert_eq!((a.reason, a.utc), (reason, 0));
    // Valid and unknown entries never cover each other.
    assert_eq!(p.record_health(reason, None, T), Ok(Recorded));
    assert_eq!(p.record_health(reason, None, 0), Ok(Recorded));
    let text = super::ring_text(&p);
    assert!(text.contains("utc=0 valid=false"));
    let p = reopen(p);
    assert_eq!(p.dropped_diagnostics(), UNKNOWN_COMMITS - 1);
}

#[test]
fn refused_commits_write_nothing_and_stay_retryable() {
    let mut p = fresh(MIN_POOL_BYTES);
    let (v, f) = owned(&mut p, "home/a", VolumeKind::File, 7);
    let n = p.last_commit();
    // Uncommitted foreground changes.
    p.create(v, ROOT_OBJ, b"b", ObjKind::File, super::owner(7), T)
        .unwrap();
    p.disk_mut().start_attempts();
    for reason in [Reason::FileDamaged, Reason::HealthAlert] {
        let file = reason.warns().then_some(&f);
        assert_eq!(p.record_health(reason, file, T), Err(Error::Busy));
    }
    // Refused before the file is resolved: a stale owner is not even read.
    let stale = crate::FileRange { owner: 8, ..f };
    let got = p.record_health(Reason::FileDamaged, Some(&stale), T);
    assert_eq!(got, Err(Error::Busy));
    assert!(p.disk_mut().take_attempts().is_empty());
    assert_eq!(p.last_commit(), n);
    p.commit(T).unwrap();
    // No room for the publication.
    p.store.space_mut().protect(MIN_POOL_BYTES / BLOCK as u64);
    p.disk_mut().start_attempts();
    let got = p.record_health(Reason::FileDamaged, Some(&f), T);
    assert_eq!(got, Err(Error::NoSpace));
    assert_eq!(
        p.record_health(Reason::HealthAlert, None, T),
        Err(Error::NoSpace)
    );
    assert_eq!(writes(&mut p), 0);
    assert!(!p.dirty() && !p.is_failed());
    assert_eq!(p.notice(7), None);
    assert_eq!(p.dropped_diagnostics(), 0);
    p.store.space_mut().protect(0);
    let got = p.record_health(Reason::FileDamaged, Some(&f), T);
    assert_eq!(got, Ok(Recorded));
    let alert = p.notice(7).unwrap();
    // A read-only pool refuses, writes nothing, and still delivers.
    let mut p = Pool::open(p.into_disk(), Mode::ReadOnly).unwrap();
    p.disk_mut().start_attempts();
    assert_eq!(p.login_notice(7, T), Ok(Some(alert)));
    assert_eq!(p.acknowledge(7, alert.seq, T), Err(Error::ReadOnly));
    for reason in [Reason::ReadOnly, Reason::FileDamaged] {
        let file = reason.warns().then_some(&f);
        assert_eq!(p.record_health(reason, file, T), Err(Error::ReadOnly));
    }
    assert_eq!(writes(&mut p), 0);
    // A failed writer refuses too, before touching the disk.
    let mut p = reopen(p);
    p.disk_mut().fail_flush_after(0);
    assert!(p.acknowledge(7, alert.seq, T).is_err());
    assert!(p.is_failed());
    p.disk_mut().start_attempts();
    assert_eq!(
        p.record_health(Reason::ReadOnly, None, T),
        Err(Error::Failed)
    );
    assert!(p.disk_mut().take_attempts().is_empty());
    let disk = p.into_disk().power_cut(&mut Rng::new(13));
    let p = Pool::open(disk, Mode::ReadWrite).unwrap();
    assert_eq!(p.notice(7), Some(alert));
}

#[test]
fn pending_repairs_refuse_logging_and_logging_earns_no_scrub_credit() {
    let mut p = fresh(MIN_POOL_BYTES);
    let (_, f) = owned(&mut p, "home/a", VolumeKind::File, 12);
    p.start_scrub([5; 16], T).unwrap();
    let others = (p.scrub_status(), p.repair_epoch(), p.repair_status());
    assert_eq!(
        p.record_health(Reason::ScrubVerified, None, T),
        Ok(Recorded)
    );
    assert_eq!(
        p.record_health(Reason::ScrubVerified, None, T),
        Ok(Coalesced)
    );
    assert_eq!(
        p.record_health(Reason::FileDamaged, Some(&f), T),
        Ok(Recorded)
    );
    // No scrub credit: the record, the repair epoch and the queue stay.
    assert_eq!(
        (p.scrub_status(), p.repair_epoch(), p.repair_status()),
        others
    );
    let seq = p.notice(12).unwrap().seq;
    let ptr = crate::pool::written_root(&p.pool_tree).unwrap();
    let physical = p.store.chunks().locate(ptr.addr, ptr.blocks).unwrap()[0].unwrap();
    p.store.repairs.observe(
        ptr,
        crate::ReplicaFault {
            replica: 0,
            physical,
            what: crate::DamageKind::Checksum,
        },
        None,
    );
    let epoch = p.repair_epoch();
    let before = p.last_commit();
    p.disk_mut().start_attempts();
    for reason in [Reason::HealthAlert, Reason::RepeatedDamage] {
        assert_eq!(p.record_health(reason, None, T), Err(Error::Busy));
    }
    let got = p.record_health(Reason::FileRepaired, Some(&f), T);
    assert_eq!(got, Err(Error::Busy));
    assert_eq!(p.acknowledge(12, seq, T), Err(Error::Busy));
    assert!(p.disk_mut().take_attempts().is_empty());
    assert_eq!(p.last_commit(), before);
    assert_eq!(p.notice(12).unwrap().seq, seq);
    assert_eq!((p.repair_status().pending, p.repair_epoch()), (1, epoch));
}

#[test]
fn the_read_only_warning_lives_in_memory_until_it_can_be_written() {
    let mut p = fresh(MIN_POOL_BYTES);
    let mut live = LiveHealth::default();
    assert_eq!(live.observe(&p, T), None);
    assert!(!live.owed());
    assert_eq!(live.persist(&mut p, T), Ok(None));
    p.commit(T).unwrap();
    let ring = p.event_range();
    // Read-only: shown at once, recorded nowhere, and still owed.
    let mut p = Pool::open(p.into_disk(), Mode::ReadOnly).unwrap();
    p.disk_mut().start_attempts();
    let warning = ReadOnlyWarning {
        since: T + 5,
        failed: false,
    };
    assert_eq!(live.observe(&p, T + 5), Some(warning));
    assert_eq!(live.observe(&p, T + 9), Some(warning));
    assert_eq!(live.persist(&mut p, T), Err(Error::ReadOnly));
    assert!(live.owed());
    assert_eq!(live.read_only(), Some(warning));
    assert!(p.disk_mut().take_attempts().is_empty());
    assert_eq!(p.event_range(), ring);
    // A writer that fails marks the warning failed; a clock unknown at
    // the first observation stays unknown.
    let mut p = reopen(p);
    let mut other = LiveHealth::default();
    p.create_volume("home/z", [9; 16], VolumeKind::File, super::owner(7), T)
        .unwrap();
    p.disk_mut().fail_flush_after(0);
    assert!(p.commit(T).is_err());
    let failed = ReadOnlyWarning {
        since: 0,
        failed: true,
    };
    assert_eq!(other.observe(&p, 0), Some(failed));
    assert_eq!(
        live.observe(&p, T + 30),
        Some(ReadOnlyWarning {
            failed: true,
            ..warning
        })
    );
    assert_eq!(other.persist(&mut p, T), Err(Error::Failed));
    assert!(other.owed());
    // Writable again: the warning clears, the transition is recorded
    // once, at its first observation.
    let disk = p.into_disk().power_cut(&mut Rng::new(3));
    let mut p = Pool::open(disk, Mode::ReadWrite).unwrap();
    assert_eq!(live.observe(&p, T + 20), None);
    assert!(live.owed());
    assert_eq!(live.persist(&mut p, T + 40), Ok(Some(Recorded)));
    let a = *p.events_since(0).last().unwrap();
    assert_eq!(
        (a.reason, a.utc, a.owner),
        (Reason::ReadOnly, T + 5, u32::MAX)
    );
    // The event keeps its first observation; the commit is dated now.
    assert_eq!(p.session_clock(), Some(T + 40));
    assert_eq!(live.persist(&mut p, T), Ok(None));
    assert_eq!(other.observe(&p, T + 20), None);
    assert_eq!(other.persist(&mut p, T), Ok(Some(Recorded)));
    assert_eq!(p.events_since(0).last().unwrap().utc, 0);
    assert!(!other.owed());
}
