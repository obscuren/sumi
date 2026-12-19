//! Queue pressure and ring wrap. A full queue drops the owner's notice
//! but never the administrative entry, and old notices outlive the ring.
use super::super::super::{Audit, KEEP, NOTICES, action};
use super::super::{HEALTH_ROOM, NoticeFile};
use super::{P, T, fresh, owned, reopen};
use crate::{
    HealthDisposition::*,
    ObjId, Reason, VolId, VolumeKind,
    allocator::{Need, Purpose},
};

/// The owner of synthetic notice `seq`, from 1.
fn uid(seq: u64) -> u32 {
    seq as u32 + 100
}

// A full ring and `notices` queued notices in one synthetic fixture
// transaction: the boundary through the public API without 10,000 commits.
// The synthetic notices name volumes that do not exist, so they load as
// unresolvable identities and must stay deliverable and acknowledgeable.
fn full(p: &mut P, notices: usize) {
    let n = p.next_commit().unwrap();
    let mut pending = p.begin_event();
    let first = pending.water.seq + 1;
    for seq in first..first + KEEP {
        let mut event = Audit {
            seq,
            number: n,
            ..action(Reason::ScrubVerified, T)
        };
        let mut detail = alloc::vec![];
        if seq - first < notices as u64 {
            event.reason = Reason::FileDamaged;
            event.owner = uid(seq - first + 1);
            let file = NoticeFile {
                volume: VolId(1_000 + seq),
                uuid: [0x99; 16],
                object: ObjId(seq),
                data_generation: 0,
            };
            detail = file.encode().to_vec();
        }
        pending.batch.push((event, detail));
    }
    pending.water.seq = first + KEEP - 1;
    pending.meta = 4096;
    p.store
        .space_mut()
        .reserve_quiet(
            Need {
                meta: pending.meta,
                data: 0,
                dup: 0,
            },
            Purpose::Normal,
        )
        .unwrap();
    p.history.pending = Some(pending);
    p.commit(T).unwrap();
    assert_eq!(p.overruns(), 0);
}

#[test]
fn a_full_queue_drops_the_notice_but_keeps_the_admin_entry() {
    let mut p = fresh(64 << 20);
    let (_, f) = owned(&mut p, "home/late", VolumeKind::File, 50_000);
    full(&mut p, HEALTH_ROOM);
    let mut p = reopen(p);
    assert_eq!(p.history.records.ledger.notices.len(), HEALTH_ROOM);
    let oldest = p.notice(uid(1)).unwrap();
    let (a, _) = p.event_range();
    let top = p.events_since(0).last().unwrap().seq;
    // FileDamaged: an owner notice and an administrative alert (design).
    // Under pressure only the notice is lost, and it is counted.
    assert_eq!(
        p.record_health(Reason::FileDamaged, Some(&f), T),
        Ok(Dropped)
    );
    let alert = *p.events_since(top).next().unwrap();
    assert_eq!((alert.reason, alert.owner), (Reason::FileDamaged, 50_000));
    assert_eq!(p.notice(50_000), None);
    assert_eq!(p.dropped_diagnostics(), 1);
    // The ring wrapped by one entry; an old reader's range is stale.
    assert_eq!(p.event_range().0, a + 1);
    assert_eq!(p.events_since(0).count(), KEEP as usize);
    // Stage 5 notices keep the other half of the queue.
    assert_eq!(p.history.records.ledger.notices.len(), NOTICES / 2);
    let mut p = reopen(p);
    assert_eq!(p.notice(uid(1)), Some(oldest));
    assert_eq!(p.dropped_diagnostics(), 1);
    // The oldest notice outlived its ring entry and is still acknowledged
    // by sequence, though its file cannot be resolved.
    assert!(p.events_since(0).next().unwrap().seq > oldest.seq);
    assert_eq!(
        p.notice_file(uid(1), oldest.seq).unwrap().volume.0,
        1_000 + oldest.seq
    );
    p.acknowledge(uid(1), oldest.seq, T).unwrap();
    // Room again: the retry records both the notice and a new entry.
    assert_eq!(
        p.record_health(Reason::FileDamaged, Some(&f), T),
        Ok(Recorded)
    );
    let p = reopen(p);
    let n = p.notice(50_000).unwrap();
    assert_eq!(p.notice_file(50_000, n.seq).unwrap().object, f.object);
    assert_eq!(p.notice(uid(1)), None);
    assert_eq!(p.events_since(0).count(), KEEP as usize);
    assert_eq!(p.overruns(), 0);
}

#[test]
fn notices_survive_ring_wrap_until_acknowledged() {
    let mut p = fresh(64 << 20);
    let (_, f) = owned(&mut p, "home/a", VolumeKind::File, 7);
    assert_eq!(
        p.record_health(Reason::FileRepaired, Some(&f), T),
        Ok(Recorded)
    );
    let notice = p.notice(7).unwrap();
    full(&mut p, HEALTH_ROOM);
    let mut p = reopen(p);
    assert!(p.events_since(0).all(|a| a.seq != notice.seq));
    assert_eq!(p.notice(7), Some(notice));
    assert_eq!(p.notice_file(7, notice.seq).unwrap().object, f.object);
    // The owner's question is answered from the queue, never the ring.
    assert_eq!(
        p.record_health(Reason::FileRepaired, Some(&f), T),
        Ok(Coalesced)
    );
    p.acknowledge(7, notice.seq, T).unwrap();
    let p = reopen(p);
    assert_eq!(p.notice(7), None);
    assert_eq!(p.notice_file(7, notice.seq), None);
}

#[test]
fn a_queue_full_of_older_notices_still_takes_the_admin_entry() {
    let mut p = fresh(64 << 20);
    let (_, f) = owned(&mut p, "home/late", VolumeKind::File, 50_000);
    full(&mut p, NOTICES);
    let mut p = reopen(p);
    let top = p.events_since(0).last().unwrap().seq;
    // Stage 5 refuses its own notices here; a file event only loses its
    // notice, and the pool-wide reasons need none.
    for (reason, file) in [
        (Reason::FileRepaired, Some(&f)),
        (Reason::HealthAlert, None),
    ] {
        let expect = if file.is_some() { Dropped } else { Recorded };
        assert_eq!(p.record_health(reason, file, T), Ok(expect));
    }
    let added: alloc::vec::Vec<_> = p.events_since(top).map(|a| a.reason).collect();
    assert_eq!(added, [Reason::FileRepaired, Reason::HealthAlert]);
    let p = reopen(p);
    assert_eq!(p.history.records.ledger.notices.len(), NOTICES);
    assert_eq!(p.notice(50_000), None);
    assert_eq!(p.dropped_diagnostics(), 1);
}
