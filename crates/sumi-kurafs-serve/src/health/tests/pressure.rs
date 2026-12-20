//! Notice pressure, acknowledgements that must wait, and integrity
//! checkpoints driven by the service.
use super::*;
use alloc::format;
use sumi_kurafs::RepairWorker;
use sumi_proto::kura::Notice;

pub(super) fn damage(h: &mut Health, fs: &mut TestFs, v: VolId, f: ObjId) {
    let r = range(fs, v, f);
    h.note(Signal::Repair(
        RepairSubject::File(r),
        RepairProgress::NoSource,
    ));
}

/// 64 file notices for UID 7, the most one owner may have, and one more
/// file. Returns the monotonic time after the last commit.
pub(super) fn crowded() -> (TestFs, Health, VolId, ObjId, u64) {
    let (mut fs, v, f) = fresh();
    let mut files = vec![f];
    for n in 0..64 {
        let p = fs.pool_mut();
        files.push(file(p, v, ROOT_OBJ, format!("f{n}").as_bytes()));
        if n % 16 == 15 {
            p.commit(NOW).unwrap();
        }
    }
    fs.pool_mut().commit(NOW).unwrap();
    let mut h = Health::new(fs.pool(), IDS);
    // Owed in two batches: at most 64 wait at once.
    for &obj in &files[..64] {
        damage(&mut h, &mut fs, v, obj);
    }
    let mono = drain(&mut h, &mut fs, 0, 80);
    (fs, h, v, files[64], mono)
}

#[test]
fn kept_dropped_notices_are_bounded() {
    let (mut fs, mut h, v, extra, mono) = crowded();
    let dummy = Owed {
        reason: Reason::FileRepaired,
        file: None,
    };
    h.dropped = (0..DROPPED).map(|_| (dummy, u64::MAX)).collect();
    damage(&mut h, &mut fs, v, extra);
    let commit = fs.pool().last_commit();
    assert_eq!(h.turn(fs.pool_mut(), mono + GAP_NS, at(NOW)), Ok(true));
    assert_eq!(fs.pool().last_commit(), commit + 1);
    assert!(h.owed.is_empty());
    assert_eq!(h.dropped.len(), DROPPED);
    assert!(h.dropped.iter().all(|d| d.0 == dummy));
    // The retry given up needs no count of its own: the drop itself was
    // counted durably with the ring entry.
    assert_eq!(h.lost(), 0);
    assert_eq!(
        fs.pool().events_since(0).last().unwrap().reason,
        Reason::FileDamaged
    );
}

#[test]
fn a_dropped_notice_is_kept_and_retried_when_its_owner_makes_room() {
    let (mut fs, mut h, v, extra, mono) = crowded();
    damage(&mut h, &mut fs, v, extra);
    let mono = drain(&mut h, &mut fs, mono, 4);
    // 64 per owner: the 65th notice was dropped, its ring entry kept.
    assert!(h.owed.is_empty());
    assert_eq!(h.dropped.len(), 1);
    let retry = h.dropped[0].1;
    assert!(retry >= mono + DROPPED_RETRY_NS - GAP_NS, "{retry} {mono}");
    assert_eq!(h.deadline(fs.pool()), Some(retry));
    let commit = fs.pool().last_commit();
    assert_eq!(h.turn(fs.pool_mut(), mono + GAP_NS, at(NOW)), Ok(false));
    assert_eq!(fs.pool().last_commit(), commit);
    // The owner acknowledges one: room, so the retry is now.
    let first = fs.pool().notice(7).unwrap().seq;
    let later = mono + 2 * GAP_NS;
    fs.notice_reply(&mut h, &who(), first, (NOW, NOW, later), false)
        .unwrap();
    assert_eq!(h.deadline(fs.pool()), Some(later.max(h.next)));
    drain(&mut h, &mut fs, later, 4);
    assert!(h.dropped.is_empty());
    let last = *fs.pool().events_since(0).last().unwrap();
    assert_eq!(last.reason, Reason::FileDamaged);
    let n = fs.pool().notice(7).unwrap();
    assert_ne!(n.seq, first);
}

/// A due retry the engine refuses (`Busy`, `NoSpace`, `ReadOnly`, `Failed`)
/// stays kept with its time, uncounted, and is retried on a later turn.
#[test]
fn a_refused_retry_of_a_dropped_notice_is_kept() {
    let (mut fs, mut h, v, extra, mono) = crowded();
    damage(&mut h, &mut fs, v, extra);
    let mono = drain(&mut h, &mut fs, mono, 4);
    let kept = h.dropped[0];
    for e in [Error::Busy, Error::NoSpace, Error::ReadOnly, Error::Failed] {
        super::super::REFUSE.with(|c| c.set(Some(e)));
        h.next = 0;
        let commit = fs.pool().last_commit();
        assert_eq!(h.turn(fs.pool_mut(), kept.1, at(NOW)), Ok(false), "{e:?}");
        assert_eq!(fs.pool().last_commit(), commit);
        assert_eq!(h.dropped.len(), 1, "{e:?}");
        assert_eq!(h.dropped[0], kept);
        assert_eq!(h.lost(), 0);
    }
    // Once the engine takes it, it is dropped again (the owner still has
    // no room) and kept for the next hour.
    h.next = 0;
    assert_eq!(h.turn(fs.pool_mut(), kept.1, at(NOW)), Ok(true));
    assert_eq!(h.dropped.len(), 1);
    assert!(h.dropped[0].1 > kept.1.max(mono));
}

/// Two kept retries for one owner, both due: a refused one goes back to
/// its place with its time; one the engine takes again goes to the back.
#[test]
fn a_refused_retry_keeps_its_place_and_time() {
    let (mut fs, mut h, v, extra, mono) = crowded();
    let late = file(fs.pool_mut(), v, ROOT_OBJ, b"late");
    fs.pool_mut().commit(NOW).unwrap();
    damage(&mut h, &mut fs, v, extra);
    damage(&mut h, &mut fs, v, late);
    let mono = drain(&mut h, &mut fs, mono, 4);
    assert_eq!(h.dropped.len(), 2);
    let (a, b) = (h.dropped[0], h.dropped[1]);
    let due = a.1.max(b.1);
    super::super::REFUSE.with(|c| c.set(Some(Error::Busy)));
    h.next = 0;
    assert_eq!(h.turn(fs.pool_mut(), due, at(NOW)), Ok(false));
    assert_eq!(h.dropped, [a, b]);
    h.next = 0;
    assert_eq!(h.turn(fs.pool_mut(), due, at(NOW)), Ok(true));
    assert_eq!(h.dropped, [b, (a.0, due + DROPPED_RETRY_NS)]);
    assert!(due > mono);
}

/// Corrupts the only copy of `f`'s block and reads it: a repair is queued
/// and the read's finding waits for its checkpoint.
fn corrupt(fs: &mut TestFs, disk: &Device, v: VolId, f: ObjId) {
    let at = disk
        .0
        .borrow()
        .image()
        .chunks(BLOCK)
        .position(|b| b == [0x5c; BLOCK])
        .unwrap();
    disk.0.borrow_mut().corrupt((at * BLOCK) as u64, &[1]);
    let mut buf = [0; BLOCK];
    assert!(fs.pool_mut().read(v, f, 0, &mut buf).is_err());
    assert_eq!(fs.pool().repair_status().pending, 1);
}

fn repair_all(fs: &mut TestFs) -> Vec<(RepairSubject, RepairProgress)> {
    let mut worker = RepairWorker::default();
    let mut out = Vec::new();
    for _ in 0..10_000 {
        if fs.pool().repair_status().pending == 0 {
            return out;
        }
        let subject = fs.pool().repair_subject().unwrap();
        let p = worker.step(fs.pool_mut(), 1).unwrap();
        if p != RepairProgress::Checking {
            out.push((subject, p));
        }
    }
    panic!("repairs never drained")
}

#[test]
fn an_acknowledgement_waits_for_repairs_without_refusing_the_client() {
    let (mut fs, disk, v, f) = fresh_on();
    let mut h = Health::new(fs.pool(), IDS);
    damage(&mut h, &mut fs, v, f);
    drain(&mut h, &mut fs, 0, 4);
    let seq = fs.pool().notice(7).unwrap().seq;
    corrupt(&mut fs, &disk, v, f);
    assert_eq!(h.deadline(fs.pool()), None, "health waits for repairs");
    let clocks = (NOW, NOW, 0);
    // The engine refuses (Busy); the client is answered and not shown it again.
    fs.notice_reply(&mut h, &who(), seq, clocks, false).unwrap();
    assert!(h.acknowledged(7, seq));
    assert_eq!(fs.pool().notice(7).unwrap().seq, seq);
    assert_eq!(
        fs.notice_reply(&mut h, &who(), 0, clocks, false).unwrap(),
        Notice::default()
    );
    fs.notice_reply(&mut h, &who(), seq, clocks, false).unwrap();
    assert_eq!(h.acks.len(), 1, "a repeat is not owed twice");
    // A single copy has no source: the outcome reports the file damaged.
    let outcomes = repair_all(&mut fs);
    assert!(
        matches!(
            outcomes.as_slice(),
            [(RepairSubject::File(r), RepairProgress::NoSource)] if r.object == f
        ),
        "{outcomes:?}"
    );
    for (s, p) in outcomes {
        h.note(Signal::Repair(s, p));
    }
    let (scrub, epoch) = (fs.pool().scrub_status(), fs.pool().repair_epoch());
    assert!(fs.pool().integrity_pending());
    assert_eq!(h.deadline(fs.pool()), Some(GAP_NS.max(h.next)));
    // First the acknowledgement, then the checkpoint, then the event.
    let mono = h.next;
    assert_eq!(h.turn(fs.pool_mut(), mono, at(NOW)), Ok(true));
    assert!(h.acks.is_empty());
    assert_ne!(fs.pool().notice(7).map(|n| n.seq), Some(seq));
    drain(&mut h, &mut fs, mono, 16);
    assert!(!fs.pool().integrity_pending());
    assert_eq!(h.deadline(fs.pool()), None);
    // Reported once per mount: the earlier signal covered this file.
    assert!(h.owed.is_empty());
    assert_eq!(
        (fs.pool().scrub_status(), fs.pool().repair_epoch()),
        (scrub, epoch)
    );
}

#[test]
fn owed_acknowledgements_are_bounded() {
    let (mut fs, disk, v, f) = fresh_on();
    let mut h = Health::new(fs.pool(), IDS);
    damage(&mut h, &mut fs, v, f);
    drain(&mut h, &mut fs, 0, 4);
    let seq = fs.pool().notice(7).unwrap().seq;
    corrupt(&mut fs, &disk, v, f);
    h.acks = (0..ACKS as u64).map(|n| (9, n + 1)).collect();
    let pool = fs.pool_mut();
    assert_eq!(
        h.acknowledge(pool, (7, seq), false, 0, at(NOW)),
        Err(Error::Busy)
    );
    // A Stage 5 notice, or no notice at all, keeps the engine's answer,
    // under a hold too.
    for held in [false, true] {
        assert_eq!(
            h.acknowledge(pool, (7, seq + 100), held, 0, at(NOW)),
            Err(Error::NotFound)
        );
    }
}

/// While repairs are pending, the notice shown after an owed one is owed
/// behind it, never refused `NotFound` by the engine for not being oldest.
#[test]
fn a_stepped_over_notice_is_owed_behind_the_first_while_repairs_wait() {
    let (mut fs, disk, v, f) = fresh_on();
    let g = fs
        .pool_mut()
        .create(v, ROOT_OBJ, b"empty", ObjKind::File, OWNER, NOW)
        .unwrap();
    fs.pool_mut().commit(NOW).unwrap();
    let mut h = Health::new(fs.pool(), IDS);
    damage(&mut h, &mut fs, v, f);
    damage(&mut h, &mut fs, v, g);
    drain(&mut h, &mut fs, 0, 4);
    let first = fs.pool().notice(7).unwrap().seq;
    corrupt(&mut fs, &disk, v, f);
    let clocks = (NOW, NOW, 0);
    fs.notice_reply(&mut h, &who(), first, clocks, false)
        .unwrap();
    let next = fs.notice_reply(&mut h, &who(), 0, clocks, false).unwrap();
    assert!(next.id > first);
    fs.notice_reply(&mut h, &who(), next.id, clocks, false)
        .unwrap();
    assert_eq!(h.acks, [(7, first), (7, next.id)]);
    repair_all(&mut fs);
    drain(&mut h, &mut fs, 0, 16);
    assert!(h.acks.is_empty());
    assert_eq!(fs.pool().notice(7), None);
}
