use super::*;
use crate::{purge::inspect, ring::RING_SLOTS};
mod recovery;

#[test]
fn the_same_extent_can_disappear_from_only_the_middle_cut() {
    let mut p = fresh();
    let (v, f) = add(&mut p, 1, VolumeKind::File);
    p.write(v, f, 0, &[0x5c; BLOCK], S).unwrap();
    p.rename(v, ROOT_OBJ, b"a", ROOT_OBJ, b"kept", S).unwrap();
    p.commit(S).unwrap();
    let addr = p.file_extents(v, f).unwrap()[0].1.addr;
    save(&mut p, v, 10);
    p.rename(v, ROOT_OBJ, b"kept", ROOT_OBJ, b"a", S).unwrap();
    p.commit(2 * S).unwrap();
    let changed = save(&mut p, v, 11);
    p.rename(v, ROOT_OBJ, b"a", ROOT_OBJ, b"kept", S).unwrap();
    p.commit(3 * S).unwrap();
    save(&mut p, v, 12);
    let cuts = p.snapshots(v).unwrap();
    let mut d = p.into_disk();
    let r = inspect(&mut d, "v1", "a").unwrap();
    assert!(!r.live);
    assert_eq!(r.shared_blocks, 1);
    assert_eq!(r.points.keys().copied().collect::<Vec<_>>(), [changed.guid]);
    let intervals = &r.saved_data[&addr];
    assert!(intervals.contains(cuts[0].cut));
    assert!(!intervals.contains(cuts[1].cut));
    assert!(intervals.contains(cuts[2].cut));
    assert!(r.live_data.contains(&addr));
}

#[test]
fn actual_rewrite_reopen_retire_transfer_and_drop_across_the_gap() {
    let mut p = fresh();
    let (v, f) = add(&mut p, 1, VolumeKind::File);
    p.write(v, f, 0, &[0x5c; BLOCK], S).unwrap();
    p.rename(v, ROOT_OBJ, b"a", ROOT_OBJ, b"kept", S).unwrap();
    p.commit(S).unwrap();
    let first = save(&mut p, v, 10);
    p.rename(v, ROOT_OBJ, b"kept", ROOT_OBJ, b"a", S).unwrap();
    let middle = save(&mut p, v, 11);
    p.rename(v, ROOT_OBJ, b"a", ROOT_OBJ, b"kept", S).unwrap();
    let last = save(&mut p, v, 12);
    let token = HoldToken {
        principal: 501,
        token: [52; 16],
    };
    let pinned = p.open_snapshot(middle).unwrap();
    assert_eq!(p.review_purge("v1", "a"), Err(Error::Busy));
    drop(pinned);
    p.set_snapshot_hold(middle, token, true, S).unwrap();
    assert_eq!(p.review_purge("v1", "a"), Err(Error::Busy));
    p.set_snapshot_hold(middle, token, false, S).unwrap();
    let ptr = p.file_extents(v, f).unwrap()[0].1;
    let mut disk = p.into_disk();
    let r = inspect(&mut disk, "v1", "a").unwrap();
    let mut p = Pool::open(disk, Mode::ReadWrite).unwrap();
    let mut op = [37; 16];
    op[..8].copy_from_slice(&p.last_commit().to_le_bytes());
    p.purge_authorized(crate::purge::Authorized {
        volume: "v1",
        path: "a",
        review: &r,
        actor: 501,
        op,
        now: S,
        request_hash: [39; 32],
    })
    .unwrap();
    let mut p = Pool::open(p.into_disk(), Mode::ReadWrite).unwrap();
    clean(&mut p, "purge membership");
    let changed = p.snapshots(v).unwrap()[1].id;
    assert_ne!(middle, changed);
    assert_eq!(p.purge_trace(changed), Some((1, 501, S, op)));
    assert_eq!(p.purge_trace(middle), None);
    assert_eq!(
        p.set_snapshot_hold(changed, token, true, S),
        Err(Error::Exists)
    );
    let rd = p.open_snapshot(changed).unwrap();
    assert_eq!(p.snapshot_lookup(&rd, ROOT_OBJ, b"a").unwrap(), None);
    drop(rd);
    p.unlink(v, ROOT_OBJ, b"kept", S).unwrap();
    p.commit(S).unwrap();
    assert_eq!(p.retention(last, ptr).unwrap().unique_to, None);
    p.remove_snapshot(last, 501, [192; 16], S).unwrap();
    deletion::drain(&mut p, 64);
    let mut p = Pool::open(p.into_disk(), Mode::ReadWrite).unwrap();
    assert_eq!(p.retention(first, ptr).unwrap().unique_to, Some(first));
    assert_eq!(p.retention(changed, ptr), Err(Error::NotFound));
    assert!(p.volume_usage(v, p.last_commit()).unwrap().unique[&first.number] >= BLOCK as u64);
    for (id, tag) in [(first, 193), (changed, 194)] {
        p.remove_snapshot(id, 501, [tag; 16], S).unwrap();
        deletion::drain(&mut p, 64);
        clean(&mut p, "purge membership");
    }
    assert!(p.history.catalogue.spans.is_empty());
}
const PATH: &str = "a";

#[test]
fn deleted_only_and_shared_copies_are_accounted_separately() {
    let mut p = fresh();
    let (v, f) = add(&mut p, 1, VolumeKind::File);
    p.write(v, f, 0, &[99; BLOCK], S).unwrap();
    p.commit(S).unwrap();
    let ptr = p.file_extents(v, f).unwrap()[0].1;
    let data = copies(&p, &ptr);
    let reader = p.clone_file(v, f, ROOT_OBJ, b".keeper", ROOT, S).unwrap();
    p.commit(S).unwrap();
    let a = save(&mut p, v, 3);
    p.unlink(v, ROOT_OBJ, b"a", S).unwrap();
    p.commit(S).unwrap();
    let mut d = p.into_disk();
    let writes = d.writes();
    let r = inspect(&mut d, "v1", PATH).unwrap();
    assert!(!r.live);
    assert_eq!(r.shared_blocks, data.len());
    assert_ne!(r.points[&a.guid], a.guid);
    assert_eq!(r.points.len(), 1);
    assert!(r.candidate_blocks() >= 2);
    assert_eq!(inspect(&mut d, "v1", PATH).unwrap(), r);
    assert_eq!(d.writes(), writes);
    let mut p = Pool::open(d, Mode::ReadWrite).unwrap();
    let mut buf = [0; BLOCK];
    p.read(v, reader, 0, &mut buf).unwrap();
    assert_eq!(buf, [99; BLOCK]);
    p.set_snapshot_hold(
        a,
        HoldToken {
            principal: 501,
            token: [52; 16],
        },
        true,
        S,
    )
    .unwrap();
    assert_eq!(inspect(&mut p.into_disk(), "v1", PATH), Err(Error::Busy));
}

#[test]
fn kept_only_extent_replacement_owners_and_inline_sibling() {
    let mut p = fresh();
    let (v, f) = add(&mut p, 1, VolumeKind::File);
    p.write(v, f, 0, &[91; BLOCK], S).unwrap();
    let sibling = p
        .create(v, ROOT_OBJ, b".private", ObjKind::File, ROOT, S)
        .unwrap();
    p.write(v, sibling, 0, b"keep me", S).unwrap();
    p.commit(S).unwrap();
    let ptr = p.file_extents(v, f).unwrap()[0].1;
    let data = copies(&p, &ptr);
    p.unlink(v, ROOT_OBJ, b"a", S).unwrap();
    p.commit(S).unwrap();
    let mut disk = p.into_disk();
    let old = inspect(&mut disk, "v1", PATH).unwrap();
    assert!(!old.live && old.points.is_empty());
    assert!(old.candidate_blocks() >= data.len() + 2);
    let mut p = Pool::open(disk, Mode::ReadWrite).unwrap();
    let parent = p
        .create(
            v,
            ROOT_OBJ,
            b"a",
            ObjKind::Dir,
            Owner { uid: 11, ..ROOT },
            S,
        )
        .unwrap();
    let kid = p
        .create(
            v,
            parent,
            b"file",
            ObjKind::File,
            Owner { uid: 12, ..ROOT },
            S,
        )
        .unwrap();
    p.write(v, kid, 0, b"inline", S).unwrap();
    p.commit(S).unwrap();
    let mut disk = p.into_disk();
    let r = inspect(&mut disk, "v1", PATH).unwrap();
    assert!(r.live);
    assert_eq!(r.owners, [ROOT.uid, 11, 12].into_iter().collect());
    assert_ne!(old.selection, r.selection);
    assert_eq!(inspect(&mut disk, "v1", "absent"), Err(Error::NotFound));
    for bad in ["", "/a", "a/..", "a/", "a//file", ".", "a\n"] {
        assert!(inspect(&mut disk, "v1", bad).is_err(), "{bad}");
    }
    let mut p = Pool::open(disk, Mode::ReadOnly).unwrap();
    let mut buf = [0; 7];
    p.read(v, sibling, 0, &mut buf).unwrap();
    assert_eq!(&buf, b"keep me");
}

#[test]
fn single_bad_twin_never_permits_a_purge_review() {
    let mut p = fresh();
    let (_, _) = add(&mut p, 1, VolumeKind::File);
    p.commit(S).unwrap();
    let c = p.last_commit();
    let mut d = p.into_disk();
    let n = d.size() / PAGE;
    let writes = d.writes();
    for copy in 0..2 {
        for pos in 0..RING_SLOTS {
            let off = slot_block(n, copy, pos) * PAGE;
            d.corrupt(off, &[1]);
            assert!(inspect(&mut d, "v1", PATH).is_err(), "{copy}/{pos}");
            d.corrupt(off, &[1]);
        }
    }
    assert_eq!(d.writes(), writes);
    d.fail_reads(slot_block(n, 0, recent_pos(c)) * PAGE, PAGE);
    assert_eq!(Pool::open(&mut d, Mode::ReadOnly).unwrap().last_commit(), c);
    assert!(matches!(
        inspect(&mut d, "v1", PATH),
        Err(Error::Disk(DiskError::Io))
    ));
    assert_eq!(d.writes(), writes);
}
