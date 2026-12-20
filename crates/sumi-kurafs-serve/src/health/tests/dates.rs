//! Which clock dates an acknowledgement: a Stage 5 notice's commit keeps
//! the raw clock, as before Stage 6; only file-health commits use the
//! validated stamp, which is zero while the clock is unset.
use super::*;
use sumi_kurafs::quota::Limits;

fn newest(fs: &TestFs) -> u64 {
    fs.pool().kept_roots().last().unwrap().time_ns
}

#[test]
fn a_stage5_acknowledgement_is_dated_by_the_raw_clock() {
    let (mut fs, v, f) = fresh();
    let warn = Limits {
        limit: 0,
        warning: 1,
        reserve: 0,
    };
    fs.pool_mut().set_limits(v, warn, NOW).unwrap();
    let mut h = Health::new(fs.pool(), IDS);
    let n = fs
        .notice_reply(&mut h, &who(), 0, (NOW, NOW, 0), false)
        .unwrap();
    assert_eq!(n.kind, Reason::Warning as u8);
    // A restart without a real-time clock: the raw clock is far behind the
    // newest root and the validated stamp is unset (zero).
    let raw = 5 * SECOND;
    fs.notice_reply(&mut h, &who(), n.id, (raw, 0, 0), false)
        .unwrap();
    assert_eq!(fs.pool().notice(7), None);
    let acked = newest(&fs);
    // The next commit moves the record by the raw clock's step alone.
    fs.pool_mut().write(v, f, 0, b"x", raw + SECOND).unwrap();
    fs.pool_mut().commit(raw + SECOND).unwrap();
    assert_eq!(newest(&fs), acked + SECOND);
}

#[test]
fn an_owed_stage5_acknowledgement_is_dated_by_its_turn() {
    let (mut fs, v, f) = fresh();
    let warn = Limits {
        limit: 0,
        warning: 1,
        reserve: 0,
    };
    fs.pool_mut().set_limits(v, warn, NOW).unwrap();
    let mut h = Health::new(fs.pool(), IDS);
    let n = fs
        .notice_reply(&mut h, &who(), 0, (NOW, NOW, 0), false)
        .unwrap();
    fs.notice_reply(&mut h, &who(), n.id, (NOW, NOW, 0), true)
        .unwrap();
    assert!(h.acknowledged(7, n.id));
    let raw = 5 * SECOND;
    let dates = Dates { raw, wall: 0 };
    assert_eq!(h.turn(fs.pool_mut(), 0, dates), Ok(true));
    assert_eq!(fs.pool().notice(7), None);
    let acked = newest(&fs);
    fs.pool_mut().write(v, f, 0, b"x", raw + SECOND).unwrap();
    fs.pool_mut().commit(raw + SECOND).unwrap();
    assert_eq!(newest(&fs), acked + SECOND);
}

#[test]
fn a_file_health_acknowledgement_is_dated_by_the_validated_stamp() {
    let (mut fs, v, f) = fresh();
    let r = range(&mut fs, v, f);
    let mut h = Health::new(fs.pool(), IDS);
    h.note(Signal::Repair(
        RepairSubject::File(r),
        RepairProgress::NoSource,
    ));
    drain(&mut h, &mut fs, 0, 4);
    let n = fs.pool().notice(7).unwrap();
    let later = NOW + 10 * SECOND;
    fs.notice_reply(&mut h, &who(), n.seq, (5 * SECOND, later, 0), false)
        .unwrap();
    assert_eq!(fs.pool().notice(7), None);
    assert_eq!(newest(&fs), later);
}
