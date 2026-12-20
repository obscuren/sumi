//! A health acknowledgement alone only removes a notice, so it reserves from the freeing
//! allowance (which may use the margin, K7) and a full pool can still take it; a new health
//! event needs the normal allowance (K-I3).
use super::space::{commit, pool};
use crate::allocator::Purpose;
use crate::snapshot::timing::RESERVED_AS;
use crate::{BLOCK, ObjKind, ROOT_OBJ, Reason};

#[test]
fn a_health_acknowledgement_reserves_from_the_freeing_allowance() {
    let mut t = 1_800_000_000_000_000_000;
    let (mut p, v) = pool(&mut t);
    let o = p
        .create(
            v,
            ROOT_OBJ,
            b"damaged",
            ObjKind::File,
            super::volume::ROOT,
            t,
        )
        .unwrap();
    p.write(v, o, 0, &[7; BLOCK], t).unwrap();
    commit(&mut p, &mut t);
    let file = p.integrity(v, o).unwrap().file();
    p.record_health(Reason::FileDamaged, Some(&file), t)
        .unwrap();
    assert_eq!(RESERVED_AS.with(|c| c.take()), Some(Purpose::Normal));
    p.record_health(Reason::HealthAlert, None, t).unwrap();
    assert_eq!(RESERVED_AS.with(|c| c.take()), Some(Purpose::Normal));
    let seq = p.notice(file.owner).unwrap().seq;
    p.acknowledge(file.owner, seq, t).unwrap();
    assert_eq!(RESERVED_AS.with(|c| c.take()), Some(Purpose::Freeing));
    assert_eq!(p.notice(file.owner), None);
}
